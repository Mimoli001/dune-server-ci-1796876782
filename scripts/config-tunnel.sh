#!/usr/bin/env bash
set -Eeuo pipefail
umask 077

usage() {
    cat <<'USAGE'
Usage: config-tunnel.sh [run|restart|status|validate]

run       Supervise quick tunnels (the default). Extract each new random
          *.trycloudflare.com hostname, require an HTTP health response, and
          optionally publish it to the panel. Restarts on cloudflared exit,
          repeated health failures, SIGHUP, or CONFIG_TUNNEL_RESTART_TRIGGER_PATH.
restart   Create/touch the trigger file for a running supervisor.
status    Print the non-secret current-hostname JSON status file.
validate  Check dependencies and configuration without starting a tunnel.

Required for run: cloudflared, curl, python3, flock. The quick tunnel always
uses --url "$TUNNEL_UPSTREAM_URL" and --http-host-header "$TUNNEL_ORIGIN_HOST".
Defaults are https://t.go.mezd.ir and t.go.mezd.ir respectively.

Optional panel publication requires both PANEL_TUNNEL_INGEST_URL (HTTPS) and
TUNNEL_INGEST_SECRET. The bearer secret is sent to curl over stdin, never put in
logs or curl arguments. Unset both to disable publication.
USAGE
}

COMMAND=${1:-run}
case "$COMMAND" in
    run|restart|status|validate) ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; exit 2 ;;
esac
[ "$#" -le 1 ] || { usage >&2; exit 2; }

CLOUDFLARED_BIN=${CLOUDFLARED_BIN:-cloudflared}
TUNNEL_UPSTREAM_URL=${TUNNEL_UPSTREAM_URL:-https://t.go.mezd.ir}
TUNNEL_ORIGIN_HOST=${TUNNEL_ORIGIN_HOST:-t.go.mezd.ir}
TUNNEL_HEALTH_PATH=${TUNNEL_HEALTH_PATH:-/.well-known/mezd-tunnel-health}
DEFAULT_WS_PATH=${DEFAULT_WS_PATH:-/ws}
PANEL_TUNNEL_INGEST_URL=${PANEL_TUNNEL_INGEST_URL:-}
TUNNEL_INGEST_SECRET=${TUNNEL_INGEST_SECRET:-}
CONFIG_TUNNEL_RESTART_TRIGGER_PATH=${CONFIG_TUNNEL_RESTART_TRIGGER_PATH:-$PWD/.config-tunnel-restart}
CONFIG_TUNNEL_STATE_DIR=${CONFIG_TUNNEL_STATE_DIR:-${RUNNER_TEMP:-/tmp}/mezd-config-tunnel}
CONFIG_TUNNEL_STATUS_FILE=${CONFIG_TUNNEL_STATUS_FILE:-$CONFIG_TUNNEL_STATE_DIR/current.json}
TUNNEL_POLL_SECONDS=${TUNNEL_POLL_SECONDS:-2}
TUNNEL_START_TIMEOUT_SECONDS=${TUNNEL_START_TIMEOUT_SECONDS:-90}
TUNNEL_HEALTH_INTERVAL_SECONDS=${TUNNEL_HEALTH_INTERVAL_SECONDS:-30}
TUNNEL_HEALTH_FAILURE_LIMIT=${TUNNEL_HEALTH_FAILURE_LIMIT:-3}
TUNNEL_HTTP_TIMEOUT_SECONDS=${TUNNEL_HTTP_TIMEOUT_SECONDS:-12}
TUNNEL_PANEL_TIMEOUT_SECONDS=${TUNNEL_PANEL_TIMEOUT_SECONDS:-15}
LOG_FILE=$CONFIG_TUNNEL_STATE_DIR/cloudflared.log

log() {
    printf '[%s] %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$*" >&2
}

fail() {
    log "ERROR: $*"
    exit 1
}

if [ "$COMMAND" = restart ]; then
    install -d -m 0700 -- "$(dirname -- "$CONFIG_TUNNEL_RESTART_TRIGGER_PATH")"
    touch -- "$CONFIG_TUNNEL_RESTART_TRIGGER_PATH"
    log "Restart requested: $CONFIG_TUNNEL_RESTART_TRIGGER_PATH"
    exit 0
fi
if [ "$COMMAND" = status ]; then
    [ -r "$CONFIG_TUNNEL_STATUS_FILE" ] || fail "No readable status file: $CONFIG_TUNNEL_STATUS_FILE"
    cat -- "$CONFIG_TUNNEL_STATUS_FILE"
    exit 0
fi

for command_name in curl python3 flock grep sed tail date; do
    command -v "$command_name" >/dev/null 2>&1 || fail "Required command not found: $command_name"
done
command -v "$CLOUDFLARED_BIN" >/dev/null 2>&1 || fail "cloudflared not found: $CLOUDFLARED_BIN"

is_positive_integer() {
    case "$1" in
        ''|*[!0-9]*) return 1 ;;
        *) [ "$1" -gt 0 ] ;;
    esac
}
for value in "$TUNNEL_POLL_SECONDS" "$TUNNEL_START_TIMEOUT_SECONDS" \
    "$TUNNEL_HEALTH_INTERVAL_SECONDS" "$TUNNEL_HEALTH_FAILURE_LIMIT" \
    "$TUNNEL_HTTP_TIMEOUT_SECONDS" "$TUNNEL_PANEL_TIMEOUT_SECONDS"; do
    is_positive_integer "$value" || fail "Timeout, interval, and failure-limit values must be positive integers"
