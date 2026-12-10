# MasterDnsVPN per-user direct-resolver integration

Upstream: <https://github.com/masterking32/MasterDnsVPN>, pinned for the reference deployment to commit `7198b45b86c7def2e226e41bcca3eca8ca2ea502`.

## Security model

MasterDnsVPN is not an Xray inbound and has no standard `vless://`-style share link. The official server uses one encryption codec per process, so putting every panel user on one process would mean a shared key and would let a disabled user reconnect with an old profile.

This integration therefore uses an isolated direct resolver per user:

```text
Dune MasterDnsVPN client
  -> public recursive resolver OR direct server-IP:unique-UDP-port
  -> that user's own MasterDnsVPN process on the US host
  -> destination
```

Every `service_identities` row receives exactly once:

- a random 32-character URL-safe key in the exact text format required by the pinned upstream AES-256-GCM loader;
- a unique UDP resolver port in `20000..60999`, reserved in an independently committed transaction and never reused after deletion, rollback or failed upstream compensation;
- the normal stable VLESS UUID and subscription token, unchanged.

Password changes, quota edits, expiry extension, enable/disable, checkpoints and Quick Tunnel replacement never rotate the key or port. A user cannot select another user's resolver unless they also possess that user's profile secret. Profile contents must never appear in logs or AI prompts.

`MASTERDNSVPN_ENABLED=false` by default. Enabling it requires the host agent, public IP literal and independent agent secret.

## Direct resolver versus public recursive DNS

The per-user profile contains `SERVER_PUBLIC_IP:UNIQUE_PORT`, so the client can send DNS queries directly to its own resolver. This does **not** require an NS delegation and works with the resolver syntax documented by upstream (`IP:PORT`).

Using a public recursive resolver requires a properly delegated tunnel domain and firewall/DNS acceptance testing. The per-user direct mode is the reference because it does not depend on NS propagation. `MASTERDNSVPN_DOMAIN` still must match client and server; it defaults to `d.mezd.ir`.

Only the US server is used. There is no Psiphon or multi-location mode.

## Native profile

`GET /api/v1/me/configs` adds an item to `servers` only when the feature is enabled:

```json
{
  "name": "alice MasterDnsVPN Direct",
  "uri": "masterdnsvpn://BASE64URL_NO_PAD_JSON",
  "protocol": "masterdnsvpn",
  "route": "dns",
  "country_code": "US",
  "city_en": "New York",
  "city_fa": "نیویورک"
}
```

The decoded JSON has this versioned shape:

```json
{
  "schema": "dune.masterdnsvpn.v1",
  "domains": ["d.mezd.ir"],
  "resolvers": ["203.0.113.10:23456"],
  "encryption": {
    "id": 5,
    "name": "aes-256-gcm",
    "key": "per-user-secret"
  },
  "mode": "socks5",
  "listen": {"ip": "127.0.0.1", "port": 18000}
}
```

The URI scheme is a Dune-specific versioned container, not an upstream standard. The client must decode it and construct either:

1. upstream `client_config.toml` and `client_resolvers.txt`, using `DATA_ENCRYPTION_METHOD=5`, `PROTOCOL_TYPE="SOCKS5"`, the unique key/domain/resolver and loopback SOCKS listener; or
2. the equivalent supported MasterDnsVPN core/outbound configuration. Do not send this payload to the Xray parser or claim Xray supports it.

The generic `/s/{token}` subscription intentionally contains only VLESS/VMess/Trojan entries. Native clients must call `/me/configs` after Bearer login to obtain MasterDnsVPN profiles. Do not expose the encryption key in public profiles, telemetry or error messages.

## Host agent

`deploy/masterdnsvpn/agent.py` is the privileged host-side reference agent. It never runs inside the panel container and does not expose the Docker socket.

For each account it:

