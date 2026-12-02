#!/usr/bin/env bash
set -Eeuo pipefail
umask 077

usage() {
    cat <<'USAGE'
Usage: BACKUP_PASSPHRASE_FILE=/path/to/passphrase checkpoint-restore.sh [--yes] ARCHIVE.tar.gz.gpg

Verifies and decrypts a checkpoint, then replaces BOTH the configured
PostgreSQL database and /etc/x-ui/x-ui.db. This is destructive. The backend and
3x-ui are stopped during restore and started afterward only on success. If a
restore fails, leave them stopped, inspect the error, and recover manually.

The archive's .sha256 sidecar is verified when present. Internal checksums are
always verified. --yes skips the interactive RESTORE confirmation.
Environment: COMPOSE_FILE, COMPOSE_ENV_FILE, TMPDIR, BACKUP_PASSPHRASE_FILE.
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
require_commands docker gpg tar sha256sum mktemp stat date basename grep wc python3
require_passphrase_file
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
RESTORE_SUCCEEDED=0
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
    rm -rf -- "$WORK_DIR"
    if [ "$rc" -eq 0 ]; then
        record_checkpoint success "$(basename -- "$ARCHIVE")" production-restore "schema=$SCHEMA_VERSION"
        log "Restore completed. Check service health and run an application-level verification"
    fi
    exit "$rc"
}
trap cleanup EXIT

log "Decrypting checkpoint into a private temporary directory"
gpg --batch --yes --pinentry-mode loopback \
    --passphrase-file "$BACKUP_PASSPHRASE_FILE" \
    --decrypt --output "$WORK_DIR/payload.tar.gz" "$ARCHIVE"

EXPECTED_ENTRIES=(SHA256SUMS metadata.txt postgres.dump x-ui.db)
declare -A SEEN_ENTRIES=()
while IFS= read -r entry; do
    case "$entry" in
        SHA256SUMS|metadata.txt|postgres.dump|x-ui.db) ;;
        *) die "Unexpected or unsafe archive entry: $entry" ;;
    esac
    [ -z "${SEEN_ENTRIES[$entry]:-}" ] || die "Duplicate archive entry: $entry"
    SEEN_ENTRIES[$entry]=1
done < <(tar -tzf "$WORK_DIR/payload.tar.gz")
for entry in "${EXPECTED_ENTRIES[@]}"; do
    [ "${SEEN_ENTRIES[$entry]:-}" = 1 ] || die "Archive entry is missing: $entry"
done

PAYLOAD=$WORK_DIR/payload
mkdir -m 0700 "$PAYLOAD"
tar -xzf "$WORK_DIR/payload.tar.gz" -C "$PAYLOAD" --no-same-owner --no-same-permissions
[ "$(wc -l < "$PAYLOAD/SHA256SUMS")" -eq 3 ] || die "Invalid internal checksum manifest"
for entry in postgres.dump x-ui.db metadata.txt; do
    [ "$(grep -Ec "^[0-9a-f]{64}  $entry\$" "$PAYLOAD/SHA256SUMS")" -eq 1 ] \
        || die "Checksum manifest must contain exactly one entry for $entry"
done
log "Verifying decrypted payload checksums"
(cd "$PAYLOAD" && sha256sum -c SHA256SUMS)
grep -qx 'format_version=1' "$PAYLOAD/metadata.txt" || die "Unsupported checkpoint format"
SCHEMA_VERSION=$(sed -n 's/^schema_version=//p' "$PAYLOAD/metadata.txt" | tr -d '\r\n')
[ -n "$SCHEMA_VERSION" ] || SCHEMA_VERSION=1
[ "$SCHEMA_VERSION" -le 4 ] || die "Checkpoint schema $SCHEMA_VERSION is newer than this backend supports; upgrade before restoring"

if [ "$ASSUME_YES" -ne 1 ]; then
    printf 'This permanently replaces the PostgreSQL and 3x-ui databases. Type RESTORE to continue: ' >&2
    read -r confirmation
    [ "$confirmation" = RESTORE ] || die "Restore cancelled"
fi

XUI_CONTAINER=$("${COMPOSE[@]}" ps -q 3x-ui)
[ -n "$XUI_CONTAINER" ] || die "The 3x-ui container does not exist"
XUI_IMAGE=$(docker inspect --format '{{.Config.Image}}' "$XUI_CONTAINER")
[ -n "$XUI_IMAGE" ] || die "Cannot determine the 3x-ui image"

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