done
case "$TUNNEL_UPSTREAM_URL" in
    https://*) ;;
    *) fail "TUNNEL_UPSTREAM_URL must use HTTPS" ;;
esac
UPSTREAM_HOSTNAME=$(python3 -c 'import sys,urllib.parse; print(urllib.parse.urlsplit(sys.argv[1]).hostname or "")' "$TUNNEL_UPSTREAM_URL")
[ "$UPSTREAM_HOSTNAME" = "$TUNNEL_ORIGIN_HOST" ] || fail "Upstream URL host must equal TUNNEL_ORIGIN_HOST"
[ "$TUNNEL_ORIGIN_HOST" = "t.go.mezd.ir" ] || fail "TUNNEL_ORIGIN_HOST must be t.go.mezd.ir for the required chain"
case "$TUNNEL_HEALTH_PATH" in
    /*) ;;
    *) fail "TUNNEL_HEALTH_PATH must start with /" ;;
esac
case "$DEFAULT_WS_PATH" in
    /*) ;;
    *) fail "DEFAULT_WS_PATH must start with /" ;;
esac
[[ "$TUNNEL_ORIGIN_HOST" =~ ^[a-z0-9]([a-z0-9.-]*[a-z0-9])?$ ]] \
    || fail "TUNNEL_ORIGIN_HOST is not a valid lowercase hostname"
if [ -n "$PANEL_TUNNEL_INGEST_URL" ] || [ -n "$TUNNEL_INGEST_SECRET" ]; then
    [ -n "$PANEL_TUNNEL_INGEST_URL" ] && [ -n "$TUNNEL_INGEST_SECRET" ] \
        || fail "Set both PANEL_TUNNEL_INGEST_URL and TUNNEL_INGEST_SECRET, or unset both"
    case "$PANEL_TUNNEL_INGEST_URL" in
        https://*) ;;
        *) fail "PANEL_TUNNEL_INGEST_URL must use HTTPS" ;;
    esac
    case "$TUNNEL_INGEST_SECRET" in
        *$'\n'*|*$'\r'*) fail "TUNNEL_INGEST_SECRET must not contain newlines" ;;
    esac
fi

install -d -m 0700 -- "$CONFIG_TUNNEL_STATE_DIR" "$(dirname -- "$CONFIG_TUNNEL_STATUS_FILE")"
if [ "$COMMAND" = validate ]; then
    log "Configuration and dependencies are valid; no tunnel was started"
    exit 0
fi

# Prevent two supervisors from racing to publish different random hostnames.
exec 9>"$CONFIG_TUNNEL_STATE_DIR/supervisor.lock"
flock -n 9 || fail "Another config-tunnel supervisor holds $CONFIG_TUNNEL_STATE_DIR/supervisor.lock"

CHILD_PID=
CURRENT_HOST=
CURRENT_URL=
POSTED_HOST=
RESTART_REQUESTED=0
STOPPING=0

child_is_running() {
    [ -n "$CHILD_PID" ] && kill -0 "$CHILD_PID" 2>/dev/null
}

stop_child() {
    if [ -n "$CHILD_PID" ]; then
        if child_is_running; then
            kill -TERM "$CHILD_PID" 2>/dev/null || true
            for _ in $(seq 1 20); do
                child_is_running || break
                sleep 0.5
            done
            if child_is_running; then
                kill -KILL "$CHILD_PID" 2>/dev/null || true
            fi
        fi
        wait "$CHILD_PID" 2>/dev/null || true
        CHILD_PID=
    fi
}

on_exit() {
    local rc=$?
    trap - EXIT
    stop_child
    rm -f -- "$CONFIG_TUNNEL_STATUS_FILE"
    exit "$rc"
}
on_terminate() {
    STOPPING=1
    RESTART_REQUESTED=0
    stop_child
    exit 0
}
trap on_exit EXIT
trap on_terminate TERM INT
trap 'RESTART_REQUESTED=1' HUP

check_restart_request() {
    if [ -e "$CONFIG_TUNNEL_RESTART_TRIGGER_PATH" ]; then
        rm -f -- "$CONFIG_TUNNEL_RESTART_TRIGGER_PATH" \
            || fail "Cannot remove consumed restart trigger: $CONFIG_TUNNEL_RESTART_TRIGGER_PATH"
        log "Restart trigger consumed"
        RESTART_REQUESTED=1
    fi
    [ "$RESTART_REQUESTED" -eq 1 ]
}

interruptible_sleep() {
    local duration=$1 elapsed=0
    while [ "$elapsed" -lt "$duration" ]; do
        check_restart_request && return 100
        [ "$STOPPING" -eq 0 ] || return 100
        sleep "$TUNNEL_POLL_SECONDS"
        elapsed=$((elapsed + TUNNEL_POLL_SECONDS))
    done
    return 0
}

launch_tunnel() {
    rm -f -- "$CONFIG_TUNNEL_STATUS_FILE"
    : > "$LOG_FILE"
    chmod 0600 "$LOG_FILE"
    CURRENT_HOST=
    CURRENT_URL=
    POSTED_HOST=
    log "Starting quick tunnel to $TUNNEL_UPSTREAM_URL with origin Host $TUNNEL_ORIGIN_HOST"
    # Do not leak the panel bearer into the cloudflared process environment.
    env -u TUNNEL_INGEST_SECRET "$CLOUDFLARED_BIN" tunnel \
        --no-autoupdate \
        --url "$TUNNEL_UPSTREAM_URL" \
        --http-host-header "$TUNNEL_ORIGIN_HOST" \
        >> "$LOG_FILE" 2>&1 &
    CHILD_PID=$!
}

extract_hostname() {
    local extracted
    extracted=$(grep -Eo 'https://[a-z0-9-]+\.trycloudflare\.com' "$LOG_FILE" 2>/dev/null \
        | tail -n 1 | sed -e 's#^https://##' || true)
    if [ -n "$extracted" ] && [ "$extracted" != "$CURRENT_HOST" ]; then
        CURRENT_HOST=$extracted
        CURRENT_URL="https://$CURRENT_HOST"
    fi
}

health_check() {
    [ -n "$CURRENT_HOST" ] || return 1
    local status
    status=$(env -u TUNNEL_INGEST_SECRET curl \
        --proto '=https' --tlsv1.2 --silent --output /dev/null \
        --connect-timeout 5 --max-time "$TUNNEL_HTTP_TIMEOUT_SECONDS" \
        --write-out '%{http_code}' "$CURRENT_URL$TUNNEL_HEALTH_PATH" 2>/dev/null || true)
    [ "$status" = 200 ]
}

write_status() {
    local temporary=$CONFIG_TUNNEL_STATUS_FILE.tmp
    env -u TUNNEL_INGEST_SECRET python3 - \
        "$CURRENT_HOST" "$CURRENT_URL" "$TUNNEL_UPSTREAM_URL" "$DEFAULT_WS_PATH" > "$temporary" <<'PYTHON'
import datetime
import json
import sys
hostname, url, upstream, websocket_path = sys.argv[1:]
print(json.dumps({
    "hostname": hostname,
    "url": url,
    "upstream_url": upstream,
    "websocket_path": websocket_path,
    "healthy_at": datetime.datetime.now(datetime.timezone.utc).isoformat(),
}, indent=2, sort_keys=True))
PYTHON
    chmod 0600 "$temporary"
    mv -f -- "$temporary" "$CONFIG_TUNNEL_STATUS_FILE"
}

publish_hostname() {
    [ -n "$PANEL_TUNNEL_INGEST_URL" ] || return 0
    [ "$POSTED_HOST" != "$CURRENT_HOST" ] || return 0
    local payload=$CONFIG_TUNNEL_STATE_DIR/panel-payload.json
    local status
    env -u TUNNEL_INGEST_SECRET python3 - \
        "$CURRENT_HOST" "$CURRENT_URL" "$TUNNEL_UPSTREAM_URL" "$DEFAULT_WS_PATH" > "$payload" <<'PYTHON'
import datetime
import json
import os
import sys
hostname, url, upstream, websocket_path = sys.argv[1:]
print(json.dumps({
    "quick_hostname": hostname,
    "action_run_id": os.environ.get("GITHUB_RUN_ID"),
}, sort_keys=True))
PYTHON
    chmod 0600 "$payload"
    # curl reads the Authorization header from stdin. Neither the secret nor an
    # Authorization command-line argument is exposed in logs or the process list.
    status=$(printf 'Authorization: Bearer %s\r\n' "$TUNNEL_INGEST_SECRET" | \
        env -u TUNNEL_INGEST_SECRET curl --proto '=https' --tlsv1.2 \
            --silent --show-error --output /dev/null \
            --connect-timeout 5 --max-time "$TUNNEL_PANEL_TIMEOUT_SECONDS" \
            --request POST --header @- --header 'Content-Type: application/json' \
            --data-binary "@$payload" --write-out '%{http_code}' \
            "$PANEL_TUNNEL_INGEST_URL" 2>/dev/null || true)
    rm -f -- "$payload"
    case "$status" in
        2??)
            POSTED_HOST=$CURRENT_HOST
            log "Published healthy tunnel hostname $CURRENT_HOST to the panel"
            return 0
            ;;
        *)
            log "Panel publication for $CURRENT_HOST was not accepted (HTTP ${status:-000}); will retry"
            return 1
            ;;
    esac
}

wait_until_healthy() {
    local deadline=$((SECONDS + TUNNEL_START_TIMEOUT_SECONDS))
    while [ "$SECONDS" -lt "$deadline" ]; do
        check_restart_request && return 100
        if ! child_is_running; then
            log "cloudflared exited before becoming healthy; protected log: $LOG_FILE"
            return 1
        fi
        extract_hostname
        if health_check; then
            return 0
        fi
        sleep "$TUNNEL_POLL_SECONDS"
    done
    log "Tunnel did not become healthy within ${TUNNEL_START_TIMEOUT_SECONDS}s"
    return 1
}

BACKOFF_SECONDS=5
while [ "$STOPPING" -eq 0 ]; do
    launch_tunnel
    if wait_until_healthy; then
        log "Healthy quick tunnel: $CURRENT_URL (WebSocket path $DEFAULT_WS_PATH)"
        write_status
        publish_hostname || true
        BACKOFF_SECONDS=5
        HEALTH_FAILURES=0
        MONITOR_RESULT=0
        while child_is_running; do
            if interruptible_sleep "$TUNNEL_HEALTH_INTERVAL_SECONDS"; then
                :
            else
                MONITOR_RESULT=100
                break
            fi
            child_is_running || break
            if health_check; then
                HEALTH_FAILURES=0
                publish_hostname || true
            else
                HEALTH_FAILURES=$((HEALTH_FAILURES + 1))
                log "Tunnel health check failed ($HEALTH_FAILURES/$TUNNEL_HEALTH_FAILURE_LIMIT)"
                if [ "$HEALTH_FAILURES" -ge "$TUNNEL_HEALTH_FAILURE_LIMIT" ]; then
                    log "Restarting tunnel after repeated health failures"
                    MONITOR_RESULT=1
                    break
                fi
            fi
        done
        if [ "$MONITOR_RESULT" -eq 0 ] && ! child_is_running; then
            log "cloudflared exited; reconciling a new quick tunnel"
        fi
    else
        MONITOR_RESULT=$?
    fi

    stop_child
    [ "$STOPPING" -eq 0 ] || break
    if [ "$RESTART_REQUESTED" -eq 1 ]; then
        RESTART_REQUESTED=0
        BACKOFF_SECONDS=5
        continue
    fi
    log "Restarting cloudflared after ${BACKOFF_SECONDS}s"
    if interruptible_sleep "$BACKOFF_SECONDS"; then
        BACKOFF_SECONDS=$((BACKOFF_SECONDS * 2))
        [ "$BACKOFF_SECONDS" -le 60 ] || BACKOFF_SECONDS=60
    else
        RESTART_REQUESTED=0
        BACKOFF_SECONDS=5
    fi
done
