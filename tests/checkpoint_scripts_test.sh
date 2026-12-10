#!/usr/bin/env bash
# Focused, isolated tests for the production checkpoint shell scripts.
# Docker, GPG and sleep are mocked; no production service or real restore is used.
set -Eeuo pipefail

ROOT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
ORIGINAL_PATH=$PATH
TEST_TMP=$(mktemp -d "${TMPDIR:-/tmp}/mezd-checkpoint-tests.XXXXXXXX")
trap 'rm -rf -- "$TEST_TMP"' EXIT
TEST_COUNT=0

fail() {
    printf 'not ok %d - %s\n' "$((TEST_COUNT + 1))" "$*" >&2
    if [ -n "${MOCK_CASE_DIR:-}" ] && [ -f "$MOCK_CASE_DIR/output.log" ]; then
        cat "$MOCK_CASE_DIR/output.log" >&2
    fi
    exit 1
}

pass() {
    TEST_COUNT=$((TEST_COUNT + 1))
    printf 'ok %d - %s\n' "$TEST_COUNT" "$1"
}

assert_contains() {
    local file=$1 text=$2
    grep -Fq -- "$text" "$file" || fail "Expected $file to contain: $text"
}

assert_not_contains() {
    local file=$1 text=$2
    if grep -Fq -- "$text" "$file"; then
        fail "Expected $file not to contain: $text"
    fi
}

assert_events() {
    local expected=$1
    sed -n 's/^EVENT //p' "$MOCK_LOG" > "$MOCK_CASE_DIR/events.log"
    printf '%s\n' "$expected" > "$MOCK_CASE_DIR/expected-events.log"
    if ! diff -u "$MOCK_CASE_DIR/expected-events.log" "$MOCK_CASE_DIR/events.log"; then
        fail "Checkpoint operations occurred in the wrong order or were not executed"
    fi
}

MOCK_BIN=$TEST_TMP/mock-bin
mkdir -p "$MOCK_BIN"
cat > "$MOCK_BIN/docker" <<'MOCK_DOCKER'
#!/usr/bin/env bash
set -Eeuo pipefail
printf '%s\n' "$*" >> "$MOCK_LOG"

if [ "${1:-}" = inspect ]; then
    format=${3:-}
    container=${4:-}
    case "$format" in
        *State.Running*) printf 'true\n' ;;
        *Config.Image*) printf 'example.invalid/service:1\n' ;;
        *State.Health*)
            if [ -n "${MOCK_HEALTH_STATUS:-}" ]; then
                printf '%s\n' "$MOCK_HEALTH_STATUS"
            else
                counter_file=$MOCK_CASE_DIR/health-$container
                count=0
                [ ! -f "$counter_file" ] || read -r count < "$counter_file"
                count=$((count + 1))
                printf '%s\n' "$count" > "$counter_file"
                if [ "$count" -ge "${MOCK_HEALTH_ATTEMPTS:-1}" ]; then
                    printf 'healthy\n'
                else
                    printf 'starting\n'
                fi
            fi
            ;;
        *'.Image'*) printf 'sha256:0123456789abcdef\n' ;;
        *) exit 2 ;;
    esac
    exit 0
fi

if [ "${1:-}" = cp ]; then
    shift
    [ "${1:-}" != --quiet ] || shift
    source_path=${1:-}
    destination_path=${2:-}
    case "$source_path" in
        *:/etc/x-ui)
            printf 'EVENT sqlite-export\n' >> "$MOCK_LOG"
            mkdir -p "$destination_path"
            cp "$MOCK_XUI_DB" "$destination_path/x-ui.db"
            ;;
        *)
            [ "$destination_path" = '3x-ui-container:/etc/x-ui/x-ui.db' ] || exit 90
            printf 'EVENT sqlite-install\n' >> "$MOCK_LOG"
            [ "${MOCK_FAIL_SQLITE_CP:-0}" -eq 0 ] || exit 44
            cp "$source_path" "$MOCK_CASE_DIR/restored-x-ui.db"
            ;;
    esac
    exit 0
fi

