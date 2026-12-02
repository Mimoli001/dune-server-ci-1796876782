#!/usr/bin/env bash
# Shared functions for checkpoint-create.sh and checkpoint-restore.sh.
set -Eeuo pipefail

ROOT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
COMPOSE_FILE=${COMPOSE_FILE:-$ROOT_DIR/deploy/compose.production.yml}
COMPOSE_ENV_FILE=${COMPOSE_ENV_FILE:-$ROOT_DIR/deploy/.env.production}
COMPOSE=(docker compose -f "$COMPOSE_FILE")
if [ -n "$COMPOSE_ENV_FILE" ]; then
    if [ ! -r "$COMPOSE_ENV_FILE" ]; then
        printf 'Compose environment file is not readable: %s\n' "$COMPOSE_ENV_FILE" >&2
        exit 1
    fi
    COMPOSE+=(--env-file "$COMPOSE_ENV_FILE")
fi

log() {
    printf '[%s] %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$*" >&2
}

die() {
    log "ERROR: $*"
    exit 1
}

require_commands() {
    local command_name
    for command_name in "$@"; do
        command -v "$command_name" >/dev/null 2>&1 || die "Required command not found: $command_name"
    done
}

require_passphrase_file() {
    : "${BACKUP_PASSPHRASE_FILE:?Set BACKUP_PASSPHRASE_FILE to a protected passphrase file}"
    [ -f "$BACKUP_PASSPHRASE_FILE" ] && [ -r "$BACKUP_PASSPHRASE_FILE" ] \
        || die "Passphrase file is not a readable regular file"
    [ -s "$BACKUP_PASSPHRASE_FILE" ] || die "Passphrase file is empty"
    local mode
    mode=$(stat -c '%a' -- "$BACKUP_PASSPHRASE_FILE")
    (( (8#$mode & 8#077) == 0 )) \
        || die "Passphrase file must not be accessible by group or other users (use mode 0400 or 0600)"
}

service_is_running() {
    local service=$1 container_id
    container_id=$("${COMPOSE[@]}" ps -q "$service" 2>/dev/null || true)
    [ -n "$container_id" ] \
        && [ "$(docker inspect --format '{{.State.Running}}' "$container_id" 2>/dev/null || true)" = "true" ]
}

STOPPED_SERVICES=()
WRITERS_STOPPED=0

stop_writers() {
    local service
    STOPPED_SERVICES=()
    for service in backend 3x-ui; do
        if service_is_running "$service"; then
            STOPPED_SERVICES+=("$service")
        fi
    done
    WRITERS_STOPPED=1
    log "Stopping backend and 3x-ui to quiesce database writes"
    "${COMPOSE[@]}" stop --timeout 30 backend 3x-ui
}

service_was_stopped() {
    local wanted=$1 service
    for service in "${STOPPED_SERVICES[@]}"; do
        [ "$service" = "$wanted" ] && return 0
    done
    return 1
}

restart_writers() {
    [ "$WRITERS_STOPPED" -eq 1 ] || return 0
    local service rc=0
    for service in 3x-ui backend; do
        if service_was_stopped "$service"; then
            log "Starting $service"
            "${COMPOSE[@]}" start "$service" || rc=1
        fi
    done
    WRITERS_STOPPED=0
    return "$rc"
}

record_checkpoint() {
    local status=$1 snapshot=$2 kind=${3:-production} id detail
    case "$status" in
        success|failed) ;;
        *) log "WARNING: refusing to record an invalid checkpoint status"; return 0 ;;
    esac
    case "$kind" in
        production|production-restore) ;;
        *) log "WARNING: refusing to record an invalid checkpoint kind"; return 0 ;;
    esac
    id=$(python3 -c 'import uuid; print(uuid.uuid4())')
    snapshot=$(printf '%s' "$snapshot" | sed 's/[^A-Za-z0-9_.-]/_/g')
    snapshot=${snapshot:0:255}
    # Details are operator-controlled stage identifiers, never raw errors. Keep
    # the SQL-interpolated value on a strict allowlist even if callers change.
    detail=$(printf '%s' "${4:-}" | sed 's/[^A-Za-z0-9_.=:+, -]/_/g')
    detail=${detail:0:512}
    "${COMPOSE[@]}" exec -T postgres sh -c \
        "psql --username=\"\$POSTGRES_USER\" --dbname=\"\$POSTGRES_DB\" --no-psqlrc --tuples-only --no-align --command=\"INSERT INTO checkpoints(id,kind,status,snapshot_id,detail,completed_at) VALUES('$id','$kind','$status','$snapshot','$detail',now())\"" \
        || log "WARNING: could not record checkpoint status in the panel"
}

make_work_dir() {
    WORK_DIR=$(mktemp -d "${TMPDIR:-/tmp}/mezd-checkpoint.XXXXXXXX")
    chmod 0700 "$WORK_DIR"
}
