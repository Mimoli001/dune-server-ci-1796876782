# Production deployment and operations

This directory is a production **example**, not a substitute for a staging test or a disaster-recovery drill. It uses placeholders only; do not commit real `.env.production`, `deploy/secrets/`, checkpoints, or tunnel logs.

## Architecture and exposure

```text
Browser / API / subscription
        |
        v
panel.mezd.ir --- Caddy --- backend (Rust, non-root) --- PostgreSQL (private network)
                      |---- frontend (React/nginx)

Direct VLESS WS:
client -> go.mezd.ir -> Caddy -> 3x-ui/Xray :8443

Quick-tunnel VLESS WS fallback:
client -> random.trycloudflare.com
       -> cloudflared on the GitHub Actions runner
       -> https://t.go.mezd.ir (Host: t.go.mezd.ir)
       -> Caddy -> the same 3x-ui/Xray inbound, UUID and /ws path
```

Only Caddy ports 80 and 443 are public. PostgreSQL has no host port and is on an `internal` Compose network. The 3x-ui panel has no public route; its only host binding is `127.0.0.1:2053` for SSH forwarding. Caddy's administration API is disabled.

The backend runs as UID/GID 1000 with a read-only root filesystem. The upstream 3x-ui container still runs as its image intends, but has all Linux capabilities dropped. That is appropriate for the documented VLESS WebSocket inbound; TUN, WireGuard, transparent proxying, and other privileged Xray features need a separate security review and possibly additional capabilities.

## Files

- `compose.production.yml`: version- and digest-pinned PostgreSQL, 3x-ui and Caddy images, private networks, healthchecks, persistent volumes, file-based secrets, log rotation, and restart policies.
- `../Dockerfile`: root-Cargo build with migrations, prompts, seed data and a pinned OpenCode CLI. The frontend build uses `web/Dockerfile`.
- `caddy/Caddyfile`: panel/API/subscription routing and direct/tunnel Xray routing without path rewrites.
- `.env.production.example`: non-secret configuration placeholders.
- `config-tunnel.env.example`: non-secret quick-tunnel runner configuration.
- `../scripts/checkpoint-create.sh` and `checkpoint-restore.sh`: encrypted PostgreSQL + 3x-ui SQLite checkpoints.
- `../scripts/update-top-domains.sh`: validated Tranco top-1,000 updater.
- `../scripts/config-tunnel.sh`: cloudflared supervisor/reconciler.

## 1. Prerequisites and DNS

Install Docker Engine with Compose v2 on the production host. Backups additionally require host-side `gpg`, `tar`, `sha256sum`, Python 3, and standard GNU utilities. The domain updater requires `curl` and Python 3. The tunnel runner requires `cloudflared`, `curl`, Python 3, and `flock`.

Create DNS records for:

- `panel.mezd.ir` for the web panel;
- `go.mezd.ir` for the direct Xray path;
- `t.go.mezd.ir` as the direct origin used by the quick-tunnel chain.

Initially use **DNS only** (gray cloud) for all three so Caddy can obtain publicly trusted ACME certificates. Allow inbound TCP 80/443 from the Internet; UDP 443 is optional HTTP/3 and can be blocked if unused. Keep SSH restricted separately. Do not firewall-docker bypass mistakes: review the host firewall and published Docker ports together.

## 2. Configure non-secret values and secrets

From the repository root:

```bash
cp deploy/.env.production.example deploy/.env.production
chmod 0600 deploy/.env.production
install -d -m 0700 deploy/secrets
umask 077
```

Edit `deploy/.env.production`. In particular, set the real 3x-ui panel username in `XRAY_USERNAME`, and make `XRAY_INBOUND_ID`, `DEFAULT_WS_PATH`, and `XRAY_WEB_BASE_PATH` match the panel. Do not put real passwords in this file.

For a first installation, the following generates independent random values. **Do not run these redirections over existing secrets during an upgrade or recovery.** Hex avoids URL-encoding ambiguity in the PostgreSQL URL.