if [ "${1:-}" = run ]; then
    restore_command=${*: -1}
    case "$restore_command" in
        *'rm -f -- /etc/x-ui/x-ui.db-wal /etc/x-ui/x-ui.db-shm'*) ;;
        *) exit 91 ;;
    esac
    printf 'EVENT sqlite-journal-remove\n' >> "$MOCK_LOG"
    [ "${MOCK_FAIL_SQLITE_WAL:-0}" -eq 0 ] || exit 45
    case "$restore_command" in
        *'chmod 0600 /etc/x-ui/x-ui.db'*) ;;
        *) exit 92 ;;
    esac
    printf 'EVENT sqlite-mode-0600\n' >> "$MOCK_LOG"
    [ "${MOCK_FAIL_SQLITE_CHMOD:-0}" -eq 0 ] || exit 46
    exit 0
fi
[ "${1:-}" = compose ] || exit 2
shift
while [ "$#" -gt 0 ]; do
    case "$1" in
        -f|--env-file) shift 2 ;;
        *) break ;;
    esac
done
command_name=${1:-}
case "$command_name" in
    ps)
        service=${*: -1}
        printf '%s-container\n' "$service"
        ;;
    stop)
        printf 'EVENT writers-stop\n' >> "$MOCK_LOG"
        ;;
    start)
        printf 'EVENT writer-start-%s\n' "${*: -1}" >> "$MOCK_LOG"
        ;;
    exec)
        all_arguments="$*"
        case "$all_arguments" in
            *'SELECT COALESCE(MAX(version), 0) FROM schema_migrations'*)
                printf '%s\n' "${MOCK_SCHEMA_VERSION:-5}"
                ;;
            *'SHOW server_version'*) printf '16.6\n' ;;
            *'printf %s "$POSTGRES_DB"'*) printf 'mezd' ;;
            *dropdb*)
                case "$all_arguments" in
                    *'dropdb --username="$POSTGRES_USER" --if-exists --force -- "$POSTGRES_DB"'*) ;;
                    *) exit 93 ;;
                esac
                printf 'EVENT dropdb\n' >> "$MOCK_LOG"
                [ "${MOCK_FAIL_DROPDB:-0}" -eq 0 ] || exit 40
                ;;
            *createdb*)
                case "$all_arguments" in
                    *'createdb --username="$POSTGRES_USER" --owner="$POSTGRES_USER" -- "$POSTGRES_DB"'*) ;;
                    *) exit 94 ;;
                esac
                printf 'EVENT createdb\n' >> "$MOCK_LOG"
                [ "${MOCK_FAIL_CREATEDB:-0}" -eq 0 ] || exit 41
                ;;
            *pg_dump*)
                if [ "${MOCK_FAIL_PG_DUMP:-0}" -eq 1 ]; then
                    exit 42
                fi
                printf 'mock PostgreSQL custom dump\n'
                ;;
            *pg_restore*)
                case "$all_arguments" in
                    *'pg_restore --exit-on-error --no-owner --no-privileges --username="$POSTGRES_USER" --dbname="$POSTGRES_DB"'*) ;;
                    *) exit 95 ;;
                esac
                cat >/dev/null
                printf 'EVENT pg_restore\n' >> "$MOCK_LOG"
                [ "${MOCK_FAIL_PG_RESTORE:-0}" -eq 0 ] || exit 43
                ;;
            *'UPDATE protocol_traffic_state'*)
                printf 'EVENT masterdnsvpn-counter-reset\n' >> "$MOCK_LOG"
                [ "${MOCK_FAIL_COUNTER_RESET:-0}" -eq 0 ] || exit 47
                ;;
            *'INSERT INTO checkpoints'*) ;;
        esac
        ;;
esac
MOCK_DOCKER

cat > "$MOCK_BIN/gpg" <<'MOCK_GPG'
#!/usr/bin/env bash
set -Eeuo pipefail
mode=encrypt
output=
input=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --decrypt) mode=decrypt; shift ;;
        --output) output=$2; shift 2 ;;
        --passphrase-file) shift 2 ;;
        --*) shift ;;
        *) input=$1; shift ;;
    esac
