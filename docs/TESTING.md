# Verification and acceptance status

## Locally verified on 2026-12-02

The following checks were run in this workspace against the current changes:

- `cargo fmt --all -- --check`: passed.
- `cargo clippy --locked --all-targets -- -D warnings`: passed.
- `cargo test --locked --all-targets` with a real local PostgreSQL 16 database: **29 unit tests and one comprehensive integration test passed**. The integration test is not skipped when `TEST_DATABASE_URL` is supplied.
- `cargo build --release --locked`: passed.
- `npm ci`, `npm run build` and `npm audit --audit-level=high` in `web/`: passed; zero reported npm vulnerabilities.
- `cargo audit`: no known vulnerable crate was reported. RustSec still reports the informational unmaintained warning `RUSTSEC-2026-0543` for `chrono 0.4.45`; no fixed upgrade is currently available.
- Gitleaks 8.30.1 scans of both the working tree and all 32 Git commits: no leaks found.
- `bash -n` and ShellCheck `--severity=warning` for operations scripts, the existing development-terminal script and `tests/checkpoint_scripts_test.sh`: passed.
- Mocked checkpoint behavioral suite: **6/6 passed**, covering schema metadata, sanitized creation failure records, malicious archive rejection, the schema-5 ceiling and restore health success/failure.
- `docker compose ... config --quiet` with disposable placeholder files: passed. No real secret was used.

## What the automated tests actually prove

The real PostgreSQL integration flow covers fresh migrations and a v4-to-v5 upgrade with legacy incident backfill, rejection of an incomplete prototype baseline, login and generic JSON errors, CSRF/RBAC, user create/update/delete, exact concurrent counter deltas, reset handling, real quota/expiry disable calls against the mock upstream, stable UUID/subscription token, password-reset session revocation, Direct subscription generation, Telegram link/unlink invalidation and stale-nonce replay, IP-only login cooldown, delayed tunnel activation, retired-hostname replay, stale health results, and normalized batched domain connection counts.

The Xray HTTP contract tests reject HTML/null/negative traffic responses, preserve stable UUIDs and verify the sole-client disabled-tombstone fallback. These are mocks and contract tests, **not real 3x-ui/Xray acceptance**.

AI unit tests cover credential-shaped input rejection, bounded UTF-8 output, generic provider-exit errors, stdin prompt delivery and concurrent pipe draining. The production image installs the deny policy as managed system configuration. No real provider was called.

Checkpoint shell tests mock Docker and GPG. They do not constitute a production checkpoint/restore drill. Migration files are forward-only; create and verify a checkpoint before applying them to production.

## Not yet externally accepted

The following require real infrastructure, credentials or client devices and **were not claimed as passed**:

1. A pinned real 3x-ui/Xray lifecycle and generated client traffic with exact counter reconciliation.
2. Real network blocking at quota and expiry boundaries, and restart identity stability on the production services.
3. Direct `go.mezd.ir`, Cloudflare/DNS/certificate behavior and three real Quick Tunnel replacements to `t.go.mezd.ir` with Host/SNI/WebSocket validation.
4. v2rayNG, NekoBox and sing-box compatibility, including subscription refresh behavior.
5. Real Telegram messages, link/unlink UX, replay/injection cases and new Bot API feature fallbacks.
6. Real OpenCode/9router provider calls, model failover, hostile effective-policy tests, prompt injection and malformed provider output. The assistant remains disabled by default and no gateway is started by Compose.
7. Production checkpoint/restore onto an empty host and application-level recovery verification.
8. PostgreSQL, 3x-ui, cloudflared and provider fault injection proving Direct remains available and no unsafe upstream drift persists.
9. Sustained staging soak, real access-log rotation/load testing, and production secret/dependency-scanning gates beyond the local checks above.

`AI_ASSISTANT_ENABLED` must remain `false` until the relevant provider, sanitized-prompt and effective-policy acceptance tests pass. There is no incident executor or self-healing replacement.