```bash
openssl rand -hex 32 > deploy/secrets/postgres_password
openssl rand -hex 32 > deploy/secrets/bootstrap_admin_password
openssl rand -hex 32 > deploy/secrets/xray_password
openssl rand -hex 32 > deploy/secrets/tunnel_ingest_secret
openssl rand -hex 32 > deploy/secrets/telegram_webhook_secret
: > deploy/secrets/telegram_bot_token
# Keep empty while MASTERDNSVPN_ENABLED=false; generate an independent value before enabling it.
: > deploy/secrets/masterdnsvpn_agent_secret
printf 'postgres://mezd:%s@postgres:5432/mezd' \
  "$(tr -d '\r\n' < deploy/secrets/postgres_password)" \
  > deploy/secrets/database_url
chmod 0600 deploy/secrets/*
```

If `POSTGRES_USER` or `POSTGRES_DB` differs from `mezd`, create a matching `database_url` and correctly percent-encode any non-hex password. `database_url` and `postgres_password` describe the same credential and must be updated together.

Compose mounts these files as secrets; the backend reads supported `NAME_FILE` variables directly without printing secrets. This is file-based secret handling on a single Docker host, not a managed secret service. Protect the host and its backups, rotate values after disclosure, and consider a real secret manager for larger deployments.

`deploy/secrets/telegram_bot_token` is optional and can remain empty to disable Telegram. The webhook secret file is required by the backend even when Telegram is not configured. The optional read-only administrator assistant is disabled by default and no AI credentials are included. There is no self-healing executor.

## 3. Initialize 3x-ui and Xray

Start only the database and pinned 3x-ui image first:

```bash
docker compose --env-file deploy/.env.production \
  -f deploy/compose.production.yml up -d postgres 3x-ui
```

Forward the loopback-only panel over SSH from an administrator workstation:

```bash
ssh -N -L 2053:127.0.0.1:2053 USER@PRODUCTION_HOST
```

Then open `http://127.0.0.1:2053`. Set strong unique panel credentials, and put the same panel password in `deploy/secrets/xray_password`. Never change `XUI_ADMIN_BIND` to `0.0.0.0`; if the panel must be reached remotely, use SSH forwarding or a separately authenticated management VPN.

Create or identify a VLESS inbound with:

- listen address `0.0.0.0`, port `8443` inside the container;
- WebSocket transport and path `/ws` (or the exact `DEFAULT_WS_PATH` override);
- no inbound TLS at Xray, because Caddy terminates the outer TLS on the private application network;
- host handling compatible with both `go.mezd.ir` and `t.go.mezd.ir`;
- the numeric inbound ID configured as `XRAY_INBOUND_ID`.

The direct and quick paths intentionally converge on this inbound. Do not create a second UUID or rewrite `/ws`. Caddy passes WebSocket upgrades and preserves the URI. cloudflared changes the origin Host header to `t.go.mezd.ir`, so an Xray host allowlist that accepts only `go.mezd.ir` will break the fallback.

VMess and Trojan are optional and disabled while their inbound IDs are zero. To enable them, create separate VMess and Trojan WebSocket inbounds on internal ports `8444` and `8445`, paths `/vmess` and `/trojan`, then set `XRAY_VMESS_INBOUND_ID` and `XRAY_TROJAN_INBOUND_ID` to their distinct numeric panel IDs. Caddy forwards those paths to the corresponding ports on both Direct and Quick hosts. Do not point two protocols at the same inbound or WebSocket path. The panel provisions existing users during locked, periodically retried reconciliation and also checks readiness before issuing configurations; VMess uses `alterId=0`/`auto`, and Trojan uses that UUID as its independent inbound password. Once registered in `managed_xray_inbounds`, an inbound ID is immutable and cannot be removed through configuration alone: startup rejects the change rather than abandoning enabled clients or corrupting counter baselines. To retire or replace an inbound, stop the panel, disable clients and collect final counters, then perform a separately reviewed database/configuration decommission before starting again. Run real protocol and traffic reconciliation tests before enabling these protocols in production.

Disable 3x-ui's automatic update mechanism for production. The Compose reference is pinned to MHSanaei `v2.6.5` and digest `sha256:a5da1fbc2627155caefdc7fbfe11e8f287f2188dba0e227e9d516dddef4702f7`. PostgreSQL `16.6-alpine` uses manifest digest `sha256:1d04b9ba1d4996401f2552b51beda8187f175c0645c091e4781134fc9c9a3eef`; Caddy `2.8.4-alpine` uses `sha256:af32e97399febea808609119bb21544d0265c58a02836576e32a2d082c262c17`. These multi-architecture manifest digests were verified against Docker Hub's tag API on 2026-12-08; they are not per-architecture layer digests. Review release notes, resolve a fresh registry digest and test the new version/digest in staging before changing one.