done
[ -n "$output" ]
if [ "$mode" = decrypt ]; then
    cp "$MOCK_PAYLOAD" "$output"
else
    cp "$input" "$MOCK_CAPTURE_PAYLOAD"
    printf 'mock encrypted payload\n' > "$output"
fi
MOCK_GPG

cat > "$MOCK_BIN/sleep" <<'MOCK_SLEEP'
#!/usr/bin/env bash
if [ "${MOCK_REAL_SLEEP:-0}" -eq 1 ]; then
    /bin/sleep 0.05
fi
MOCK_SLEEP

cat > "$MOCK_BIN/systemctl" <<'MOCK_SYSTEMCTL'
#!/usr/bin/env bash
set -Eeuo pipefail
printf 'systemctl %s\n' "$*" >> "$MOCK_LOG"
case "${1:-}" in
    is-active) [ "${MOCK_AGENT_ACTIVE:-0}" -eq 1 ] ;;
    stop) printf 'EVENT agent-stop\n' >> "$MOCK_LOG" ;;
    start) printf 'EVENT agent-start\n' >> "$MOCK_LOG" ;;
    *) exit 2 ;;
esac
MOCK_SYSTEMCTL
chmod 0755 "$MOCK_BIN/docker" "$MOCK_BIN/gpg" "$MOCK_BIN/sleep" "$MOCK_BIN/systemctl"

setup_case() {
    local name=$1
    MOCK_CASE_DIR=$TEST_TMP/$name
    mkdir -p "$MOCK_CASE_DIR/tmp" "$MOCK_CASE_DIR/output"
    : > "$MOCK_CASE_DIR/compose.yml"
    : > "$MOCK_CASE_DIR/mock.log"
    printf 'test-only-passphrase\n' > "$MOCK_CASE_DIR/passphrase"
    chmod 0600 "$MOCK_CASE_DIR/passphrase"
    printf 'not really encrypted\n' > "$MOCK_CASE_DIR/archive.gpg"
    python3 - "$MOCK_CASE_DIR/x-ui.db" <<'PY'
import sqlite3
import sys
connection = sqlite3.connect(sys.argv[1])
connection.close()
PY
    export MOCK_CASE_DIR
    export MOCK_LOG=$MOCK_CASE_DIR/mock.log
    export MOCK_XUI_DB=$MOCK_CASE_DIR/x-ui.db
    export MOCK_CAPTURE_PAYLOAD=$MOCK_CASE_DIR/captured-payload.tar.gz
    export MOCK_PAYLOAD=$MOCK_CASE_DIR/payload.tar.gz
    export COMPOSE_FILE=$MOCK_CASE_DIR/compose.yml
    export COMPOSE_ENV_FILE=$MOCK_CASE_DIR/compose.yml
    export TMPDIR=$MOCK_CASE_DIR/tmp
    export BACKUP_PASSPHRASE_FILE=$MOCK_CASE_DIR/passphrase
    export PATH=$MOCK_BIN:$ORIGINAL_PATH
    unset MOCK_FAIL_PG_DUMP MOCK_FAIL_DROPDB MOCK_FAIL_CREATEDB MOCK_FAIL_PG_RESTORE
    unset MOCK_FAIL_SQLITE_CP MOCK_FAIL_SQLITE_WAL MOCK_FAIL_SQLITE_CHMOD MOCK_FAIL_COUNTER_RESET
    unset MOCK_HEALTH_STATUS MOCK_HEALTH_ATTEMPTS MOCK_REAL_SLEEP MOCK_AGENT_ACTIVE MOCK_FAIL_AGENT_PREPARE MOCK_FAIL_AGENT_FINISH
    export MOCK_FAIL_PG_DUMP=0
    export MOCK_SCHEMA_VERSION=5
    export MASTERDNSVPN_RESTORE_ENABLED=false
    export MASTERDNSVPN_STATE_DIR=$MOCK_CASE_DIR/no-agent-state
    export MASTERDNSVPN_AGENT_SERVICE=mezd-masterdnsvpn-agent.service
}

