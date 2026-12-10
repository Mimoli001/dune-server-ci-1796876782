# Verification and acceptance status

## Locally verified on 2026-12-07

The other client workspace is read-only for this work. Scratch builds and acceptance copies use `/tmp/opencode/dune-server/`; no generated dependency directory is staged.

- `cargo fmt --all -- --check`: passed.
- `cargo clippy --locked --all-targets -- -D warnings`: passed.
- `cargo test --locked --all-targets` with real local PostgreSQL 16: **39 unit tests and one comprehensive integration test passed**, including v4→v6 backfill for two legacy identities and their traffic baselines.
- `cargo build --release --locked`: passed.
- `python3 -m unittest tests/masterdnsvpn_agent_test.py -v`: **14 agent tests passed**, including assigned-port configuration, restart reconciliation, independent expiry, fail-closed disable, timeout/PID failure handling, stale-PID safety, environment scrubbing and systemd capability declarations.
- Pinned MasterDnsVPN commit `7198b45b86c7def2e226e41bcca3eca8ca2ea502`: server/client builds passed; `go test ./internal/udpserver ./internal/security` passed. `tests/masterdnsvpn_upstream_smoke.py` started two simultaneous real resolvers on distinct ports, restarted one through reconciliation, verified secret-free child environments, and retrieved a real HTTP response through the upstream client using AES-256-GCM.
- `npm ci`, `npm run build` and `npm audit --audit-level=high`: passed; zero reported npm vulnerabilities.
- `bash tests/checkpoint_scripts_test.sh`: **6/6 passed**, including the schema-6 ceiling and restore health success/failure.
- `bash -n` and ShellCheck `--severity=warning` for operations scripts: passed. The unrelated existing terminal script retains its pre-existing `DESKTOP_PORT` SC2034 warning.
- `docker compose ... config --quiet` with disposable placeholders: passed.
- Gitleaks scans of changed source/documentation and Git history: no leaks found.
- `cargo audit`: no known vulnerable crate was reported. Informational warnings remain for unmaintained `chrono 0.4.45` (`RUSTSEC-2026-0543`, no fixed upgrade) and yanked `pin-project-lite`.
- `git diff --check`: passed.

## Operations audit follow-up verified on 2026-12-08/09

- `PYTHONDONTWRITEBYTECODE=1 python3 -m unittest tests/masterdnsvpn_agent_test.py -v`: **20/20 passed**, including durable disable write-ahead/restart, authoritative restore quiescence/cleanup, placeholder-secret rejection, and measured two-request concurrency plus incomplete-header read timeout.
- `bash tests/checkpoint_scripts_test.sh`: **9/9 passed**. The strict event log verifies ordered `dropdb` → `createdb` → `pg_restore` → SQLite install → WAL/SHM removal → mode 0600, positive schema 6, MasterDnsVPN quiesce/final-counter/baseline ordering, and drop/create/restore/SQLite failure injection.
- `bash scripts/test-config-tunnel.sh`: passed digest/version rejection, healthy hostname activation, proxy/run-ID allowlisting and secret-free cloudflared/curl/Python environments.
- `bash -n scripts/*.sh tests/checkpoint_scripts_test.sh` and ShellCheck 0.10.0 `--severity=warning scripts/*.sh tests/checkpoint_scripts_test.sh`: passed with no warnings.
- Both domain updaters accepted a valid 1,000-row test archive and rejected an excessive ZIP expansion ratio and a download over 16 MiB. Passed.
- Compose validation with all **eight** explicitly checked disposable secret fixtures: passed. CI, terminal workflow and Compose YAML parsing also passed.
- A fresh local PostgreSQL 16.16 instance applied `0001` through `0006`; assertions confirmed four exact enabled `public.set_updated_at` trigger bindings and rejected a disabled trigger, a foreign-schema namesake and the wrong trigger function. Passed.
- `cargo fmt --all -- --check` and `cargo clippy --locked --all-targets -- -D warnings`: passed. `cargo test --locked --all-targets` against a fresh local PostgreSQL 16.16 `mezd_test` database: **47 unit tests and the real integration test passed**.
- Scoped `git diff --check` for the operations files: passed. A Docker-backed production restore and real public DNS/firewall acceptance were not run; these automated checks are not a new production acceptance claim.

## Priority-2 server audit follow-up verified on 2026-12-09