## 4. Build, start, and check

```bash
docker compose --env-file deploy/.env.production \
  -f deploy/compose.production.yml config --quiet
docker compose --env-file deploy/.env.production \
  -f deploy/compose.production.yml build backend frontend
docker compose --env-file deploy/.env.production \
  -f deploy/compose.production.yml up -d
docker compose --env-file deploy/.env.production \
  -f deploy/compose.production.yml ps
```

Useful HTTP checks after DNS and certificates are ready:

```bash
curl --fail https://panel.mezd.ir/healthz
curl --fail https://go.mezd.ir/.well-known/mezd-tunnel-health
curl --fail https://t.go.mezd.ir/.well-known/mezd-tunnel-health
```

The dedicated upstream health route returns `mezd-tunnel-upstream-ok`; the backend requires that exact body and rejects redirects. These are HTTP checks, not proof of a valid VLESS authentication or WebSocket session. Test a real client on both paths. Backend health requires a successful PostgreSQL query. The 3x-ui healthcheck tests its panel TCP port; it does not prove every Xray inbound is configured correctly.

## 5. Cloudflare and GitHub Actions tunnel operation

### Direct path

`go.mezd.ir` does not depend on the GitHub runner. Keep it as the primary path. A quick-tunnel restart must not alter its DNS record, Caddy route, UUID, or WebSocket path.

If a hostname is changed from DNS-only to Cloudflare-proxied, use Full (strict) TLS, retain a valid origin certificate, and verify WebSockets and timeout behavior. Do not enable authenticated origin pulls unless Caddy is configured with the corresponding client certificate. Client-IP handling and Cloudflare Access policies also need review; do not put an Access interactive login in front of VLESS or the ingest endpoint. DNS-only is the simplest supported example.

### Quick-tunnel chain

On a GitHub Actions runner with a pinned, checksum-verified `cloudflared` installation, inject `TUNNEL_INGEST_SECRET` from the Actions secret store. Its value must exactly match `deploy/secrets/tunnel_ingest_secret` on the server. The supervisor executes `cloudflared --version` before validation/startup and requires at least `CLOUDFLARED_MIN_VERSION` (default `2024.1.0`). For a preinstalled binary, set `CLOUDFLARED_BINARY_SHA256` to its independently verified exact lowercase binary SHA-256; a mismatch fails closed. The terminal workflow separately requires a pre-existing binary to identify as its pinned release, otherwise its checksum-verified installer must be used.

```bash
set -a
source deploy/config-tunnel.env.example
set +a
export TUNNEL_INGEST_SECRET="$TUNNEL_INGEST_SECRET"  # supplied by CI, not the file
scripts/config-tunnel.sh validate
exec scripts/config-tunnel.sh run
```

The HTTPS upstream URL supplies upstream TLS SNI `t.go.mezd.ir`; `--http-host-header` supplies upstream HTTP Host `t.go.mezd.ir`. Client-facing TLS SNI and WebSocket Host remain the random quick hostname. The supervisor launches the equivalent of:

```text
cloudflared tunnel --no-autoupdate \
  --url https://t.go.mezd.ir \
  --http-host-header t.go.mezd.ir
```

It extracts a fresh lowercase `random.trycloudflare.com` hostname from cloudflared's protected log, waits for `https://HOST/.well-known/mezd-tunnel-health` to return HTTP 200 with the exact expected body and for the configured WebSocket path to answer an upgrade with HTTP 101, and publishes this backend-compatible JSON:

```json
{"action_run_id":"123456789","quick_hostname":"random.trycloudflare.com"}
```

`action_run_id` is null outside GitHub Actions. Publication is a bearer-authenticated `POST` to `https://panel.mezd.ir/api/v1/internal/tunnel`. The secret is sent to curl through stdin rather than curl arguments. cloudflared, curl and Python helpers start with an empty environment and an explicit allowlist limited to execution settings, CA/proxy variables and the non-secret Actions run ID; panel, terminal, snapshot, GitHub and AI credentials are not inherited. Request/response tracing must remain disabled. The random hostname is not an authentication credential; VLESS UUID secrecy is still required.

