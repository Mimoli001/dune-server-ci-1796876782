#!/usr/bin/env bash
set -Eeuo pipefail
umask 077

usage() {
    cat <<'USAGE'
Usage: update-top-domains.sh [OUTPUT_FILE]

Downloads the current standard Tranco top-sites ranking over HTTPS, validates
exactly 1,000 unique rank/domain rows, and atomically replaces OUTPUT_FILE.
Writes OUTPUT_FILE.sha256 and OUTPUT_FILE.source.json alongside it.

Default output: deploy/data/top-1000-domains.txt
Environment: TOP_DOMAINS_URL (HTTPS only; defaults to the permanent Tranco URL).

Source: https://tranco-list.eu/ -- a research-oriented ranking hardened against
manipulation. This is a popularity ranking, not a malware or security allowlist.
USAGE
}

if [ "${1:-}" = "-h" ] || [ "${1:-}" = "--help" ]; then
    usage
    exit 0
fi
[ "$#" -le 1 ] || { usage >&2; exit 2; }
for command_name in curl python3 mktemp; do
    command -v "$command_name" >/dev/null 2>&1 || {
        printf 'Required command not found: %s\n' "$command_name" >&2
        exit 1
    }
done

ROOT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
OUTPUT_FILE=${1:-${TOP_DOMAINS_OUTPUT:-$ROOT_DIR/deploy/data/top-1000-domains.txt}}
SOURCE_URL=${TOP_DOMAINS_URL:-https://tranco-list.eu/top-1m.csv.zip}
case "$SOURCE_URL" in
    https://*) ;;
    *) printf 'TOP_DOMAINS_URL must use HTTPS\n' >&2; exit 1 ;;
esac

WORK_DIR=$(mktemp -d "${TMPDIR:-/tmp}/mezd-domains.XXXXXXXX")
cleanup() {
    rm -rf -- "$WORK_DIR"
}
trap cleanup EXIT

curl --location --proto '=https' --proto-redir '=https' --tlsv1.2 \
    --fail --silent --show-error --connect-timeout 15 --max-time 180 \
    --max-filesize 16777216 --retry 3 --retry-delay 2 --output "$WORK_DIR/tranco.csv.zip" \
    --write-out '%{url_effective}\n' "$SOURCE_URL" > "$WORK_DIR/effective-url"
EFFECTIVE_URL=$(head -n 1 "$WORK_DIR/effective-url")

mkdir -p -- "$(dirname -- "$OUTPUT_FILE")"
OUTPUT_DIR=$(cd -- "$(dirname -- "$OUTPUT_FILE")" && pwd)
OUTPUT_FILE=$OUTPUT_DIR/$(basename -- "$OUTPUT_FILE")

python3 - "$WORK_DIR/tranco.csv.zip" "$OUTPUT_FILE" "$SOURCE_URL" "$EFFECTIVE_URL" <<'PYTHON'
import csv
import datetime
import hashlib
import io
import json
import os
from pathlib import Path
import re
import sys
import tempfile
import zipfile

archive_path, output_arg, source_url, effective_url = sys.argv[1:]
output = Path(output_arg)
label_re = re.compile(r"^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$")
domains = []
max_compressed_size = 16 * 1024 * 1024
max_uncompressed_size = 128 * 1024 * 1024
max_zip_ratio = 100
if Path(archive_path).stat().st_size > max_compressed_size:
    raise SystemExit("Tranco ZIP exceeds the 16 MiB compressed download limit")
csv.field_size_limit(4096)

with zipfile.ZipFile(archive_path) as archive:
    members = archive.infolist()
    if len(members) > 8 or any(item.flag_bits & 0x1 for item in members):
        raise SystemExit("Tranco ZIP has too many entries or uses encryption")
    csv_members = [item for item in members if not item.is_dir() and item.filename.endswith(".csv")]
    total_uncompressed = sum(item.file_size for item in members)
    total_compressed = sum(item.compress_size for item in members)
    if len(csv_members) != 1 or total_uncompressed > max_uncompressed_size:
        raise SystemExit("Expected one bounded CSV file in the Tranco archive")
    if total_compressed <= 0 or total_uncompressed / total_compressed > max_zip_ratio:
        raise SystemExit("Tranco ZIP exceeds the maximum 100:1 archive expansion ratio")
    member = csv_members[0]
    if member.file_size <= 0 or member.file_size > max_uncompressed_size:
        raise SystemExit("Tranco CSV has an unexpected uncompressed size")
    if member.compress_size <= 0 or member.file_size / member.compress_size > max_zip_ratio:
        raise SystemExit("Tranco CSV exceeds the maximum 100:1 ZIP expansion ratio")
    with archive.open(member) as raw:
        text = io.TextIOWrapper(raw, encoding="utf-8", newline="")
        reader = csv.reader(text)
        for expected_rank, row in enumerate(reader, start=1):
            if expected_rank > 1000:
                break
            if len(row) != 2 or row[0].strip() != str(expected_rank):
                raise SystemExit(f"Invalid Tranco row at rank {expected_rank}")
            domain = row[1].strip().rstrip(".").lower()
            try:
                domain = domain.encode("idna").decode("ascii")
            except UnicodeError as exc:
                raise SystemExit(f"Invalid internationalized domain at rank {expected_rank}: {exc}")
            labels = domain.split(".")
            if len(domain) > 253 or len(labels) < 2 or any(not label_re.fullmatch(label) for label in labels):
                raise SystemExit(f"Invalid domain syntax at rank {expected_rank}")
            if domain in domains:
                raise SystemExit(f"Duplicate domain at rank {expected_rank}")
            domains.append(domain)

if len(domains) != 1000:
    raise SystemExit(f"Expected 1000 domains, received {len(domains)}")

payload = ("\n".join(domains) + "\n").encode("ascii")
digest = hashlib.sha256(payload).hexdigest()
metadata = {
    "version": f"tranco-sha256-{digest[:16]}",
    "source": "Tranco standard top-sites ranking (top 1000 rows)",
    "source_url": source_url,
    "effective_url": effective_url,
    "retrieved_at": datetime.datetime.now(datetime.timezone.utc).isoformat(),
    "count": len(domains),
    "sha256": digest,
    "methodology": "https://tranco-list.eu/methodology",
    "warning": "Popularity is not a security or malware allowlist.",
}

temporary_paths = []
try:
    def stage(suffix, data, mode=0o644):
        with tempfile.NamedTemporaryFile(dir=output.parent, prefix=output.name + ".", delete=False) as handle:
            temporary = Path(handle.name)
            temporary_paths.append(temporary)
            handle.write(data)
        os.chmod(temporary, mode)
        return temporary

    output_temp = stage("domains", payload)
    checksum_temp = stage("checksum", f"{digest}  {output.name}\n".encode("ascii"))
    metadata_temp = stage("metadata", (json.dumps(metadata, indent=2, sort_keys=True) + "\n").encode("ascii"))
    os.replace(output_temp, output)
    temporary_paths.remove(output_temp)
    os.replace(checksum_temp, Path(str(output) + ".sha256"))
    temporary_paths.remove(checksum_temp)
    os.replace(metadata_temp, Path(str(output) + ".source.json"))
    temporary_paths.remove(metadata_temp)
finally:
    for temporary in temporary_paths:
        temporary.unlink(missing_ok=True)

print(f"Updated {output} with {len(domains)} Tranco domains (sha256 {digest})")
PYTHON
