# AGENTS.md — Mezd Panel engineering contract

## 1. Product and repository

This repository contains two related but distinct systems:

1. `.github/terminal/` and `.github/workflows/terminal.yml`: the existing persistent development terminal. Preserve its unrelated terminal, file explorer, browser, snapshot, OpenCode and 9router behavior.
2. The new Mezd Panel: a bilingual VLESS management product with a Rust backend, React web panel, PostgreSQL, 3x-ui/Xray, Telegram and strictly guarded AIOps.

The GitHub Actions terminal is a development/recovery environment, not a promise of production-grade VPN hosting. Production deployment assets live in `deploy/`.

## 2. Repository boundary: server/private versus client/public

- `/workspaces/Dune-server` is exclusively the server-side and private-mode project. Public-mode configuration sources, public server catalogs and public-mode client behavior do not belong in this repository.
- `/workspaces/Dune` is the separate native client project. Its public mode has exactly two provider types, JumpJump and Lantern, which must synchronize and connect to their respective real providers. Client work must preserve the server/private boundary and consume only the documented private API from this repository.

## 3. Non-negotiable user identity invariants

- A regular user's VLESS UUID and subscription token are generated exactly once.
- Restart, password change, quota change, expiry extension, disable/enable, checkpoint and Quick Tunnel replacement MUST NOT change either value.
- Username is assigned by an administrator and is immutable by the user. Users may change their own password; administrators may reset it.
- Disable expired or exhausted users without deleting their service identity. Re-enable with the same UUID. If 3x-ui rejects deleting its sole client, keep that client disabled as a tombstone; never leave it enabled after local deletion.
- Passwords are Argon2id hashes. Never log or send passwords, session tokens, subscription tokens, database credentials, 3x-ui credentials, Telegram tokens or AI credentials to an AI provider.
- Subscription URLs are stable; their generated contents reflect the currently active Quick Tunnel.

## 4. Network contract

### Direct

`Client -> go.mezd.ir:443 -> Cloudflare -> configured ingress -> Xray`

### Quick Tunnel

`Client -> NEW_RANDOM.trycloudflare.com -> cloudflared in GitHub Actions -> https://t.go.mezd.ir -> Xray`

Every new Quick Tunnel hostname must be connected to `https://t.go.mezd.ir`, with the correct upstream Host/SNI and unchanged WebSocket path. This is a cloudflared upstream relationship, not a DNS record created under `trycloudflare.com`.

- Client TLS SNI and WebSocket Host for the Quick config use the current random Quick hostname.
- Upstream TLS and Host use `t.go.mezd.ir`.
- Both Direct and Tunnel use the same per-user UUID and path.
- A Quick hostname is activated only after a real TLS/HTTP health check. Old endpoints are retired, never silently reused.
- Subscription generation reads the single active endpoint; do not rewrite every user row when the hostname changes.
- A raw `vless://` Quick link necessarily changes when its random hostname changes. Only the stable subscription can distribute the replacement automatically.
- Never interrupt Direct to repair Tunnel. Never restart Xray to restart cloudflared.
- `Location` configs are reserved for a later feature flag and are not part of the current release.

## 5. Backend architecture

The backend is a modular Rust binary, not a collection of microservices.

- `src/api/`: Axum HTTP handlers, role checks and CSRF enforcement.
- `src/auth.rs`: opaque database-backed sessions and revocation.
- `src/security.rs`: Argon2id, random tokens, hashes and validation.
- `src/domain.rs`: persisted domain records and public DTOs.
- `src/xray.rs`: versioned 3x-ui adapter. Keep API-specific behavior behind `XrayService`.
- `src/traffic.rs`: counter deltas, samples, quota/expiry enforcement and sanitized domain events.
- `src/subscription.rs`: VLESS URI and subscription generation.
- `src/tunnel.rs`: validated Quick endpoint ingestion and activation.
- `src/telegram.rs`: typed Telegram Bot API client and account linking.
- `src/ai.rs`: read-only OpenCode administrator chat with provider fallback and output limits.
- `src/workers.rs`: bounded background workers.