make_archive() {
    local path=$1 kind=${2:-valid} schema=${3:-5}
    python3 - "$path" "$kind" "$schema" <<'PY'
import hashlib
import io
import sys
import tarfile

path, kind, schema = sys.argv[1:]
metadata = f"format_version=1\nschema_version={schema}\n".encode()
files = {
    "metadata.txt": metadata,
    "postgres.dump": b"postgres dump",
    "x-ui.db": b"sqlite database",
}
manifest = "".join(
    f"{hashlib.sha256(files[name]).hexdigest()}  {name}\n"
    for name in ("postgres.dump", "x-ui.db", "metadata.txt")
).encode()
files = {"SHA256SUMS": manifest, **files}

def add_bytes(archive, name, data, member_type=tarfile.REGTYPE):
    info = tarfile.TarInfo(name)
    info.type = member_type
    info.mode = 0o600
    if member_type == tarfile.REGTYPE:
        info.size = len(data)
        archive.addfile(info, io.BytesIO(data))
    else:
        info.size = 0
        if member_type in (tarfile.SYMTYPE, tarfile.LNKTYPE):
            info.linkname = "target"
        if member_type == tarfile.CHRTYPE:
            info.devmajor = 1
            info.devminor = 3
        archive.addfile(info)

with tarfile.open(path, "w:gz") as archive:
    if kind == "missing":
        files.pop("x-ui.db")
    for name, data in files.items():
        output_name = name
        output_type = tarfile.REGTYPE
        if kind == "traversal" and name == "metadata.txt":
            output_name = "../metadata.txt"
        if kind == "symlink" and name == "x-ui.db":
            output_type = tarfile.SYMTYPE
        if kind == "hardlink" and name == "x-ui.db":
            output_type = tarfile.LNKTYPE
        if kind == "device" and name == "x-ui.db":
            output_type = tarfile.CHRTYPE
        if kind == "oversize" and name == "metadata.txt":
            data = b"x" * (1024 * 1024 + 1)
        add_bytes(archive, output_name, data, output_type)
    if kind == "duplicate":
        add_bytes(archive, "metadata.txt", files["metadata.txt"])
    if kind == "extra":
        add_bytes(archive, "unexpected", b"unexpected")
PY
}

run_create_success() {
    setup_case create-success
    "$ROOT_DIR/scripts/checkpoint-create.sh" "$MOCK_CASE_DIR/output" \
        > "$MOCK_CASE_DIR/output.log" 2>&1 \
        || fail "Mocked checkpoint creation should succeed"
    tar -xOf "$MOCK_CAPTURE_PAYLOAD" metadata.txt > "$MOCK_CASE_DIR/metadata.txt"
    assert_contains "$MOCK_CASE_DIR/metadata.txt" 'schema_version=5'
    assert_contains "$MOCK_LOG" 'SELECT COALESCE(MAX(version), 0) FROM schema_migrations'
    assert_contains "$MOCK_LOG" "'success'"
    pass 'creation records the queried schema version'
}

run_create_failure() {
    setup_case create-failure
    export MOCK_FAIL_PG_DUMP=1
    local rc=0
    "$ROOT_DIR/scripts/checkpoint-create.sh" "$MOCK_CASE_DIR/output" \
        > "$MOCK_CASE_DIR/output.log" 2>&1 || rc=$?
    [ "$rc" -ne 0 ] || fail "Failed pg_dump must fail checkpoint creation"
    assert_contains "$MOCK_LOG" "'failed'"
    assert_contains "$MOCK_LOG" 'stage=dump_postgres'
    assert_contains "$MOCK_CASE_DIR/output.log" 'incomplete artifacts were removed'
    pass 'failed creation records a sanitized stage and removes artifacts'
}

run_rejected_archive() {
    local kind=$1
    setup_case "reject-$kind"
    make_archive "$MOCK_PAYLOAD" "$kind" 5
    local rc=0
    "$ROOT_DIR/scripts/checkpoint-restore.sh" --yes "$MOCK_CASE_DIR/archive.gpg" \
        > "$MOCK_CASE_DIR/output.log" 2>&1 || rc=$?
    [ "$rc" -ne 0 ] || fail "Restore accepted a $kind archive"
    assert_contains "$MOCK_CASE_DIR/output.log" 'Unsafe or invalid checkpoint archive'
    assert_not_contains "$MOCK_LOG" 'stop --timeout'
}

