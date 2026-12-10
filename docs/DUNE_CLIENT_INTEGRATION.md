# Dune native client integration contract

This document is the server-side contract for the `AccountBackend` implementation in the separate Dune client repository. It does not modify that repository.

## 1. Base URL and transport

Use the panel HTTPS origin, for example `https://panel.mezd.ir`, and append the exact paths below. The API prefix is `/api/v1`; the stable subscription itself is `/s/{token}`.

- Reject non-HTTPS production base URLs, URL userinfo, query strings and fragments.
- Use normal platform certificate validation. Do not add an `allowInsecure` option.
- Send `Accept: application/json` and, for JSON mutations, `Content-Type: application/json`.
- Never log passwords, Bearer tokens, subscription URLs, complete share URIs, cookies or CSRF tokens. Redact them from errors and crash reports.
- Errors are `{ "error": { "code": "…", "message": "…" } }`. Respect `Retry-After` on HTTP 429.
- HTTP 401 means the saved session is no longer usable: disconnect private routing, delete the saved token, and show login. Do not silently retry a password.

## 2. Native login

`POST /api/v1/app/auth/login`

```json
{
  "username": "alice",
  "password": "the-user-password",
  "device_name": "Alice Linux"
}
```

`device_name` is optional, printable and at most 80 characters. Native login is deliberately limited to regular users, not panel administrators.

Successful response:

```json
{
  "access_token": "opaque-random-token",
  "token_type": "Bearer",
  "expires_at": "2027-01-02T12:00:00Z",
  "session_id": "4d1af0b2-e7d1-4e6b-b14e-0ca18fd70674",
  "user": {
    "id": "5e5a54b3-77d8-4f39-a9fe-e59851f50333",
    "username": "alice",
    "role": "user",
    "quota_bytes": 107374182400,
    "used_bytes": 123456789,
    "remaining_bytes": 107250725611,
    "expires_at": "2027-01-01T00:00:00Z",
    "enabled": true,
    "language": "en",
    "telegram_id": null,
    "created_at": "2026-12-01T10:00:00Z"
  }
}
```

The Bearer session lasts 30 days and only its SHA-256 hash is stored by the server. Save the opaque token in the OS secure store (Keychain, DPAPI, libsecret or Android Keystore-backed storage), never in the ordinary settings SQLite database or logs.

For every native API request except login, send:

```http
Authorization: Bearer <access_token>
```

Bearer requests do **not** need `X-CSRF-Token`. Browser cookie mutations still require CSRF. Do not put the Bearer token in a cookie, URL or subscription.

### AccountBackend mapping

| Dune method | Server behavior |
|---|---|
| `sign_in` | POST `/app/auth/login`; save token securely; map `user` to `Account`. |
| `account` | GET `/auth/me`; use its `user` field. Ignore `csrf_token` in the native client. |
| `sign_out` | POST `/auth/logout` with Bearer; always erase the local token after the attempt. |
| `change_password` | POST `/auth/password` with `{current_password,new_password}`. Passwords are 12–128 characters. Success revokes **all** browser and native sessions, including the current one; return to login. |
| `subscription_url` | GET `/me/configs` and return `subscription_url`. |
| `private_configs` / `sync_subscription` | GET `/me/configs`; map `servers`, not just the legacy `direct` and `tunnel` fields. |

Suggested account mapping:

- `id = user.id`, `display_name = user.username`, `member_since = user.created_at`.
- `expires_at = user.expires_at`; `quota_bytes = null` when `quota_bytes == 0`.
- Do not display an invented “Pro” plan or renewal capability. Use a neutral account label until plan data exists.
- `/me/usage` returns 30 daily samples. If displaying 30-day upload/download, sum those samples and label it “last 30 days”; it is not a billing-cycle counter.

There is no native refresh-token grant. At expiry or HTTP 401, ask the user to sign in again.

## 3. Private configurations and protocols

`GET /api/v1/me/configs` returns:

```json
{
  "subscription_url": "https://panel.mezd.ir/s/redacted",
  "direct": { "…": "legacy VLESS card" },
  "tunnel": null,
  "servers": [
    {
      "name": "alice New York VLESS Direct",
      "uri": "vless://…",
      "protocol": "vless",
      "route": "direct",
      "country_code": "US",
      "city_en": "New York",
      "city_fa": "نیویورک"
    },
    {
      "name": "alice New York VMess Direct",
      "uri": "vmess://…",
      "protocol": "vmess",
      "route": "direct",
      "country_code": "US",
      "city_en": "New York",
      "city_fa": "نیویورک"
    },
    {
      "name": "alice New York Trojan Direct",
      "uri": "trojan://…",
      "protocol": "trojan",
      "route": "direct",
      "country_code": "US",
      "city_en": "New York",
      "city_fa": "نیویورک"
    }
  ],
  "generated_at": "2026-12-03T12:00:00Z"
}
```

