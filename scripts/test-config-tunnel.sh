#!/usr/bin/env bash
# Isolated operational tests for config-tunnel.sh; no real tunnel is created.
set -Eeuo pipefail

ROOT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
TEST_TMP=$(mktemp -d "${TMPDIR:-/tmp}/mezd-config-tunnel-tests.XXXXXXXX")
SUPERVISOR_PID=
cleanup() {
    if [ -n "$SUPERVISOR_PID" ]; then
        kill -TERM "$SUPERVISOR_PID" 2>/dev/null || true
        wait "$SUPERVISOR_PID" 2>/dev/null || true
    fi
    rm -rf -- "$TEST_TMP"
}
trap cleanup EXIT
fail() {
    printf 'config-tunnel test failed: %s\n' "$*" >&2
    [ ! -f "$TEST_TMP/output.log" ] || cat "$TEST_TMP/output.log" >&2
    exit 1
}
assert_absent() {
    local file=$1 value=$2
    if grep -Fq -- "$value" "$file"; then
        fail "$file unexpectedly contains $value"
    fi
}

MOCK_BIN=$TEST_TMP/bin
STATE_DIR=$TEST_TMP/state
mkdir -p "$MOCK_BIN"
cat > "$MOCK_BIN/cloudflared" <<EOF
#!/usr/bin/env bash
set -Eeuo pipefail
if [ "\${1:-}" = --version ]; then
    printf '%s\n' 'cloudflared version 2025.1.0 (built 2025-01-01)'
    exit 0
fi
env > '$TEST_TMP/cloudflared.env'
printf '%s\n' 'https://fresh-test-host.trycloudflare.com' >&2
trap 'exit 0' TERM INT
while true; do sleep 1; done
EOF
cat > "$MOCK_BIN/curl" <<EOF
#!/usr/bin/env bash
set -Eeuo pipefail
env >> '$TEST_TMP/curl.env'
joined="\$*"
case "\$joined" in
  *"Upgrade: websocket"*) printf '101' ;;
  *"mezd-tunnel-health"*) printf 'mezd-tunnel-upstream-ok\n__MEZD_HTTP_CODE__200' ;;
  *) printf '200' ;;
esac
EOF
cat > "$MOCK_BIN/python3" <<EOF
#!/usr/bin/env bash
set -Eeuo pipefail
env >> '$TEST_TMP/python.env'
exec /usr/bin/python3 "\$@"
EOF
chmod 0755 "$MOCK_BIN/cloudflared" "$MOCK_BIN/curl" "$MOCK_BIN/python3"

export PATH="$MOCK_BIN:$PATH"
export CLOUDFLARED_BIN=$MOCK_BIN/cloudflared
export CONFIG_TUNNEL_STATE_DIR=$STATE_DIR
export CONFIG_TUNNEL_RESTART_TRIGGER_PATH=$TEST_TMP/restart.trigger
export PANEL_TUNNEL_INGEST_URL=https://panel.mezd.ir/api/v1/internal/tunnel
export TUNNEL_INGEST_SECRET=test-only-tunnel-secret-that-must-not-propagate
export GH_TOKEN=test-only-github-token
export STATE_PASSPHRASE=test-only-state-passphrase
export MASTERDNSVPN_AGENT_SECRET=test-only-agent-secret
export GITHUB_RUN_ID=123456789
export HTTPS_PROXY=http://proxy.example.invalid:8080
export TUNNEL_POLL_SECONDS=1
export TUNNEL_START_TIMEOUT_SECONDS=10

"$ROOT_DIR/scripts/config-tunnel.sh" validate > "$TEST_TMP/output.log" 2>&1 \
    || fail "validate rejected a supported cloudflared version"
actual_digest=$(sha256sum "$MOCK_BIN/cloudflared")
actual_digest=${actual_digest%% *}
CLOUDFLARED_BINARY_SHA256=$actual_digest "$ROOT_DIR/scripts/config-tunnel.sh" validate \
    >> "$TEST_TMP/output.log" 2>&1 || fail "validate rejected the correct binary digest"
if CLOUDFLARED_BINARY_SHA256=0000000000000000000000000000000000000000000000000000000000000000 \
    "$ROOT_DIR/scripts/config-tunnel.sh" validate >> "$TEST_TMP/output.log" 2>&1; then
    fail "validate accepted the wrong binary digest"
fi
if CLOUDFLARED_MIN_VERSION=2099.1.0 "$ROOT_DIR/scripts/config-tunnel.sh" validate \
    >> "$TEST_TMP/output.log" 2>&1; then
    fail "validate accepted an obsolete cloudflared version"
fi

"$ROOT_DIR/scripts/config-tunnel.sh" run >> "$TEST_TMP/output.log" 2>&1 &
SUPERVISOR_PID=$!
for _ in $(seq 1 100); do
    [ -s "$STATE_DIR/current.json" ] && [ -s "$TEST_TMP/curl.env" ] && break
    kill -0 "$SUPERVISOR_PID" 2>/dev/null || fail "supervisor exited before health/publication"
    sleep 0.1
done
[ -s "$STATE_DIR/current.json" ] || fail "healthy hostname status was not written"
grep -Fq 'fresh-test-host.trycloudflare.com' "$STATE_DIR/current.json" \
    || fail "status file has the wrong quick hostname"
kill -TERM "$SUPERVISOR_PID"
wait "$SUPERVISOR_PID" || fail "supervisor did not terminate cleanly"
SUPERVISOR_PID=

if grep -Fq 'fresh-test-host.trycloudflare.com' "$STATE_DIR/current.json" 2>/dev/null; then
    fail "status file must be removed on supervisor shutdown"
fi
grep -Fq 'Healthy quick tunnel: https://fresh-test-host.trycloudflare.com' "$TEST_TMP/output.log" \
    || fail "expected quick hostname was not activated"
for environment_log in "$TEST_TMP/cloudflared.env" "$TEST_TMP/curl.env" "$TEST_TMP/python.env"; do
    [ -s "$environment_log" ] || fail "missing child environment capture: $environment_log"
    assert_absent "$environment_log" TUNNEL_INGEST_SECRET
    assert_absent "$environment_log" GH_TOKEN
    assert_absent "$environment_log" STATE_PASSPHRASE
    assert_absent "$environment_log" MASTERDNSVPN_AGENT_SECRET
    assert_absent "$environment_log" test-only-
done
grep -Fq 'HTTPS_PROXY=http://proxy.example.invalid:8080' "$TEST_TMP/cloudflared.env" \
    || fail "required proxy configuration was not preserved"
grep -Fq 'GITHUB_RUN_ID=123456789' "$TEST_TMP/python.env" \
    || fail "non-secret Actions run ID was not preserved for publication"
[ "$(stat -c '%a' "$STATE_DIR")" = 700 ] || fail "state directory is not mode 0700"
printf 'ok - cloudflared verification, health activation and scrubbed helper environments\n'