run_archive_rejections() {
    local kind
    for kind in missing extra duplicate traversal symlink hardlink device oversize; do
        run_rejected_archive "$kind"
    done
    pass 'restore rejects missing, extra, duplicate, unsafe, non-regular and oversized entries'
}

run_schema_ceiling() {
    setup_case schema-ceiling
    make_archive "$MOCK_PAYLOAD" valid 7
    local rc=0
    "$ROOT_DIR/scripts/checkpoint-restore.sh" --yes "$MOCK_CASE_DIR/archive.gpg" \
        > "$MOCK_CASE_DIR/output.log" 2>&1 || rc=$?
    [ "$rc" -ne 0 ] || fail "Restore accepted schema 7"
    assert_contains "$MOCK_CASE_DIR/output.log" 'supported schema 6'
    assert_not_contains "$MOCK_LOG" 'stop --timeout'
    pass 'restore enforces the explicit schema 6 ceiling before stopping writers'
}

run_restore_health_success() {
    setup_case restore-health-success
    make_archive "$MOCK_PAYLOAD" valid 6
    export MOCK_HEALTH_ATTEMPTS=2
    "$ROOT_DIR/scripts/checkpoint-restore.sh" --yes "$MOCK_CASE_DIR/archive.gpg" \
        > "$MOCK_CASE_DIR/output.log" 2>&1 \
        || fail "Mocked schema-6 restore with healthy services should succeed"
    assert_contains "$MOCK_CASE_DIR/output.log" 'required service health checks passed'
    assert_contains "$MOCK_LOG" 'production-restore'
    assert_events 'writers-stop
dropdb
createdb
pg_restore
sqlite-install
sqlite-journal-remove
sqlite-mode-0600
writer-start-3x-ui
writer-start-backend'
    [ -f "$MOCK_CASE_DIR/restored-x-ui.db" ] || fail "SQLite payload was not installed"
    pass 'schema-6 restore strictly orders dropdb, createdb, pg_restore, SQLite, WAL cleanup and permissions'
}

run_restore_health_failure() {
    setup_case restore-health-failure
    make_archive "$MOCK_PAYLOAD" valid 5
    export MOCK_HEALTH_STATUS=starting
    export MOCK_REAL_SLEEP=1
    local rc=0
    RESTORE_HEALTH_TIMEOUT_SECONDS=1 \
        "$ROOT_DIR/scripts/checkpoint-restore.sh" --yes "$MOCK_CASE_DIR/archive.gpg" \
        > "$MOCK_CASE_DIR/output.log" 2>&1 || rc=$?
    [ "$rc" -ne 0 ] || fail "Restore reported success with an unhealthy service"
    assert_contains "$MOCK_CASE_DIR/output.log" 'did not become healthy'
    assert_contains "$MOCK_CASE_DIR/output.log" 'stage=restore_health'
    assert_not_contains "$MOCK_LOG" "'success'"
    assert_contains "$MOCK_LOG" "'failed'"
    assert_contains "$MOCK_LOG" 'stage=restore_health'
    pass 'restore health timeout records failure without recording success'
}

run_restore_data_failure() {
    local failure=$1 forbidden_event=$2
    setup_case "restore-failure-$failure"
    make_archive "$MOCK_PAYLOAD" valid 6
    export "MOCK_FAIL_$failure=1"
    local rc=0
    "$ROOT_DIR/scripts/checkpoint-restore.sh" --yes "$MOCK_CASE_DIR/archive.gpg" \
        > "$MOCK_CASE_DIR/output.log" 2>&1 || rc=$?
    [ "$rc" -ne 0 ] || fail "Restore succeeded despite injected $failure failure"
    assert_not_contains "$MOCK_LOG" "'success'"
    assert_contains "$MOCK_LOG" 'stage=restore_data'
    assert_not_contains "$MOCK_LOG" "EVENT writer-start"
    if [ -n "$forbidden_event" ]; then
        assert_not_contains "$MOCK_LOG" "EVENT $forbidden_event"
    fi
}