VMess and Trojan entries appear only when their distinct 3x-ui inbound IDs are configured. Quick entries appear only when a healthy Quick Tunnel is active. VLESS, VMess and Trojan use distinct WebSocket paths (`/ws`, `/vmess`, `/trojan` by default), but the same stable per-user UUID is used as the VLESS/VMess ID and Trojan inbound password.

Map each item to `ServerConfig` as follows:

- `name`: server-provided display name.
- `country_code`, `city_en`, `city_fa`: server values.
- `protocol`: `vless`, `vmess`, or `trojan` to the corresponding Dune enum.
- `engine = EngineKind::Xray`, `visibility = Private`, `source = PrivateBackend`.
- `payload = uri`; use the existing strict Dune share-link parser rather than constructing a second parser.
- Suggested metadata keys: `mezd_route`, `mezd_protocol`, `mezd_user_id`.

Generate a deterministic local `ServerConfig.id` from `mezd:user-id:protocol:route` (UUIDv5 is suitable). Do **not** use the URI hash: the Quick hostname changes, but this should update the same logical entry rather than duplicate it. Preserve the actual URI payload as secret data.

The existing client restriction that rejects private manual selection must be removed by the client agent after authenticated private entries are loaded. Automatic selection may consider healthy private entries; guest/public entries remain isolated.

### Stable subscription

GET `/s/{subscription_token}` returns a Base64-encoded newline list of the same enabled protocol/route share URIs. It includes `subscription-userinfo`, `profile-update-interval`, `subscription-ttl-seconds`, and `Cache-Control: private, no-store`.

Use `/me/configs` for the native typed catalog. Use the stable `/s/` URL for external subscription-compatible clients. A raw Quick link and the subscription's regenerated Quick contents change when the random hostname changes; the stable subscription URL/token, Direct URI and all user UUIDs do not. Refresh on the advertised interval, replace the prior Quick entry and never cache a raw Quick link as a permanent fallback.

**Do not call or invent `reset_subscription_url`.** The product invariant requires a subscription token to be generated exactly once. The existing Dune UI reset-link button must be hidden or reported as unsupported for Mezd accounts, not wired to a token-rotation endpoint. Likewise, two-step sign-in must remain unavailable until a real server implementation exists.

## 4. Usage

`GET /api/v1/me/usage` returns `{summary,samples}`. Each sample is a UTC daily aggregate with `bucket`, `upload_bytes`, and `download_bytes`. `summary.used_bytes` is the enforced total; `remaining_bytes` and `expires_at` drive plan display. Quota zero means unlimited.

Do not represent connection counts from `/me/domains` as per-domain bytes.

## 5. Sessions

- `GET /api/v1/me/sessions` → `{sessions:[…]}`.
- `DELETE /api/v1/me/sessions/{id}` revokes one session owned by the current user.
- `POST /api/v1/me/sessions/revoke-others` preserves the current session and revokes every other browser/native session.

Map `device_name`, `current`, `last_active`, `created_at`, and `expires_at` directly. Cookie sessions may have a null device name; display “Web panel”, not a fabricated device. After revoking the current session, erase the local token and return to login.

## 6. Connection behavior

The server API never proves that the device VPN is connected. Dune Core must continue to report Connected only after its real proxy probe and network attachment succeed.

## 7. MasterDnsVPN profiles

When `MASTERDNSVPN_ENABLED=true`, `/me/configs` also includes a `masterdnsvpn` entry with `route = "dns"`. Decode its `masterdnsvpn://` Base64URL JSON using the versioned `dune.masterdnsvpn.v1` schema documented in [MasterDnsVPN integration](MASTERDNSVPN.md).

This is not an Xray URI. Build the upstream client configuration or a supported MasterDnsVPN core outbound with the supplied domain, unique `IP:port` resolver, AES-256-GCM key and loopback SOCKS listener. Keep the key in secret storage and do not log it. Generic `/s/{token}` subscriptions intentionally exclude these custom profiles, so native clients must refresh `/me/configs` after authentication.

Per-user keys and ports are stable. Disable/quota/expiry is enforced by stopping that user's isolated resolver. DNS transport counters include encapsulation overhead and unauthenticated packets to the allocated port; they count toward the same quota but are not exact authenticated application bytes. Production enablement requires anti-flood acceptance. There is no multi-location selector.