To disable publication, unset both `PANEL_TUNNEL_INGEST_URL` and `TUNNEL_INGEST_SECRET`. The supervisor will still create and health-check tunnels. With publication enabled, a failed panel POST is retried while the hostname remains healthy. The backend independently probes the hostname before activating it; a never-activated candidate whose probe failed may be re-probed on retry (generation fencing still blocks superseded candidates), while retired hostnames are terminal.

Request a restart without killing the supervisor:

```bash
scripts/config-tunnel.sh restart
# or, with the same trigger-path environment:
touch /workspaces/.config-tunnel-restart
# SIGHUP is also supported:
kill -HUP SUPERVISOR_PID
```

`scripts/config-tunnel.sh status` prints non-secret status JSON. The supervisor consumes and removes the trigger file, then launches and publishes a new hostname. It also restarts after cloudflared exits or three consecutive health failures. Logs and state default to a mode-0700 directory under `$RUNNER_TEMP`, or `/tmp/mezd-config-tunnel` elsewhere.

### Cloudflare caveats

Quick Tunnels are ephemeral, have random hostnames, and provide no production SLA. GitHub-hosted jobs also have execution limits and can be cancelled or lose network access. The workflow must re-run the supervisor in a fresh job before the job limit and must securely supply the ingest secret again. The existing `terminal.yml` also exposes an optional, separate `CONFIG_TUNNEL_ENABLED` supervisor; keep its variables and `TUNNEL_INGEST_SECRET` in GitHub Actions configuration.

The stable `/s/{subscription_token}` URL and token do **not** change. Its regenerated contents and any raw Quick `vless://` link do change whenever the quick hostname changes, so subscription clients must refresh and replace the old Quick entry. The Direct URI remains unchanged. Old random hostnames cannot be reserved or reliably recovered. If the runner is down, the direct `go.mezd.ir` configuration remains available, but the fallback will not. For a guaranteed fixed fallback hostname, use a separately designed named Cloudflare Tunnel with durable credentials and high availability instead of a quick tunnel.

The health endpoint proves the HTTPS quick-tunnel leg reaches Caddy; it is not a full Xray handshake. Keep real VLESS smoke tests and monitor the backend's tunnel health/incidents as well.

## 6. Optional per-user MasterDnsVPN

Keep `MASTERDNSVPN_ENABLED=false` until the privileged host agent and direct-resolver acceptance tests are complete. Follow [the MasterDnsVPN integration guide](../docs/MASTERDNSVPN.md) to build the pinned upstream server, install `agent.py` and configure a private agent URL and independent secret. The agent belongs on the host, not in the unprivileged panel container.

Each account receives a stable unique resolver port and 32-character AES-256-GCM key. Direct profiles use `SERVER_PUBLIC_IP:PORT`, so per-user direct mode does not require NS delegation. Resolver processes have separate unprivileged UIDs and scrubbed environments. Disable/expiry writes and fsyncs an on-disk tombstone before stopping the process, so agent/host restart cannot resurrect it. The agent HTTP listener defaults to eight concurrent requests, a backlog of 16 and 15-second header/body reads; tune the bounded `MASTERDNSVPN_HTTP_MAX_CONCURRENT` (1–64) and `MASTERDNSVPN_HTTP_TIMEOUT_SECONDS` (1–120) settings if staging demonstrates a need. Its example secret is deliberately empty and placeholder values fail startup.

Open only allocated UDP ports; never expose the agent port publicly. MasterDnsVPN nftables counters include DNS encapsulation overhead and unauthenticated packets to the allocated port; they are transport counters, not exact authenticated application bytes, and require a reviewed anti-flood policy. To disable the feature, keep the agent URL/secret configured until all host accounts have been stopped and final counters collected. Psiphon and multi-location configuration are not part of this deployment.

## 7. Encrypted checkpoints and restore

### Create

Store a long random backup passphrase in a separate, protected file with mode 0400 or 0600. Do not keep it beside offsite archives. Then, from the repository root:

```bash
install -d -m 0700 /var/backups/mezd
BACKUP_PASSPHRASE_FILE=/secure/path/mezd-backup-passphrase \
  BACKUP_DIR=/var/backups/mezd \
  scripts/checkpoint-create.sh
```