Use PostgreSQL through the PostgreSQL-only runner in `src/migrations.rs`; register each new migration both in its version list and its explicit `include_str!` match arm. Do not enable SQLx's multi-database `migrate` feature. No production SQLite replacement for the panel database. The 3x-ui SQLite database is backed up consistently by the operations scripts.

## 6. Authentication and authorization

- English (`en`) is the default UI/bot language; Persian (`fa`) is fully supported and stored per user.
- Session cookies are opaque, hashed in the database, `HttpOnly`, `Secure` in production and `SameSite=Strict`.
- All cookie-authenticated mutations require `X-CSRF-Token`, except login and independently authenticated webhooks.
- Every admin route checks the role on every request. Telegram callbacks re-check the Telegram identity, request nonce, expiry and current binding.
- Login failures use generic responses and per-username/IP exponential cooldown. Do not introduce username enumeration.
- Telegram linking starts in the authenticated web panel using a numeric ID and finishes with an in-bot confirmation. A nonce is single-use and expires after ten minutes. Each Telegram ID binds to at most one account.
- Linked users can unlink from web or Telegram. Unlinking revokes the trust associated with that Telegram identity.
- AI administration is admin-only. Ordinary users never receive system logs or administrative AI capabilities.

## 7. Telegram UX

Use official Bot API capabilities with graceful fallback:

- HTML formatting with strict escaping of every dynamic value;
- inline keyboards, styled confirmation buttons and `answerCallbackQuery`;
- `copy_text` for the unlinked numeric ID, with `<code>` fallback;
- localized command menus and English/Persian templates;
- safe chunking that never splits HTML tags/entities;
- optional `sendMessageDraft` for AI progress, always followed by a final `sendMessage`;
- no dependence on new Bot API features for login, quota enforcement or config delivery.

Do not put secrets in callback data. Callback nonces are random, single-use and limited to 64 bytes.

## 8. Traffic semantics

- Per-user upload/download comes from real Xray/3x-ui counters.
- Persist the last counters and calculate monotonic deltas. If a counter decreases, treat it as a reset; never add a negative value or double-count.
- Store hourly samples and expose daily aggregates. Poll with bounded concurrency and avoid N+1 database queries.
- Quota zero means unlimited. Used bytes are upload plus download.
- Enforce quota and expiry in the background and expose an admin enable endpoint that rejects invalid reactivation.
- `top_sites` contains a versioned list of 1000 domains from a documented source.
- Standard 3x-ui does not provide exact per-user, per-domain byte counters. Domain access logs may produce connection counts only when SNI/HTTP sniffing exposes the domain. Never label connection counts as bytes and never invent per-domain traffic.
- Do not record full URLs, content or credentials. Exact per-domain bytes require separately reviewed and tested Xray instrumentation.

## 9. Checkpoints and incidents

Keep development-terminal snapshots and production backups distinct.

- Warn the administrator near the safe time margin, before the final checkpoint, after success/failure and after a healthy restore.
- Production checkpoints include consistent PostgreSQL and 3x-ui SQLite backups, checksums, versions and a tested restore path.
- Manual checkpoint triggers are allowed only when `CHECKPOINT_TRIGGER_ENABLED=true` and a real consumer exists. Never report an unconsumed trigger as a completed checkpoint.
- Incident records and health monitoring remain, but there is no AI incident worker, automatic diagnosis or self-healing action.

## 10. Read-only administrator assistant

`AI_ASSISTANT_ENABLED=false` by default. The optional web/Telegram assistant answers administrator questions and nothing else.

Model IDs, never credentials, are configured with `AI_MODEL_9ROUTER_1..3` and `AI_MODEL_OPENCODE_FREE_1..2`. Use `opencode run --standalone --model ...`; do not use `--auto`. The authoritative prompt is `prompts/assistant_system.md` and the restricted working directory is `ai-sandbox/`.

