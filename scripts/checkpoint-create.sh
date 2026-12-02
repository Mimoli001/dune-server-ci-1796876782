#!/usr/bin/env bash
set -Eeuo pipefail
umask 077

usage() {
    cat <<'USAGE'
Usage: BACKUP_PASSPHRASE_FILE=/path/to/passphrase checkpoint-create.sh [OUTPUT_DIR]

Creates OUTPUT_DIR/mezd-checkpoint-UTC_TIMESTAMP.tar.gz.gpg and a .sha256
sidecar. The archive contains a PostgreSQL custom-format dump, the 3x-ui
x-ui.db SQLite database, metadata, and internal SHA-256 checksums.

The backend and 3x-ui are briefly stopped for a write-consistent checkpoint;
PostgreSQL stays running. Services that were running are started again.
Environment: COMPOSE_FILE, COMPOSE_ENV_FILE, TMPDIR, BACKUP_PASSPHRASE_FILE.
USAGE
}

if [ "${1:-}" = "-h" ] || [ "${1:-}" = "--help" ]; then
    usage
    exit 0
fi
[ "$#" -le 1 ] || { usage >&2; exit 2; }

# shellcheck source=checkpoint-common.sh
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/checkpoint-common.sh"
require_commands docker gpg tar sha256sum mktemp stat date python3
require_passphrase_file
[ -f "$COMPOSE_FILE" ] || die "Compose file not found: $COMPOSE_FILE"
service_is_running postgres || die "The postgres service must be running"

OUTPUT_DIR=${1:-${BACKUP_DIR:-$ROOT_DIR/backups}}
install -d -m 0700 -- "$OUTPUT_DIR"
OUTPUT_DIR=$(cd -- "$OUTPUT_DIR" && pwd)
TIMESTAMP=$(date -u +%Y%m%dT%H%M%SZ)
ARCHIVE=$OUTPUT_DIR/mezd-checkpoint-$TIMESTAMP.tar.gz.gpg
[ ! -e "$ARCHIVE" ] && [ ! -e "$ARCHIVE.sha256" ] || die "Checkpoint already exists: $ARCHIVE"

make_work_dir
PAYLOAD=$WORK_DIR/payload
mkdir -m 0700 "$PAYLOAD"
ARTIFACT_COMPLETE=0
CREATION_STAGE=initialization

cleanup() {
    local rc=$? failure_stage
    trap - EXIT
    failure_stage=$CREATION_STAGE
    if [ "$WRITERS_STOPPED" -eq 1 ]; then
        if ! restart_writers; then
            rc=1
            failure_stage=service_restart
        fi
    fi
    rm -rf -- "$WORK_DIR"
    if [ "$ARTIFACT_COMPLETE" -eq 1 ]; then
        log "Encrypted checkpoint created: $ARCHIVE"
        log "Encrypted-artifact checksum: $ARCHIVE.sha256"
        if [ "$rc" -eq 0 ]; then
            record_checkpoint success "$(basename -- "$ARCHIVE")" production "panel=$PANEL_VERSION schema=$SCHEMA_VERSION"
        else
            record_checkpoint failed "$(basename -- "$ARCHIVE")" production "stage=$failure_stage"
            log "Checkpoint is complete, but service restart needs attention"
        fi
    else
        rm -f -- "$ARCHIVE" "$ARCHIVE.sha256"
        record_checkpoint failed "$(basename -- "$ARCHIVE")" production "stage=$failure_stage"
        log "Checkpoint failed; incomplete artifacts were removed"
    fi
    exit "$rc"
}
trap cleanup EXIT

CREATION_STAGE=inspect_images
XUI_CONTAINER=$("${COMPOSE[@]}" ps -q 3x-ui)
[ -n "$XUI_CONTAINER" ] || die "The 3x-ui container does not exist"
XUI_IMAGE_REFERENCE=$(docker inspect --format '{{.Config.Image}}' "$XUI_CONTAINER")
XUI_IMAGE_ID=$(docker inspect --format '{{.Image}}' "$XUI_CONTAINER")
POSTGRES_CONTAINER=$("${COMPOSE[@]}" ps -q postgres)
POSTGRES_IMAGE_REFERENCE=$(docker inspect --format '{{.Config.Image}}' "$POSTGRES_CONTAINER")
BACKEND_CONTAINER=$("${COMPOSE[@]}" ps -q backend)
BACKEND_IMAGE_REFERENCE=$(docker inspect --format '{{.Config.Image}}' "$BACKEND_CONTAINER")
PANEL_VERSION=$(awk -F'"' '/^version = / {print $2; exit}' "$ROOT_DIR/Cargo.toml")