The script:

1. records which writers were running and stops backend and 3x-ui, leaving PostgreSQL running;
2. reads the actual `MAX(schema_migrations.version)` and creates a PostgreSQL custom-format dump plus a consistent SQLite backup of `/etc/x-ui/x-ui.db` through SQLite's backup API, including any committed WAL content;
3. records the derived schema, PostgreSQL server/image and 3x-ui image versions, then writes SHA-256 checksums for both databases and metadata;
4. tar/gzip-compresses the payload and encrypts it using GPG symmetric AES-256 with the passphrase read from a file;
5. writes a separate SHA-256 checksum for the encrypted `.tar.gz.gpg` artifact and restarts previously running writers.

This causes a short outage and provides a write-consistent snapshot of the two databases. Plaintext exists temporarily in a mode-0700 host temporary directory and is removed afterward; choose `TMPDIR` on protected storage. Successful and failed creation attempts are recorded in the panel on a best-effort basis; failure details contain only a sanitized stage name, not raw errors or credentials. Copy the encrypted archive and checksum offsite, and retain multiple generations. This is not PostgreSQL point-in-time recovery.

Set `COMPOSE_FILE` and `COMPOSE_ENV_FILE` if the default production paths are not used. Both scripts load configuration through Compose rather than echoing database credentials.

### Restore

**Restore is destructive: it drops and recreates the configured PostgreSQL database and replaces the 3x-ui SQLite database.** Test the procedure on an isolated staging host first.

```bash
BACKUP_PASSPHRASE_FILE=/secure/path/mezd-backup-passphrase \
  scripts/checkpoint-restore.sh /var/backups/mezd/mezd-checkpoint-TIMESTAMP.tar.gz.gpg
```

Type `RESTORE` at the prompt. `--yes` is available only for deliberate automation. The script verifies the encrypted-artifact sidecar when present and always verifies internal checksums before stopping writers. Before extraction it requires exactly the four expected regular, non-sparse files, rejects links, devices, duplicates, unexpected/traversal paths, extra entries, and payloads over the per-file or 16-GiB total uncompressed limits. It also validates the metadata schema as an integer and rejects versions above the script's explicit supported ceiling (6).

The restore stops writers, then performs an ordered `dropdb`, `createdb`, `pg_restore`, SQLite replacement, stale WAL/SHM removal and mode-0600 permission repair. Previously running backend and 3x-ui services start only after a successful data restore. The script then waits for PostgreSQL and those restarted writers to report Docker health before recording or reporting success (default timeout 180 seconds, poll interval 2 seconds; override with `RESTORE_HEALTH_TIMEOUT_SECONDS` and `RESTORE_HEALTH_INTERVAL_SECONDS`). If the data restore itself fails, writers intentionally remain stopped. If data was written but startup or health verification fails, the script records a sanitized failed event, exits nonzero and requires investigation; it does not claim a healthy restore.

For a schema-6 checkpoint on a host with `/var/lib/mezd/masterdnsvpn`, restore also stops `mezd-masterdnsvpn-agent.service` and runs the agent's local authoritative restore protocol. `prepare-restore` first fsyncs a global tombstone, stops every resolver and persists final nftables counters; even a manually restarted agent only stops accounts while that marker exists. After both databases are replaced, `finish-restore` re-reads final counters, deletes every host account and its counter rules, retains the counter-only audit report as root-only `.last-restore-counters.json`, and removes the tombstone last. The script resets only restored MasterDnsVPN protocol baselines to uninitialized zero before restarting the empty agent and backend. The backend then rebuilds host accounts **exclusively from restored PostgreSQL rows**; host-only/newer accounts never restart and old counter generations cannot be added to restored usage. Pre-checkpoint usage remains the restored database's snapshot, while post-checkpoint/pre-restore deltas are not automatically applied.

Automatic host detection uses the state directory. On a new/empty recovery host, or with non-default paths, set `MASTERDNSVPN_RESTORE_ENABLED=true`, `MASTERDNSVPN_STATE_DIR`, `MASTERDNSVPN_AGENT_SCRIPT`, `MASTERDNSVPN_AGENT_SERVICE` and `MASTERDNSVPN_BINARY` explicitly. `MASTERDNSVPN_NFT_BIN` is also configurable. Set `MASTERDNSVPN_RESTORE_ENABLED=false` only for a reviewed deployment that has never had host resolver state. Any prepare/cleanup failure leaves the agent stopped and the durable restore tombstone in place; do not start writers until the failed stage is resolved.

