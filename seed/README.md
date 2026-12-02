# Top sites seed

`top-sites.csv` contains ranks 1–1000 from the daily Tranco List, downloaded from `https://tranco-list.eu/top-1m.csv.zip` on 2026-12-01. Tranco combines reputable rankings to reduce manipulation; see `https://tranco-list.eu/` for methodology and terms.

The backend imports this file idempotently at boot. Only domains, never full URLs or browsing content, are stored. The list is an allowlist for optional connection-event aggregation, not a claim of exact per-domain byte traffic.

Regenerate with `scripts/update-top-sites.sh` and review the diff before committing updates.