CREATION_STAGE=stop_writers
stop_writers
CREATION_STAGE=read_schema_version
log "Reading the applied PostgreSQL schema version"
SCHEMA_VERSION=$("${COMPOSE[@]}" exec -T postgres sh -c \
    'psql --username="$POSTGRES_USER" --dbname="$POSTGRES_DB" --no-psqlrc --tuples-only --no-align --command="SELECT COALESCE(MAX(version), 0) FROM schema_migrations"' \
    | tr -d '\r\n')
if [[ ! $SCHEMA_VERSION =~ ^[1-9][0-9]{0,18}$ ]]; then
    die "Could not determine a valid applied schema version from schema_migrations"
fi

CREATION_STAGE=dump_postgres
log "Dumping PostgreSQL in custom format"
"${COMPOSE[@]}" exec -T postgres sh -c \
    'exec pg_dump --format=custom --username="$POSTGRES_USER" --dbname="$POSTGRES_DB"' \
    > "$PAYLOAD/postgres.dump"

CREATION_STAGE=backup_xui
log "Creating a consistent 3x-ui SQLite backup through SQLite's backup API"
docker cp --quiet "$XUI_CONTAINER:/etc/x-ui" "$WORK_DIR/xui-data"
python3 - "$WORK_DIR/xui-data/x-ui.db" "$PAYLOAD/x-ui.db" <<'PY'
import sqlite3
import sys
source_path, destination_path = sys.argv[1:]
source = sqlite3.connect(source_path, timeout=30)
destination = sqlite3.connect(destination_path)
source.backup(destination, pages=4096, sleep=0.05)
destination.close()
source.close()
PY
chmod 0600 "$PAYLOAD/postgres.dump" "$PAYLOAD/x-ui.db"

CREATION_STAGE=read_server_metadata
POSTGRES_DB_NAME=$("${COMPOSE[@]}" exec -T postgres sh -c 'printf %s "$POSTGRES_DB"')
POSTGRES_SERVER_VERSION=$("${COMPOSE[@]}" exec -T postgres sh -c \
    'psql --username="$POSTGRES_USER" --dbname="$POSTGRES_DB" --no-psqlrc --tuples-only --no-align --command="SHOW server_version"' | tr -d '\r\n')
CREATION_STAGE=write_metadata
cat > "$PAYLOAD/metadata.txt" <<METADATA
format_version=1
created_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)
postgres_format=custom
postgres_database=$(printf '%s' "$POSTGRES_DB_NAME" | tr -d '\r\n')
postgres_server_version=$POSTGRES_SERVER_VERSION
postgres_image_reference=$POSTGRES_IMAGE_REFERENCE
xui_database=x-ui.db
xui_image_reference=$XUI_IMAGE_REFERENCE
xui_image_id=$XUI_IMAGE_ID
backend_image_reference=$BACKEND_IMAGE_REFERENCE
panel_version=$PANEL_VERSION
schema_version=$SCHEMA_VERSION
encryption=gpg-symmetric-AES256
METADATA
chmod 0600 "$PAYLOAD/metadata.txt"
CREATION_STAGE=checksum_payload
(
    cd "$PAYLOAD"
    sha256sum postgres.dump x-ui.db metadata.txt > SHA256SUMS
)

CREATION_STAGE=compress_payload
tar -C "$PAYLOAD" --sort=name --owner=0 --group=0 --numeric-owner \
    -czf "$WORK_DIR/payload.tar.gz" SHA256SUMS metadata.txt postgres.dump x-ui.db
CREATION_STAGE=encrypt_payload
log "Encrypting checkpoint with GPG AES-256"
gpg --batch --yes --pinentry-mode loopback \
    --passphrase-file "$BACKUP_PASSPHRASE_FILE" \
    --symmetric --cipher-algo AES256 --compress-algo none \
    --output "$ARCHIVE" "$WORK_DIR/payload.tar.gz"
chmod 0600 "$ARCHIVE"
CREATION_STAGE=checksum_artifact
(
    cd "$OUTPUT_DIR"
    sha256sum "$(basename -- "$ARCHIVE")" > "$(basename -- "$ARCHIVE").sha256"
)
chmod 0600 "$ARCHIVE.sha256"
ARTIFACT_COMPLETE=1
CREATION_STAGE=complete