Afterward, sign in, verify users and Xray inbound IDs/UUIDs, and test direct and tunnel subscriptions. A healthy container check is not an application-level recovery drill. Rotate credentials if the recovery event involved disclosure.

### Disaster recovery on a new host

1. Install prerequisites and restore the repository, production environment file, and all eight secret files with their original permissions.
2. Point DNS only when ready; prevent an unintended public panel binding.
3. Run `docker compose ... up -d postgres` and `docker compose ... create backend 3x-ui` so the database service and stopped target containers exist.
4. Install the pinned MasterDnsVPN agent/binary if schema 6 uses that feature. On an empty state directory set `MASTERDNSVPN_RESTORE_ENABLED=true` for restore, then run `docker compose ... up -d` and inspect health.
5. Restart the Actions tunnel supervisor so it publishes a fresh random hostname. Do not attempt to reuse an old quick-tunnel URL.
6. Perform real login, subscription, direct VLESS, and fallback VLESS tests before declaring recovery complete.

## 8. Top 1,000 domains updater

The source is the [Tranco standard ranking](https://tranco-list.eu/), a research-oriented ranking hardened against manipulation, using its documented permanent URL `https://tranco-list.eu/top-1m.csv.zip`. Tranco combines reputable ranking inputs and documents its [methodology](https://tranco-list.eu/methodology). A popularity ranking is **not** a security allowlist and must not be treated as proof that a domain is safe.

```bash
scripts/update-top-domains.sh
# Or choose an explicit destination:
scripts/update-top-domains.sh /secure/shared/data/top-1000-domains.txt
```

The updater downloads only over HTTPS with a 16-MiB compressed ceiling, rejects encrypted/excessive ZIP entries, uncompressed data over 128 MiB and expansion ratios over 100:1, validates exactly 1,000 ordered unique rank/domain rows and domain syntax, and atomically replaces its output. It can also write checksum and source metadata. `update-top-sites.sh` applies the same download and ZIP limits to the runtime seed.

The backend's versioned source is `seed/top-sites.csv` (rank,domain), imported idempotently at boot. The initial seed already contains 1,000 Tranco rows. Refresh it with `scripts/update-top-sites.sh` and review the diff. Updating the separate `deploy/data/` output from the alternative updater has no runtime effect.

Domain-connection collection is off until logging is configured. Configure Xray's access log as `/var/log/xray/access.log`, enable SNI/HTTP sniffing on the reviewed inbound, and set `XRAY_ACCESS_LOG_PATH=/var/log/xray/access.log`. Compose shares `xray_logs` with 3x-ui read/write and the backend read-only; the worker retries while the file is absent and follows rotation. Standard 3x-ui does **not** provide exact per-user/per-domain bytes. Only recognized top-site connection events with an exposed domain are stored; full URLs, payloads and invented byte counts are never recorded.

## 9. Operations and upgrades

- Review logs with `docker compose ... logs --tail=200 SERVICE`; never enable debug request-header logging for bearer endpoints.
- Back up `postgres_data` and `xui_data` only through a consistent process such as the checkpoint script, not by copying live files.
- Keep `caddy_data` persistent so certificates and ACME account state survive recreation. Caddy configuration and PostgreSQL/Xray data use named volumes.
- Rebuild backend/frontend intentionally, review dependency lockfiles, and update pinned base images after staging tests. Do not use `latest` for 3x-ui. The MasterDnsVPN build/runtime base manifests are digest-pinned and its Go build disables VCS metadata, CGO and the linker build ID for repeatable output. The root backend and `web/` frontend Dockerfiles are also digest-pinned to verified registry manifests; their image contents still fetch OS/npm packages at build time, so snapshotting those package repositories remains a separate reproducibility hardening task. Update a base-image tag and digest together only after resolving the fresh manifest digest and staging the result.
- If ACME fails, check DNS, inbound TCP 80/443, proxy mode, and rate limits before repeatedly recreating Caddy data.
- A failing quick tunnel should not trigger changes to the direct path. Reconcile only the quick hostname and preserve UUID/WebSocket settings.