There is no incident executor, action proposal, action approval, automatic repair, workflow handoff, shell, direct SQL, dependency upgrade, Xray restart, UUID mutation, user mutation, DNS/firewall change or credential access. Assistant output is plain text, size-limited, rate-limited and treated as untrusted content. A hard policy denies every tool action; the child environment is scrubbed and output/process concurrency is bounded. Existing VLESS connectivity is independent of assistant availability.

## 11. Code quality and security

- Follow existing naming and module boundaries. Keep changes focused.
- No `unsafe` Rust. Prefer typed DTOs and explicit errors.
- Use parameterized SQL. Escape Telegram HTML and frontend-rendered content.
- Do not commit `.env`, the 9router backup, private keys, real provider responses or runtime databases.
- Do not print secrets in tests or CI logs.
- Preserve unrelated terminal code and user work.
- Run `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, frontend build and relevant integration tests before declaring completion.
- Release builds use thin LTO and one codegen unit; reliability is more important than micro-optimizations.

## 12. Required real acceptance tests

Before calling the system operational or enabling the optional assistant:

1. Create/update/disable/delete users against a pinned real 3x-ui instance.
2. Generate real client traffic and reconcile exact per-user counters without double-counting.
3. Verify quota and expiry actually block access.
4. Restart services and prove UUID/subscription stability.
5. Replace Quick Tunnel at least three times; validate every new hostname to `t.go.mezd.ir`, Host/SNI, WebSocket and unchanged Direct.
6. Test at least v2rayNG, NekoBox and a sing-box client in a real staging environment.
7. Test Telegram link/unlink, wrong IDs, replayed callbacks, HTML injection and English/Persian behavior.
8. Test login cooldown, CSRF, RBAC and session revocation.
9. Restore a production checkpoint onto an empty environment.
10. Inject PostgreSQL, 3x-ui, cloudflared and AI provider failures; prove Direct remains safe.
11. Test prompt injection and malformed assistant output; prove no system action is possible.
12. Run secret/dependency scanning and a sustained staging soak test.

Mock/unit tests alone are not operational acceptance.

## 13. Definition of done for changes

A change is complete only when its behavior is implemented, authorization and failure paths are covered, migrations are reversible or explicitly forward-only with a backup, documentation matches reality, relevant tests pass, and no uncommitted secret was introduced. Do not claim external DNS, Cloudflare, Telegram, 3x-ui or provider tests were run unless their real outputs are available.

## 14. Workspace hygiene and checkpoint safety

- Keep the checkout clean. Install dependencies, toolchains and caches outside the repo whenever possible; never let regenerable data end up in a state snapshot.
- Preferred scratch root: `/tmp/opencode/dune-server/` (ephemeral, outside the checkout, not snapshotted). Use `mktemp -d` beneath it and delete it when finished. For data that must survive a session but stay out of the snapshot, use `$HOME/.cache/dune-server/` (the checkpoint excludes `.cache` by name).
- If a tool must write inside the repo, use only standard ignored names — `node_modules/`, `.venv/`, `__pycache__/`, `target/`, `build/`, `dist/`, `.next/`, `.cache/`, `.pnpm-store/` — and add them to `.gitignore` before generating them. Never commit them.
- Before large installs/builds check `df -h`; afterwards remove only regenerable artifacts. Never delete source, migrations, docs, evidence, secrets/`.env` files or user data in the name of cleanup; ask first if unsure.
- Before a checkpoint/save, run `git status --ignored --short` and confirm no generated directories are staged or untracked, and no credentials were copied into temp files that the snapshot includes. Note that `.github/terminal/terminal.sh` already excludes `target build dist .visual-tools visual-artifacts .pnpm-store node_modules .venv __pycache__ .next .cache` from snapshots.
