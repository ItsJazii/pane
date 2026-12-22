# Local HTTP API

Pane serves your usage as JSON so your own scripts, widgets, and overlays
can read it.

Sub2API cards use `GET /v1/usage/sub2api@<key-id>` and are also included
in the collection. Each key stays independent even if its wallet or
subscription values match another key. Every entry exposes `status` and
`stale` so a restored last-good snapshot cannot pose as a live fetch.
`fetchedAt` is the last successful fetch time (not the publish time).
Sub2API entries additionally expose `error` and `warning`. Progress
entries retain display amounts in `value`/`subtitle` as well as the
percentage. A Rate Limit Resets row is a text line whose `value` is
"N available" and whose `resetsAt` is the soonest expiry; per-credit ids
are never served. A progress line whose `resetsAt` is an expiry rather
than a window reset — e.g. Claude's Cloud session credits — additionally
carries `"expires": true`. The flag only appears on progress lines; the
Rate Limit Resets text line's `resetsAt` is always an expiry and does not
carry it.

This reads Pane's published snapshots and never initiates a remote usage
request. Disabled or deleted keys return 404 and disappear from the
collection; rotating a secret or changing a site address clears the old
context before publishing again. Renaming preserves the ID and updates
`displayName`. Empty sites have no snapshot. Only display fields are
included: no secret or fragment, origin, Dashboard URL, configuration
object, arbitrary remote error text, or raw response.

```
GET http://127.0.0.1:6736/v1/usage          # all enabled providers
GET http://127.0.0.1:6736/v1/usage/:id      # one provider (e.g. /claude, /onenewapi@<key-id>)
```

Wire format (compatible with the macOS OpenUsage API):

Cursor and Grok are one card since Cursor became Grok Build, and its
`providerId` is `grok`. The list endpoint has no `cursor` entry anymore.
`/v1/usage/cursor` still answers, but with that same `grok` entry: the
URL keeps working, the payload is the new one. A script that matches
`providerId == "cursor"` or the old row labels needs updating — the
included pool is `First-party Models` (was `Cursor Models`), the Grok
pool row is `Weekly` (was `Usage`), and `Grok Build` is a `text` line
("9% of the pool"), because it is a share of `Weekly`, not a quota.

For Claude, `plan` is `"ultra"` for Ultra (formerly Max 20x) as of Pane
0.5.6. Max (formerly Max 5x) still reports `"max"`, as does a 20x account
whose rate-limit tier is missing or unrecognized, so `"max"` alone does not
prove the 5x tier. Scripts matching Claude's `"max"` plan should also match
`"ultra"` if they intend to cover both tiers.

All MiniMax plans are published as one card at `/v1/usage/minimax`.
`plan` describes the main plan (or is `null` if there is none); extra plan
rows have labels such as `5 Hours · Work` and `Weekly · Work`. The internal
`minimax@<id>` snapshots are folded into that card before publishing, so
`/v1/usage/minimax@<id>` returns 404. If the MiniMax Code login expires
and Pane retains its previous readings, the card reports `stale: true`.
Those lines also carry `stale: true` and their original `fetchedAt`;
`resetsAt` and `periodDurationMs` are null on frozen bars. Other plans
can still update independently.

For `/v1/usage/antigravity`, a unified CLI sign-in can return `"plan": null`
with valid quota lines. Use `status` and `stale` to check the result, not
the presence of a plan name. `resetsAt` can be null if the CLI omitted it.

Codex credit lines describe Codex itself. The **API balance** browser
shortcut does not add a prepaid OpenAI Platform balance to the local API.

```json
[{
  "providerId": "claude",
  "displayName": "Claude",
  "plan": "ultra",
  "fetchedAt": "2026-11-23T01:30:00Z",
  "status": "ok",
  "stale": false,
  "lines": [{
    "type": "progress",
    "label": "Session",
    "used": 22.0,
    "limit": 100,
    "format": { "kind": "percent" },
    "resetsAt": "2026-11-23T04:39:59Z",
    "periodDurationMs": 18000000
  }]
}]
```

## Security posture

- **Loopback only.** Binds `127.0.0.1` — nothing on your network can
  reach it.
- **Usage numbers only.** Snapshots of what the dashboard shows — never
  credentials, tokens, or keys. One/New API entries use the full snapshot
  id (`onenewapi@<key-id>`) as `providerId` and the card title as
  `displayName`; dashboard URL, origin, site id, and secrets are omitted.
- **No CORS headers.** Unlike the macOS app (which sends
  `Access-Control-Allow-Origin: *` and documents that any web page can
  read your usage), Pane sends no CORS headers — so browsers block web
  pages from reading this API. PowerShell, curl, Rainmeter, and native
  apps are unaffected; CORS only constrains browsers.
- **Loopback Host headers only.** Requests whose `Host` header isn't a
  loopback spelling (`127.0.0.1`, `localhost`, or `[::1]`, with or
  without `:6736`) get `403 {"error": "forbidden_host"}`. This blocks
  DNS rebinding — a malicious page pointing its own hostname at
  127.0.0.1 to sidestep the browser's cross-origin rules. Plain
  scripts are unaffected (curl and PowerShell send a loopback Host
  automatically; a missing Host header is also fine), but if you call
  the API through a hosts-file alias or a proxy that rewrites Host,
  use one of the loopback spellings instead.
- **No authentication.** Any program running as your Windows user can
  read this API — that is what makes zero-config widgets and scripts
  possible, and it is a deliberate trade-off. What such a program gets is
  usage percentages and reset times; your credentials are never served.
  (A local process that could steal anything meaningful could also read
  the CLIs' credential files directly — the API adds no new exposure.)
- If port 6736 is already taken, the API is silently unavailable for that
  session; everything else works normally.