- `cargo fmt --all -- --check` and `cargo clippy --locked --all-targets -- -D warnings`: passed.
- `cargo test --locked --all-targets` against a fresh local PostgreSQL 16.16 `mezd_test` database (socket/data dir under `/tmp/opencode/dune-server`, loopback port 55432): **48 unit tests and the real integration test passed**, now including failed-candidate tunnel requeue/generation fencing, forced periodic reconciliation bypassing the in-process cache, and narrative/Persian/bare-profile-key AI credential screening.
- `PYTHONDONTWRITEBYTECODE=1 python3 -m unittest tests.masterdnsvpn_agent_test`: **21/21 passed**, including dead/zombie PID files being forgotten safely while a live unverified PID still fails closed.
- `bash tests/checkpoint_scripts_test.sh`: **9/9 passed**. `bash scripts/test-config-tunnel.sh`: passed with the supervisor now requiring the exact health body and a WebSocket 101 before publication. ShellCheck 0.9.0 `--severity=warning` over `scripts/*.sh` and the checkpoint test: passed.
- Compose validation with disposable placeholder secret files under `/tmp/opencode/dune-server/compose-check` (never in the repository): passed. Web `npm ci`, `npm test` (**8 files / 19 tests**), `npm run lint`, `npm run build` and `npm audit --audit-level=high` (zero vulnerabilities): passed.
- These are local/mock results. No real 3x-ui, Cloudflare/Quick Tunnel, Telegram, public-DNS/firewall or client acceptance is claimed by this pass.

## What the automated tests prove

The real PostgreSQL flow covers schema 6, native browser/Bearer sessions, CSRF/RBAC, session revocation, stable VLESS UUID and subscription token, VMess/Trojan catalog generation, exact concurrent and independent per-protocol counters, reset handling, quota/expiry disable, Telegram linking, Quick Tunnel ordering/replay protection, and normalized domain connection counts.

MasterDnsVPN coverage includes stable per-user AES-256-GCM keys, independently committed non-reused port reservations (including rollback), versioned profile decoding, agent HTTP contracts, combined Xray/DNS lifecycle, quota/expiry/delete, independent DNS counter resets and exclusion of custom profiles from generic Xray subscriptions. These are mocks and contract tests, **not proof of a working public DNS resolver**.

Python agent tests cover per-user configuration, validation, isolated reset, durable disable/delete across agent restart, expired accounts, authoritative restore cleanup, bounded HTTP concurrency/read timeouts, stale-PID safety, path traversal rejection, secret-free child environments and systemd declarations. The pinned upstream Go server and its relevant upstream test packages pass locally. The repeatable smoke harness uses fake nftables counters and non-root local credentials; host-side privileged UID isolation, nftables, public firewall and anti-flood behavior still require real acceptance.

The frontend TypeScript/Vite build covers the Dune-inspired design, native account management and VLESS/VMess/Trojan/MasterDnsVPN cards. Psiphon and multi-location code, routes, tables, pages and environment settings have been removed rather than merely hidden.

Checkpoint shell tests use strict ordered mocks for Docker, GPG, systemctl and the local agent; they test data-pipeline failure injection but are not a production restore drill or proof of real nftables/SQLite service consistency. Migration files are forward-only; create and verify a checkpoint before applying them to production. The prototype fingerprint additionally requires enabled triggers on their exact public tables bound to `public.set_updated_at`, preventing same-named triggers elsewhere from satisfying migration baseline detection.

## Not yet externally accepted

1. Real pinned 3x-ui/Xray lifecycle for VLESS, VMess and Trojan, real traffic, exact counter reconciliation and network-level quota/expiry blocking.
2. Direct `go.mezd.ir`, Cloudflare/DNS/certificates and three real Quick Tunnel replacements with Host/SNI/WebSocket verification and unchanged Direct connectivity.
3. Real MasterDnsVPN host-agent acceptance: privileged per-UID isolation, allocated public UDP ports, wrong-key rejection, random-flood/spoofed-packet accounting and rate limits, direct and recursive resolvers, nftables counters, restart identity stability, disable/quota/expiry and cleanup.
4. v2rayNG, NekoBox, sing-box and native Dune client compatibility, including the versioned MasterDnsVPN profile adapter. The separate client must implement `docs/DUNE_CLIENT_INTEGRATION.md`; its repository is not modified here.
5. Real Telegram UX, provider calls, production checkpoint/restore, infrastructure fault injection, browser visual/RTL/accessibility review and sustained staging soak.

`AI_ASSISTANT_ENABLED` and `MASTERDNSVPN_ENABLED` remain `false` until their relevant real acceptance tests pass. There is no Psiphon or multi-location feature in the current release.