run_restore_failure_injection() {
    run_restore_data_failure DROPDB createdb
    run_restore_data_failure CREATEDB pg_restore
    run_restore_data_failure PG_RESTORE sqlite-install
    run_restore_data_failure SQLITE_CP sqlite-journal-remove
    run_restore_data_failure SQLITE_WAL sqlite-mode-0600
    run_restore_data_failure SQLITE_CHMOD writer-start
    pass 'restore failure injection stops the ordered pipeline and never restarts writers'
}

setup_masterdnsvpn_mock() {
    export MASTERDNSVPN_RESTORE_ENABLED=true
    export MASTERDNSVPN_AGENT_SCRIPT=$MOCK_CASE_DIR/agent.py
    export MASTERDNSVPN_STATE_DIR=$MOCK_CASE_DIR/agent-state
    export MOCK_AGENT_ACTIVE=1
    mkdir -p "$MASTERDNSVPN_STATE_DIR"
    cat > "$MASTERDNSVPN_AGENT_SCRIPT" <<'PY'
import os
import sys
with open(os.environ["MOCK_LOG"], "a", encoding="utf-8") as log:
    action = sys.argv[1]
    log.write(f"EVENT agent-{action.split('-')[0]}\n")
    if action == "prepare-restore" and os.environ.get("MOCK_FAIL_AGENT_PREPARE") == "1":
        raise SystemExit(50)
    if action == "finish-restore" and os.environ.get("MOCK_FAIL_AGENT_FINISH") == "1":
        raise SystemExit(51)
print('{}')
PY
}

run_masterdnsvpn_restore_success() {
    setup_case restore-masterdnsvpn-success
    make_archive "$MOCK_PAYLOAD" valid 6
    setup_masterdnsvpn_mock
    "$ROOT_DIR/scripts/checkpoint-restore.sh" --yes "$MOCK_CASE_DIR/archive.gpg" \
        > "$MOCK_CASE_DIR/output.log" 2>&1 \
        || fail "Authoritative MasterDnsVPN restore should succeed"
    assert_events 'writers-stop
agent-stop
agent-prepare
dropdb
createdb
pg_restore
sqlite-install
sqlite-journal-remove
sqlite-mode-0600
agent-finish
masterdnsvpn-counter-reset
agent-start
writer-start-3x-ui
writer-start-backend'
    pass 'MasterDnsVPN restore quiesces, collects, erases, resets baselines and only then restarts'
}

run_masterdnsvpn_restore_failure() {
    setup_case restore-masterdnsvpn-failure
    make_archive "$MOCK_PAYLOAD" valid 6
    setup_masterdnsvpn_mock
    export MOCK_FAIL_AGENT_FINISH=1
    local rc=0
    "$ROOT_DIR/scripts/checkpoint-restore.sh" --yes "$MOCK_CASE_DIR/archive.gpg" \
        > "$MOCK_CASE_DIR/output.log" 2>&1 || rc=$?
    [ "$rc" -ne 0 ] || fail "Restore succeeded despite MasterDnsVPN finish failure"
    assert_not_contains "$MOCK_LOG" 'EVENT masterdnsvpn-counter-reset'
    assert_not_contains "$MOCK_LOG" 'EVENT agent-start'
    assert_not_contains "$MOCK_LOG" 'EVENT writer-start'
    assert_contains "$MOCK_CASE_DIR/output.log" 'remains quiesced with its restore tombstone'
    pass 'MasterDnsVPN cleanup failure leaves host state quiesced and writers stopped'
}

run_create_success
run_create_failure
run_archive_rejections
run_schema_ceiling
run_restore_health_success
run_restore_health_failure
run_restore_failure_injection
run_masterdnsvpn_restore_success
run_masterdnsvpn_restore_failure
printf '1..%d\n' "$TEST_COUNT"
