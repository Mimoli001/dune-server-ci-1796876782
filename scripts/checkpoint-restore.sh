#!/usr/bin/env bash
set -Eeuo pipefail
umask 077

usage() {
    cat <<'USAGE'
Usage: BACKUP_PASSPHRASE_FILE=/path/to/passphrase checkpoint-restore.sh [--yes] ARCHIVE.tar.gz.gpg

Verifies and decrypts a checkpoint, then replaces BOTH the configured
PostgreSQL database and /etc/x-ui/x-ui.db. This is destructive. The backend and
3x-ui are stopped during the data restore. Afterward they are started for health
verification; a data-restore failure leaves them stopped, while a health failure
is recorded and requires manual investigation before recovery is declared.

The archive's .sha256 sidecar is verified when present. Internal checksums are
always verified. Previously running services must become healthy before success
is reported. --yes skips the interactive RESTORE confirmation.
Environment: COMPOSE_FILE, COMPOSE_ENV_FILE, TMPDIR, BACKUP_PASSPHRASE_FILE,
RESTORE_HEALTH_TIMEOUT_SECONDS (default 180), RESTORE_HEALTH_INTERVAL_SECONDS
(default 2).
USAGE
}

ASSUME_YES=0
if [ "${1:-}" = "--yes" ]; then
    ASSUME_YES=1
    shift
fi
if [ "${1:-}" = "-h" ] || [ "${1:-}" = "--help" ]; then
    usage
    exit 0
fi
[ "$#" -eq 1 ] || { usage >&2; exit 2; }

# shellcheck source=checkpoint-common.sh
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/checkpoint-common.sh"
require_commands docker gpg tar sha256sum mktemp stat date basename grep wc python3 sed sleep
require_passphrase_file
SUPPORTED_SCHEMA_VERSION=5
RESTORE_HEALTH_TIMEOUT_SECONDS=${RESTORE_HEALTH_TIMEOUT_SECONDS:-180}
RESTORE_HEALTH_INTERVAL_SECONDS=${RESTORE_HEALTH_INTERVAL_SECONDS:-2}
[[ $RESTORE_HEALTH_TIMEOUT_SECONDS =~ ^[1-9][0-9]{0,3}$ ]] \
    || die "RESTORE_HEALTH_TIMEOUT_SECONDS must be an integer from 1 to 9999"
[[ $RESTORE_HEALTH_INTERVAL_SECONDS =~ ^[1-9][0-9]?$ ]] \
    || die "RESTORE_HEALTH_INTERVAL_SECONDS must be an integer from 1 to 99"
[ -f "$COMPOSE_FILE" ] || die "Compose file not found: $COMPOSE_FILE"
service_is_running postgres || die "The postgres service must be running"
[ -f "$1" ] && [ -r "$1" ] || die "Archive is not a readable regular file: $1"
ARCHIVE=$(cd -- "$(dirname -- "$1")" && pwd)/$(basename -- "$1")
CHECKSUM=$ARCHIVE.sha256
if [ -f "$CHECKSUM" ]; then
    log "Verifying encrypted-artifact checksum"
    (cd -- "$(dirname -- "$ARCHIVE")" && sha256sum -c "$(basename -- "$CHECKSUM")")
else
    log "WARNING: encrypted-artifact checksum sidecar is absent; internal checksums will still be checked"
fi

make_work_dir
RESTORE_STARTED=0
RESTORE_SUCCEEDED=0

wait_for_service_health() {
    local service=$1 container_id status=unknown
    local deadline=$((SECONDS + RESTORE_HEALTH_TIMEOUT_SECONDS))
    while [ "$SECONDS" -lt "$deadline" ]; do
        container_id=$("${COMPOSE[@]}" ps -q "$service" 2>/dev/null || true)
        if [ -n "$container_id" ]; then
            status=$(docker inspect --format \
                '{{if .State.Health}}{{.State.Health.Status}}{{else}}none{{end}}' \
                "$container_id" 2>/dev/null || true)
            [ -n "$status" ] || status=unknown
            if [ "$status" = healthy ]; then
                log "$service is healthy after restore"
                return 0
            fi
        fi
        sleep "$RESTORE_HEALTH_INTERVAL_SECONDS"
    done
    log "ERROR: $service did not become healthy within $RESTORE_HEALTH_TIMEOUT_SECONDS seconds (last status: $status)"
    return 1
}

