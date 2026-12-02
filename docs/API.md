# API overview

Base path: `/api/v1`. Cookie-authenticated mutations require `X-CSRF-Token` from login or `GET /auth/me`. Telegram and tunnel webhooks use their independent secrets.

## Public/session

- `POST /auth/login` — `{username,password}`; sets an opaque HttpOnly session cookie.
- `GET /auth/me` — current public user and CSRF token.
- `POST /auth/logout`
- `POST /auth/password` — `{current_password,new_password}`; revokes existing sessions.
- `GET /me/usage`, `GET /me/configs`, `GET /me/domains`, `POST /me/language`
- `POST /me/telegram/link` — `{telegram_id}`; requires in-bot confirmation.
- `POST /me/telegram/unlink`
- `GET /s/{subscription_token}` — Base64 VLESS subscription, no-store cache and current Quick hostname. `profile-update-interval` is expressed in whole hours (one hour by default); `subscription-ttl-seconds` preserves the configured exact value. Client refresh behavior still requires the listed real-client acceptance tests.

## Administration

- `GET /admin/overview`, `GET/POST /admin/users`
- `PATCH/DELETE /admin/users/{id}`
- `POST /admin/users/{id}/password` — `{new_password}`
- `POST /admin/users/{id}/enable`, `/disable`, `/reset-traffic`
- `GET /admin/tunnels`, `/admin/incidents`, `/admin/audit`
- `POST /admin/ai/chat` — `{message,language,conversation_id?}`; read-only answer only, with no action endpoints.

## Independently authenticated integrations

- `POST /telegram/webhook` — `X-Telegram-Bot-Api-Secret-Token` header.
- `POST /internal/tunnel` — `Authorization: Bearer …`; body `{quick_hostname,action_run_id?}`. The panel independently validates the hostname and probes `/.well-known/mezd-tunnel-health` before activation.

Errors use `{error:{code,message}}`; infrastructure details are not returned to regular users.
