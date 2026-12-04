# Memory index — arkw

One line per memory. Durable facts only; session narratives live in `sessions/`.

- [project_arkw.md](project_arkw.md) — what arkw is, the standing rules, and how to verify work.
- `private.md` — **local only, gitignored**: deployment hosts/paths and dev-sandbox notes. Read it if present; never commit it.
- [parity-scope.md](parity-scope.md) — the drop-in replaces kiwix with nothing dropped (functionality may move into the app).

## Read order for a cold start

1. `../INDEX.md` — docs index + roadmap.
2. `../DESIGN.md` — the format and the Xapian mechanism (de-risked).
3. `project_arkw.md` — durable facts.
4. Latest 1–2 files in `sessions/`.