wait_for_restored_services() {
    local service
    wait_for_service_health postgres || return 1
    for service in 3x-ui backend; do
        if service_was_stopped "$service"; then
            wait_for_service_health "$service" || return 1
        fi
    done
}

cleanup() {
    local rc=$?
    trap - EXIT
    if [ "$WRITERS_STOPPED" -eq 1 ]; then
        if [ "$RESTORE_SUCCEEDED" -eq 1 ]; then
            restart_writers || rc=1
        else
            log "Backend and 3x-ui remain stopped because restore did not complete"
        fi
    fi
    if [ "$RESTORE_SUCCEEDED" -eq 1 ] && [ "$rc" -eq 0 ]; then
        log "Waiting for PostgreSQL and previously running writers to become healthy"
        wait_for_restored_services || rc=1
    fi
    rm -rf -- "$WORK_DIR"
    if [ "$rc" -eq 0 ]; then
        record_checkpoint success "$(basename -- "$ARCHIVE")" production-restore "schema=$SCHEMA_VERSION"
        log "Restore completed successfully; required service health checks passed. Run application-level verification"
    elif [ "$RESTORE_STARTED" -eq 1 ]; then
        local stage=restore_data
        [ "$RESTORE_SUCCEEDED" -eq 0 ] || stage=restore_health
        record_checkpoint failed "$(basename -- "$ARCHIVE")" production-restore "stage=$stage" || true
        log "ERROR: Restore did not complete (stage=$stage); investigate before declaring recovery complete"
    fi
    exit "$rc"
}
trap cleanup EXIT

log "Decrypting checkpoint into a private temporary directory"
gpg --batch --yes --pinentry-mode loopback \
    --passphrase-file "$BACKUP_PASSPHRASE_FILE" \
    --decrypt --output "$WORK_DIR/payload.tar.gz" "$ARCHIVE"

EXPECTED_ENTRIES=(SHA256SUMS metadata.txt postgres.dump x-ui.db)
log "Validating checkpoint archive entries and uncompressed sizes"
python3 - "$WORK_DIR/payload.tar.gz" <<'PY'
import pathlib
import sys
import tarfile

archive_path = sys.argv[1]
expected = {"SHA256SUMS", "metadata.txt", "postgres.dump", "x-ui.db"}
max_entries = len(expected)
max_total_size = 16 * 1024**3
max_file_sizes = {
    "SHA256SUMS": 64 * 1024,
    "metadata.txt": 1024 * 1024,
    "postgres.dump": max_total_size,
    "x-ui.db": max_total_size,
}

def reject(message):
    raise SystemExit(f"Unsafe or invalid checkpoint archive: {message}")

try:
    with tarfile.open(archive_path, mode="r:gz") as archive:
        seen = set()
        total_size = 0
        entry_count = 0
        for member in archive:
            entry_count += 1
            if entry_count > max_entries:
                reject(f"too many entries (maximum {max_entries})")
            name = member.name
            path = pathlib.PurePosixPath(name)
            if path.is_absolute() or any(part in ("", ".", "..") for part in path.parts):
                reject(f"unsafe path: {name!r}")
            if not member.isreg() or member.issparse():
                reject(f"entry is not a regular, non-sparse file: {name!r}")
            if name not in expected:
                reject(f"unexpected entry: {name!r}")
            if name in seen:
                reject(f"duplicate entry: {name!r}")
            if member.size < 0 or member.size > max_file_sizes[name]:
                reject(f"entry exceeds its uncompressed size limit: {name!r}")
            seen.add(name)
            total_size += member.size
            if total_size > max_total_size:
                reject(f"total uncompressed size exceeds {max_total_size} bytes")
        missing = expected - seen
        if missing:
            reject(f"missing entries: {', '.join(sorted(missing))}")
except (tarfile.TarError, EOFError, OSError) as error:
    reject(f"cannot read tar/gzip payload ({type(error).__name__})")
PY

