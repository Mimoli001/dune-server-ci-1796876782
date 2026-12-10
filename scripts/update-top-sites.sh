#!/usr/bin/env bash
set -Eeuo pipefail
umask 077
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
OUTPUT=${1:-$ROOT/seed/top-sites.csv}
SOURCE=${TOP_SITES_URL:-https://tranco-list.eu/top-1m.csv.zip}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/mezd-top-sites.XXXXXXXX")
trap 'rm -rf -- "$WORK"' EXIT
curl --location --proto '=https' --proto-redir '=https' --tlsv1.2 --fail --silent --show-error \
  --connect-timeout 15 --max-time 180 --max-filesize 16777216 --retry 3 --output "$WORK/top.zip" "$SOURCE"
python3 - "$WORK/top.zip" "$OUTPUT" <<'PY'
import csv, io, os, re, sys, tempfile, zipfile
from pathlib import Path
archive, destination = sys.argv[1:]
rows=[]
label=re.compile(r'^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$')
if Path(archive).stat().st_size>16*1024*1024: raise SystemExit('Tranco ZIP exceeds 16 MiB')
csv.field_size_limit(4096)
with zipfile.ZipFile(archive) as z:
    all_members=z.infolist()
    if len(all_members)>8 or any(m.flag_bits&1 for m in all_members): raise SystemExit('unsafe Tranco ZIP entries')
    members=[m for m in all_members if not m.is_dir() and m.filename.endswith('.csv')]
    total_uncompressed=sum(m.file_size for m in all_members);total_compressed=sum(m.compress_size for m in all_members)
    if len(members)!=1 or total_uncompressed>128*1024*1024: raise SystemExit('expected one bounded Tranco CSV')
    if total_compressed<=0 or total_uncompressed/total_compressed>100: raise SystemExit('invalid total Tranco ZIP expansion ratio')
    member=members[0]
    if member.file_size<=0 or member.compress_size<=0 or member.file_size/member.compress_size>100: raise SystemExit('invalid Tranco ZIP expansion ratio')
    with z.open(member) as raw:
        for expected,row in enumerate(csv.reader(io.TextIOWrapper(raw,encoding='utf-8')),1):
            if expected>1000: break
            if len(row)!=2 or row[0].strip()!=str(expected): raise SystemExit(f'invalid rank row {expected}')
            domain=row[1].strip().rstrip('.').lower().encode('idna').decode('ascii')
            if len(domain)>253 or any(not label.fullmatch(part) for part in domain.split('.')): raise SystemExit(f'invalid domain {domain!r}')
            rows.append((expected,domain))
if len(rows)!=1000 or len({domain for _,domain in rows})!=1000: raise SystemExit('expected exactly 1000 unique domains')
out=Path(destination);out.parent.mkdir(parents=True,exist_ok=True)
fd,tmp=tempfile.mkstemp(dir=out.parent,prefix=out.name+'.')
try:
    with os.fdopen(fd,'w',encoding='utf-8',newline='') as f:
        writer=csv.writer(f);writer.writerow(['rank','domain']);writer.writerows(rows)
    os.chmod(tmp,0o644);os.replace(tmp,out)
finally:
    if os.path.exists(tmp):os.unlink(tmp)
print(f'Updated {out} with 1000 validated Tranco domains')
PY