- starts the pinned server with a secret-free environment and a distinct unprivileged UID/GID derived from the stable port; only the small host agent retains nftables privileges;
- stores configuration/key files atomically as root-owned mode-0440 files readable only by that resolver's group, so one resolver cannot read or modify another user's identity;
- binds the upstream server to that user's assigned UDP port (not shared port 53) and performs a real DNS response probe before reporting success;
- restarts a resolver if its domain/configuration changes and reconciles crashed processes after agent/host restart;
- writes and fsyncs a durable per-user disable tombstone plus disabled metadata **before** stopping on disable/expiry, independently re-checks expiry every 15 seconds when the panel is unavailable, and removes the account on deletion without changing the stable database identity; a restart reads the tombstone and cannot resurrect a host-only disabled process; PID files belonging to vanished or zombie processes are forgotten safely, while a live PID whose executable/cwd cannot be verified fails closed and is never signalled;
- adds per-port nftables input/output counters and reports real network bytes, including DNS encapsulation overhead;
- resets only that user's counters during traffic reset;
- uses `LOG_LEVEL="WARN"` because the upstream entrypoint prints the active key at INFO level.

These counters are DNS transport bytes, not claims of exact application payload or authenticated-session bytes. They join the same monotonic per-user quota accounting as Xray protocols. A counter decrease is treated as a reset and never as negative usage. Because an unauthenticated UDP flood can also increase a port's counters, production enablement requires flood/spoofing tests and an external rate-limit/DDoS policy; do not describe these values as exact user application traffic.

### Agent HTTP contract

The panel calls the agent on the private configured URL with `Authorization: Bearer $MASTERDNSVPN_AGENT_SECRET`:

- `POST /v1/users/{user_uuid}/sync` — `{key,port,domain,enabled,expires_at}`;
- `GET /v1/users/{user_uuid}/traffic` → `{up,down,running}`;
- `POST /v1/users/{user_uuid}/reset`;
- `POST /v1/users/{user_uuid}/delete`.

The key is accepted only by the private agent and is never returned in an error. The listener has bounded request threads/backlog and socket read timeouts (`MASTERDNSVPN_HTTP_MAX_CONCURRENT`, default 8, maximum 64; `MASTERDNSVPN_HTTP_TIMEOUT_SECONDS`, default 15, maximum 120), in addition to the 32-KiB JSON body ceiling. Agent failures keep the previous traffic baseline and fail user mutations closed. Disable operations always attempt both Xray and MasterDnsVPN even if one upstream fails. Reconciliation runs under the per-user database lock, reloads current account state, and retries periodically in the background without aborting the API or tearing down working Direct service. Configurations are emitted only after successful reconciliation.

To decommission MasterDnsVPN, set `MASTERDNSVPN_ENABLED=false` but retain the agent URL/secret until periodically retried reconciliation has stopped every stored resolver and their final counters have been collected. Removing all agent settings first would strand host-side state and is not a supported decommission procedure.

### Authoritative checkpoint restore

Host files and nftables rules are deliberately not an independent account database. `scripts/checkpoint-restore.sh` stops the local agent and invokes `agent.py prepare-restore` before replacing PostgreSQL. That command fsyncs `.restore-in-progress`, stops every resolver and persists final counters. The global marker makes startup reconciliation and every normal mutation fail closed, so host-only accounts cannot restart during recovery.

After PostgreSQL and SQLite are restored, `agent.py finish-restore` collects the last quiesced counters, deletes all per-account files/rules and saves only the root-only counter audit `.last-restore-counters.json`. The restore script marks restored MasterDnsVPN counter baselines uninitialized, starts the previously running empty agent and then the backend. Only restored `users`/`service_identities` rows are synced back. Failure leaves the tombstone and stopped writers for manual recovery. See `deploy/README.md` for new-host overrides; never copy old account directories into a restored state tree.

## Deployment outline

Build the pinned upstream binary with `deploy/masterdnsvpn/Dockerfile`, place it at `/opt/mezd/masterdnsvpn/masterdnsvpn-server`, and install `agent.py` beside it. Both base-image manifest digests are pinned, the upstream commit is verified after checkout, and the Go build disables VCS metadata/CGO/linker build ID. Do not execute the upstream installer or download an unpinned `latest` image.

