---
name: parity-scope
description: arkw replaces kiwix with nothing dropped; functionality may move into the app.
metadata:
  type: feedback
---

arkw is a **drop-in**: it must do everything a kiwix-serve setup does for its
users, with **nothing dropped**. Rewriting and improving is encouraged;
removing a capability is not.

**Why:** the user's standing rule for replacements: one that silently loses a
feature is a regression, even if it is prettier.

**How to apply:** The *visuals* are designed from scratch (not a kiwix clone),
but the URL scheme (`/content/<book>/<path>`, `/search`, `/suggest`, `/random`)
stays compatible so existing links and the homepage dashboard keep working.
Functionality may **move into the app**: e.g. arkw hot-reloads the ZIM dir
itself, so external restart-on-new-file watchers become redundant — that is
preservation-by-improvement, not removal. Confirm nothing consumes a surface
(e.g. OPDS `/catalog`) before treating it as optional.

_Updated in [session-002](sessions/session-002-2026-12-04.md) — 2026-12-04._
