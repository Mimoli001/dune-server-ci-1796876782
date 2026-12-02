#!/usr/bin/env bash
set -Eeuo pipefail
umask 077
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
OUTPUT=${1:-$ROOT/seed/top-sites.csv}
SOURCE=${TOP_SITES_URL:-https://tranco-list.eu/top-1m.csv.zip}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/mezd-top-sites.XXXXXXXX")
trap 'rm -rf -- "$WORK"' EXIT
curl --location --proto '=https' --proto-redir '=https' --tlsv1.2 --fail --silent --show-error \
  --connect-timeout 15 --max-time 180 --retry 3 --output "$WORK/top.zip" "$SOURCE"
python3 - "$WORK/top.zip" "$OUTPUT" <<'PY'
import csv, io, os, re, sys, tempfile, zipfile
from pathlib import Path
archive, destination = sys.argv[1:]
rows=[]
label=re.compile(r'^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$')
with zipfile.ZipFile(archive) as z:
    members=[m for m in z.infolist() if m.filename.endswith('.csv')]
    if len(members)!=1: raise SystemExit('expected one Tranco CSV')
    with z.open(members[0]) as raw:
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
