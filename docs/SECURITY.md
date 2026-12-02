# Security notes

- The historical 9router backup contains live-looking credentials. It is ignored by Git and was moved outside the repository without being imported. Rotate exposed credentials before operational use.
- No default administrator password exists. First boot requires explicit bootstrap credentials only when no admin exists.
- Passwords use Argon2id; sessions are random opaque tokens stored as SHA-256 hashes. Login cooldown is per username/IP; multi-replica deployments should replace the in-memory limiter with shared state.
- 3x-ui and PostgreSQL administration are private. Only Caddy is public in the Compose example.
- The optional assistant receives sanitized context only and has no shell, SQL, action approval, incident executor or self-healing capability. Telegram deletion confirmations are separate, expire and are single-use.
- Domain logging is optional and limited to connection events for the seeded top-1000 list. Do not enable full URL/content logging.
- Quick hostnames are validated as a single label under `trycloudflare.com`, independently probed over verified HTTPS, and activated transactionally.
- File-based secret environment variants (`NAME_FILE`) are supported. Secret files should be mounted read-only with minimum necessary UID/GID access.

Run dependency and secret scanning in CI and review `docs/TESTING.md` before any production claim.
