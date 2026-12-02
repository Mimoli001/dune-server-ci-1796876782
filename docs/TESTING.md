# Verification and acceptance status

## Completed locally on 2026-12-01 and 2026-12-02

- `cargo test --all-targets`: passed.
- `cargo clippy --all-targets -- -D warnings`: passed.
- `cargo build --release --locked`: passed.
- `npm run build` in `web/`: passed (TypeScript and Vite production bundle).
- `bash -n .github/terminal/terminal.sh` and all operation scripts: passed.
- `docker compose ... config --quiet` with disposable placeholder secrets: passed; no real secret was used.
- `npm audit --audit-level=high`: zero reported vulnerabilities.
- Gitleaks repository scan: no findings.
- `cargo audit`: zero known vulnerabilities after upgrading SQLx to 0.9.1 and removing the migration feature's unrelated drivers. RustSec still reports an informational unmaintained warning for `chrono`; no patched upgrade is currently available, and date handling remains covered by the integration suite.
- Real PostgreSQL 16 integration test (`tests/real_api.rs`): passed with login, CSRF-equipped admin creation, RBAC, stable UUID/token, subscription generation and Direct config.
- Real PostgreSQL counter test: 100 up + 200 down produced 300 used bytes; two concurrent polls did not double-count; counters reset to 50/50 added exactly 100 more. Advisory-lock serialization was exercised by the concurrent test.
- HTTP contract tests reject HTML login responses and null traffic objects instead of converting them to zero usage. The delete contract test verifies the stable VLESS UUID is used, not the traffic lookup email.
- CSRF rejection, quota-exhausted PATCH rejection and upstream/local user deletion were added to the real PostgreSQL integration flow.
- A concurrent admin reset and traffic poll finished with zero usage in both orderings, and `subscription-userinfo` was verified as `upload=0; download=0`. Post-reset headers use accounted counters rather than historical samples.
- A 3x-ui last-client contract test verifies that a rejected sole-client deletion falls back to disabling the UUID, never leaving it enabled.
- Release-binary boot against real PostgreSQL: migrations, bootstrap admin and exactly 1000 imported Tranco rows verified. Health endpoint passed. Admin and regular-user login, user creation and Direct config generation passed against a local 3x-ui HTTP contract fake.

## Additional second-review verification

- Advisory-locked enable/disable/update paths, migration locking, Telegram update idempotency and link invalidation were rechecked with the real PostgreSQL integration flow.
- The assistant now has a hard all-tool deny policy, scrubbed child environment, bounded output, process concurrency limits and secret rejection before storage/provider calls.
- Tunnel activation rejects redirects, requires the dedicated `mezd-tunnel-upstream-ok` body and leaves the active endpoint unchanged on replacement probe failure. Repeated failures retire the endpoint from subscriptions.
- ShellCheck (`--severity=warning`), Compose validation, GPG round-trip encryption and all unit/integration tests pass after these changes.
- The actual Caddy 2.8.4 binary validated `deploy/caddy/Caddyfile`, including the dedicated upstream health marker.
- Notification delivery uses atomic `SKIP LOCKED` claims, retry delays and crash recovery; migration version 4 passed in the real integration database.
- `node --check` passed for all terminal JavaScript after child-environment hardening.
- Telegram linking was exercised through the real callback handler: the current nonce and all older requests are consumed, web unlink revokes pending requests, and completed duplicates are distinguished from in-progress updates without misreading SQL NULL.

## Not yet externally accepted

The following require infrastructure/credentials and MUST NOT be marked as passed:

- Real 3x-ui/Xray lifecycle and generated client traffic. A real binary was downloaded and checksum-verified, but this workspace has no Docker daemon or permission to create its required service directory, so no real 3x-ui result is claimed.
- Direct `go.mezd.ir`, Quick Tunnel chains to `t.go.mezd.ir`, DNS, Cloudflare certificates and three Quick hostname replacements.
- v2rayNG, NekoBox and sing-box client tests.
- Real Telegram bot messages, link/unlink and new Bot API feature fallbacks.
- Real OpenCode/9router provider calls and model failover for the read-only assistant. It remains disabled and the backup was not imported.
- Production checkpoint/restore on an empty host and sustained staging soak test.

`AI_ASSISTANT_ENABLED` must remain `false` until provider and sanitized prompt tests pass. The removed self-healing system has no replacement and must not be reintroduced without an explicit new requirement.