Example source-build artifact extraction:

```bash
docker build -t mezd-masterdnsvpn-build:7198b45 deploy/masterdnsvpn
container_id="$(docker create mezd-masterdnsvpn-build:7198b45)"
sudo install -d -m 0755 /opt/mezd/masterdnsvpn
docker cp "$container_id:/opt/mezd/masterdnsvpn/masterdnsvpn-server" /tmp/masterdnsvpn-server
sudo mv /tmp/masterdnsvpn-server /opt/mezd/masterdnsvpn/masterdnsvpn-server
docker rm "$container_id"
sudo chmod 0755 /opt/mezd/masterdnsvpn/masterdnsvpn-server
sudo install -m 0700 deploy/masterdnsvpn/agent.py /opt/mezd/masterdnsvpn/agent.py
```

Configure `/etc/mezd/masterdnsvpn/agent.env` from `agent.env.example`, with a unique random secret and `MASTERDNSVPN_AGENT_LISTEN` restricted to the private host/backend network. The shipped secret is intentionally empty; empty, short, whitespace-padded and `CHANGE_ME`/`REPLACE_`/`PLACEHOLDER` values refuse startup. Port 9090 must not be publicly reachable. Install `mezd-masterdnsvpn-agent.service`, then start and verify the service.

Set in the panel environment:

```dotenv
MASTERDNSVPN_ENABLED=true
MASTERDNSVPN_DOMAIN=d.mezd.ir
MASTERDNSVPN_PUBLIC_IP=203.0.113.10
MASTERDNSVPN_AGENT_URL=http://172.31.0.1:9090
MASTERDNSVPN_AGENT_SECRET=<independent-secret>
```

Open only allocated UDP resolver ports on the public host firewall. Do not expose the agent port. Test direct connectivity, wrong-key rejection, random-flood/spoofed-packet accounting, per-user disable/quota/expiry, independent traffic counters and process restart stability before enabling users. The reference agent requires `nft` and Python 3 on the host; its systemd unit grants only the capabilities needed for nftables/process control and includes `AF_NETLINK`. `StateDirectory` creates the writable state path on a clean host; resolver UIDs are numeric and need no `/etc/passwd` entries. Reserve the numeric UID/GID range `220000..260999` exclusively for these resolvers and do not assign it to other host services.

To repeat the local upstream data-path smoke test after building the pinned client/server sources:

```bash
MASTERDNSVPN_TEST_UPSTREAM_DIR=/path/to/MasterDnsVPN \
MASTERDNSVPN_TEST_SERVER_BINARY=/path/to/masterdnsvpn-server \
MASTERDNSVPN_TEST_CLIENT_BINARY=/path/to/masterdnsvpn-client \
python3 tests/masterdnsvpn_upstream_smoke.py
```

The harness uses loopback and fake nftables counters. It does not replace the real host acceptance tests below.

## Acceptance status

Rust contract tests validate the profile and agent HTTP behavior. The real PostgreSQL integration covers legacy key/port backfill, stable identity, combined lifecycle, quota/expiry/delete, custom subscription filtering and independent counter accounting. Twenty-one Python tests cover agent configuration, validation, durable disable/delete and restart reconciliation, authoritative restore, bounded HTTP behavior, independent expiry, stale/dead/zombie-PID safety, environment scrubbing and per-user reset. The pinned upstream source builds and its relevant upstream tests pass. `tests/masterdnsvpn_upstream_smoke.py` is the repeatable local harness: it starts two real per-port resolvers, exercises crash recovery and secret-free child environments, and carries a real HTTP response through the direct resolver with AES-256-GCM. It uses fake nftables counters and proves the local data path, not privileged host isolation, public DNS/firewall reachability or anti-flood safety.

No real public DNS, firewall, resolver, native-client or production Psiphon test is claimed. Psiphon and multi-location code/configuration have been removed rather than disabled.
