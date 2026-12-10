# API overview

Base path: `/api/v1`. Cookie-authenticated mutations require `X-CSRF-Token` from login or `GET /auth/me`. Native Bearer mutations do not use CSRF. Telegram, tunnel and MasterDnsVPN agent integrations use their independent secrets.

See [Dune native client integration](DUNE_CLIENT_INTEGRATION.md) for complete JSON mapping and [MasterDnsVPN architecture](MASTERDNSVPN.md) for per-user direct-resolver profiles.

## Browser and native sessions

- `POST /auth/login` — `{username,password}`; sets an opaque HttpOnly browser session cookie.
- `POST /app/auth/login` — `{username,password,device_name?}`; regular users only. Returns `{access_token,token_type:"Bearer",expires_at,session_id,user}`. Native sessions last 30 days and are hashed in PostgreSQL.
- `GET /auth/me` — current public user and browser CSRF token. Also accepts `Authorization: Bearer …` for native account restoration.
- `POST /auth/logout` — revokes the current cookie or Bearer session.
- `POST /auth/password` — `{current_password,new_password}`; revokes every existing browser/native session.
- `GET /me/sessions` — current user's active sessions.
- `DELETE /me/sessions/{id}` — revoke one owned session.
- `POST /me/sessions/revoke-others` — preserve current session and revoke the others.

## User service

- `GET /me/usage`, `GET /me/configs`, `GET /me/domains`, `POST /me/language`.
- `GET /me/configs` includes legacy VLESS `direct`/`tunnel` cards and the complete `servers` list. Each server has `protocol` (`vless`, `vmess`, `trojan`, or `masterdnsvpn`), `route` (`direct`, `quick`, `dns`), URI, country and bilingual city metadata. VMess/Trojan entries require their configured distinct inbounds. MasterDnsVPN uses a versioned Base64URL JSON profile with a stable per-user port/key and appears only when its host agent is enabled.
- `POST /me/telegram/link` — `{telegram_id}`; requires in-bot confirmation.
- `POST /me/telegram/unlink`.
- `GET /s/{subscription_token}` — Base64 newline-separated VLESS/VMess/Trojan subscription, no-store cache and current Quick hostname. The URL/token and Direct URI are stable; regenerated Quick contents and raw Quick links change with the random hostname, so clients refresh and replace that entry. Custom MasterDnsVPN profiles are intentionally excluded and are available through authenticated `/me/configs`. `profile-update-interval` is expressed in whole hours (one hour by default); `subscription-ttl-seconds` preserves the configured exact value. Client refresh behavior still requires real-client acceptance tests.

The VLESS UUID, MasterDnsVPN key/port and subscription token are generated once. Password, quota, expiry, enablement and Quick Tunnel changes do not rotate them. There is intentionally no subscription-reset endpoint.

## Administration

- `GET /admin/overview`, `GET/POST /admin/users`.
- `PATCH/DELETE /admin/users/{id}`.
- `POST /admin/users/{id}/password` — `{new_password}`.
- `POST /admin/users/{id}/enable`, `/disable`, `/reset-traffic`.
- `GET /admin/tunnels`, `/admin/incidents`, `/admin/audit`.
- `POST /admin/ai/chat` — `{message,language,conversation_id?}`; read-only answer only, with no action endpoints.

## Independently authenticated integrations

- `POST /telegram/webhook` — `X-Telegram-Bot-Api-Secret-Token` header.
- `POST /internal/tunnel` — `Authorization: Bearer …`; body `{quick_hostname,action_run_id?}`. The panel independently validates the hostname and probes `/.well-known/mezd-tunnel-health` plus a WebSocket upgrade on the VLESS path before activation. A never-activated candidate whose probe failed may be re-probed on retry; retired hostnames are terminal and generation fencing rejects superseded candidates.

Errors use `{error:{code,message}}`; infrastructure details are not returned to regular users.
