# Mezd Panel

A bilingual (English/Persian) VLESS, VMess, Trojan and MasterDnsVPN user and operations panel built around a Rust backend, PostgreSQL, 3x-ui/Xray, Telegram and an optional read-only OpenCode administrator assistant. It also provides native Dune Bearer login.

## Components

- **Rust API and workers:** users, opaque browser/native sessions, quotas, expiry, independent per-protocol traffic deltas, stable subscriptions and Telegram linking.
- **Web panel:** responsive Dune-design English/RTL Persian administration and user dashboards in `web/`.
- **Native client contract:** [Dune integration guide](docs/DUNE_CLIENT_INTEGRATION.md), including Bearer login, sessions, protocols and usage.
- **MasterDnsVPN:** [Per-user direct-resolver architecture](docs/MASTERDNSVPN.md); feature-flagged off until the host agent and real resolver tests are deployed. Psiphon and multi-location are not included.
- **Configuration paths:** stable Direct configs through `go.mezd.ir`; Quick Tunnel configs through the current `trycloudflare.com` hostname connected to `t.go.mezd.ir`.
- **Existing development terminal:** preserved under `.github/terminal/`.

Read [AGENTS.md](AGENTS.md) for the engineering and safety contract and [deploy/README.md](deploy/README.md) for deployment and recovery.

## Local checks

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
bash tests/checkpoint_scripts_test.sh
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest tests/masterdnsvpn_agent_test.py -v
bash scripts/test-config-tunnel.sh
cd web && npm ci && npm run build
```

## Configuration

Copy `.env.example` to a protected environment outside version control and replace every placeholder. The first boot creates an administrator only when `BOOTSTRAP_ADMIN_USERNAME` and `BOOTSTRAP_ADMIN_PASSWORD` are supplied and no administrator exists.

The optional read-only administrator assistant is disabled by default. There is no self-healing or AI action executor. Do not enable it or import 9router credentials until provider and sanitized prompt tests pass. Never commit `9router-backup-*.json` or any credentials.

## Important Quick Tunnel behavior

Every Actions run may create a different `trycloudflare.com` hostname. The panel activates it only after health checks and regenerates subscription contents with that hostname. UUIDs, the Direct URI and the stable `/s/{token}` URL do not change; raw Quick `vless://` links do change, so use the stable subscription for automatic replacement rather than treating a raw Quick link as permanent.