PAYLOAD=$WORK_DIR/payload
mkdir -m 0700 "$PAYLOAD"
tar -xzf "$WORK_DIR/payload.tar.gz" -C "$PAYLOAD" \
    --no-same-owner --no-same-permissions --keep-old-files \
    -- "${EXPECTED_ENTRIES[@]}"
[ "$(wc -l < "$PAYLOAD/SHA256SUMS")" -eq 3 ] || die "Invalid internal checksum manifest"
for entry in postgres.dump x-ui.db metadata.txt; do
    [ "$(grep -Ec "^[0-9a-f]{64}  $entry\$" "$PAYLOAD/SHA256SUMS")" -eq 1 ] \
        || die "Checksum manifest must contain exactly one entry for $entry"
done
log "Verifying decrypted payload checksums"
(cd "$PAYLOAD" && sha256sum -c SHA256SUMS)
[ "$(grep -c '^format_version=' "$PAYLOAD/metadata.txt")" -eq 1 ] \
    || die "Checkpoint metadata must contain exactly one format_version"
grep -qx 'format_version=1' "$PAYLOAD/metadata.txt" || die "Unsupported checkpoint format"
mapfile -t SCHEMA_VERSION_LINES < <(sed -n 's/^schema_version=//p' "$PAYLOAD/metadata.txt")
[ "${#SCHEMA_VERSION_LINES[@]}" -le 1 ] || die "Checkpoint metadata contains duplicate schema_version entries"
SCHEMA_VERSION=${SCHEMA_VERSION_LINES[0]:-1}
SCHEMA_VERSION=${SCHEMA_VERSION%$'\r'}
if [[ ! $SCHEMA_VERSION =~ ^[0-9]{1,9}$ ]]; then
    die "Checkpoint metadata has an invalid schema_version; expected a non-negative integer"
fi
SCHEMA_VERSION=$((10#$SCHEMA_VERSION))
[ "$SCHEMA_VERSION" -ge 1 ] || die "Checkpoint schema version must be at least 1"
[ "$SCHEMA_VERSION" -le "$SUPPORTED_SCHEMA_VERSION" ] \
    || die "Checkpoint schema $SCHEMA_VERSION is newer than supported schema $SUPPORTED_SCHEMA_VERSION; upgrade this backend before restoring"

if [ "$ASSUME_YES" -ne 1 ]; then
    printf 'This permanently replaces the PostgreSQL and 3x-ui databases. Type RESTORE to continue: ' >&2
    read -r confirmation
    [ "$confirmation" = RESTORE ] || die "Restore cancelled"
fi

XUI_CONTAINER=$("${COMPOSE[@]}" ps -q 3x-ui)
[ -n "$XUI_CONTAINER" ] || die "The 3x-ui container does not exist"
XUI_IMAGE=$(docker inspect --format '{{.Config.Image}}' "$XUI_CONTAINER")
[ -n "$XUI_IMAGE" ] || die "Cannot determine the 3x-ui image"

RESTORE_STARTED=1
stop_writers
log "Recreating the configured PostgreSQL database"
"${COMPOSE[@]}" exec -T postgres sh -c \
    'dropdb --username="$POSTGRES_USER" --if-exists --force -- "$POSTGRES_DB" && createdb --username="$POSTGRES_USER" --owner="$POSTGRES_USER" -- "$POSTGRES_DB"'
log "Restoring PostgreSQL"
"${COMPOSE[@]}" exec -T postgres sh -c \
    'exec pg_restore --exit-on-error --no-owner --no-privileges --username="$POSTGRES_USER" --dbname="$POSTGRES_DB"' \
    < "$PAYLOAD/postgres.dump"

log "Replacing the 3x-ui SQLite database and removing stale SQLite journal files"
docker cp --quiet "$PAYLOAD/x-ui.db" "$XUI_CONTAINER:/etc/x-ui/x-ui.db"
docker run --rm --network none --cap-drop ALL --security-opt no-new-privileges \
    --volumes-from "$XUI_CONTAINER" --entrypoint bash "$XUI_IMAGE" -c \
    'rm -f /etc/x-ui/x-ui.db-wal /etc/x-ui/x-ui.db-shm && chmod 0600 /etc/x-ui/x-ui.db'
RESTORE_SUCCEEDED=1
