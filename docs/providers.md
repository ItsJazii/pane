# Providers: exactly what Pane reads and calls

One section per provider: which credentials are read from your PC, which
endpoints they are sent to, and what comes back. Each provider's code
lives in [`src-tauri/src/providers/`](../src-tauri/src/providers/) in a
file of the same name — this page is the plain-English version of that
code.

Ground rules that apply to every provider:

- A credential is only ever sent to **its own vendor's API or its explicitly
  configured One/New API or Sub2API origin**, over HTTPS
  (One/New API and Sub2API sites may use `http://` only with private, loopback, or
  link-local IP addresses).
- If no credential is found, the provider shows a "connect me" hint (new
  installs auto-disable everything undetected except Claude and Codex).
- Expired OAuth tokens are refreshed against the vendor's own token
  endpoint and written back to the CLI's credential file, keeping the CLI
  signed in — identical to what the CLI does itself.

Where local spend prices come from, for every card below: Pane's own
price list
([`pricing/supplement.json`](../pricing/supplement.json), fetched from
this repo every 6 hours), then the LiteLLM and models.dev catalogs, then
vendor-published rates built into Pane, then OpenRouter's public model
list for models none of the others know yet. One exception: Kimi /
Moonshot models use Moonshot's published rates built into Pane ahead of
the public catalogs, which mix in reseller prices. Rows billed by
AihubMix have one more fallback — see [AihubMix](#aihubmix). Catalogs refresh daily, and
hourly while an unpriced model is around. Dated prices (promos, announced
price changes) are applied by each request's own timestamp. A model no
source can price keeps its token count and shows as unpriced — never a
guessed dollar amount.

One ground rule for every card: **spend belongs to the app that used it,
not to the vendor that billed it.** Every model a CLI drives — first-party,
BYOK, gateway, router — counts toward that app's own card, priced by the
route that served it. The exceptions are usage-sharing agents — pi /
oh-my-pi rows land on the card of the account each message billed, and
Step Code (StepFun's own pi fork) lands on StepFun — and usage billed by
MiniMax's own API, which counts on the MiniMax card wherever it ran
while that card is switched on (see [MiniMax](#minimax)).

---

## Claude (Claude Code)

- **Reads:** `%USERPROFILE%\.claude\.credentials.json` (honors
  `CLAUDE_CONFIG_DIR`) — the OAuth token Claude Code saved when you logged
  in. **Multi-account:** dot-folders in your home directory and dirs under
  `%USERPROFILE%\.config` holding a Claude-shaped `.credentials.json` each
  become their own card, identified by the `oauthAccount` in that dir's
  `.claude.json` (a dir that can't name its account is skipped; the same
  account in two places stays one card). Extra cards are named from the
  account's organization or email; the default login keeps the plain
  `claude` id. Each account's spend comes from its own dir's logs.
- **Calls:** `api.anthropic.com/api/oauth/usage?cedar_ember=1` (usage
  windows + banked limit resets — the `cedar_ember` block only reports
  eligibility when the request carries Claude Code's own User-Agent);
  `api.anthropic.com/api/oauth/profile` (org uuid, at redeem time);
  `api.anthropic.com/api/organizations/<org>/reset_rate_limits`
  (spending a banked reset);
  `platform.claude.com/v1/oauth/token` (refresh, written back).
- **Plan label:** `subscriptionType` from the credentials file; a `max`
  account whose `rateLimitTier` ends in `_max_20x` reports `ultra`
  (shown as **Ultra**; Anthropic's 2026-10-30 rename of Max 20x — Claude
  Code still writes `max` for both). Max 5x stays `max`.
- **Shows:** Session + Weekly windows, per-model weeklies, Extra Usage
  overage, and the Cloud session credits bar (`iguana_necktie`) — the
  included dollar credit for Claude Code cloud sessions, counting down
  to its expiry rather than a reset; local spend from
  `~\.claude\projects\` logs. Banked limit
  resets appear in the Rate Limit Resets row with their expiry and can
  be claimed from the popover exactly like Codex's — the server-selected
  grant is the only claimable one. Persisted
  `claude -p` runs count too (`--no-session-persistence` runs write no
  log to read). Advisor work nested in a message's `usage.iterations`
  counts once under the advisor's own model; ordinary iterations stay
  inside the parent totals. Sidechain (subagent) logs that replay the
  parent's message under a fresh request id are deduplicated. Sessions
  of the pi coding agent that drove this Claude account
  (`~\.pi\agent\sessions`, providers `anthropic`/`claude-agent-sdk`;
  oh-my-pi writes the same format under `~\.omp\agent\sessions`)
  fold into this card's spend — pi's own recorded cost when present,
  catalog pricing otherwise. Claude Fable 5.2 / Mythos 5.2 price at
  Anthropic's published card ($8 in / $40 out / $0.20 cache read /
  $10 5-min and $16 1-hour cache writes; fast mode 2×) until the
  catalogs carry them. A gateway can answer under a different model
  name than the one Claude Code asked for; when the logged name has no
  price, the row is priced and named by the log line's
  `requestedModel` instead.
  Sessions Claude Code runs against AihubMix's Anthropic-compatible
  endpoint (`ANTHROPIC_BASE_URL`) stay on this card too — BYOK usage
  inside the app counts as the app's usage, priced by the route that
  served it. Sessions run against MiniMax's own endpoint (`MiniMax-…`
  models) count on the MiniMax card instead while that card is switched
  on.
- **Weekly capacity row:** while the Weekly window runs, Pane sums what
  this card's logs recorded inside it and estimates what 100% of the
  limit is worth — tokens plus API-equivalent dollars (list prices, not
  what you pay). The estimate only counts models that look first-party
  (`claude-*`/`anthropic/claude-*` names) — clearly foreign models are
  excluded, though model names alone cannot distinguish same-model
  BYOK, so it's only an estimate, never proof of billing. A week Pane
  actually sees reach 100% is saved as an
  observed sample, frozen at completion; a week that resets first is
  marked incomplete. Hover the value for history and the observed
  average. Usage on other devices or a shared account isn't counted, so
  an incomplete week can just mean this PC didn't see all of it.

## Codex (Codex CLI)

- **Reads:** `%USERPROFILE%\.codex\auth.json` (honors `CODEX_HOME`).
  **Multi-account:** same discovery as Claude — dot-folders and
  `~\.config` dirs each become their own card, but only when their
  `auth.json` *proves* it's an OpenAI login (its `id_token` carries
  OpenAI's own claim namespace) — another app's credential file that
  merely looks similar is never picked up. Cards are identified by
  `tokens.account_id` (or the id_token's ChatGPT account claim) and
  named by the account email; a dir that can't name its account is
  skipped. Reset-credit redemption always uses the
  account whose card offered the credit.
- **Calls:** `chatgpt.com/backend-api/wham/usage` (limits, Spark windows,
  credits); `.../wham/rate-limit-reset-credits` (reset credits, and
  `/consume` only when you click Use on a credit); OpenAI token refresh.
- **API balance:** the link on the full Codex card opens
  [OpenAI Platform billing](https://platform.openai.com/account/billing/overview)
  in your browser. Check the selected organization there, especially
  if you use more than one account. Pane does not fetch prepaid or
  promotional API balances. Zero Codex credits does not mean you have
  zero API credits.
- **Shows:** Session/Weekly, Spark windows, Codex extra credits, redeemable
  reset credits; local spend from `~\.codex\sessions\` logs — sessions
  Codex runs inside [Orca](https://github.com/stablyai/orca) count too,
  folding into the card their login matches. Sessions from other machines
  count too: add a synced copy of their `~/.codex` (or just its
  `sessions/`) under Settings → Codex session folders — read-only, each
  rollout counts once. Large Codex rollouts are read incrementally,
  including those over 512 MiB. Catching up on several large sessions
  can take multiple refreshes; Pane saves its progress between restarts.
  If only free Auto-review tokens appeared before upgrading, leave the
  original logs in place. There is no need to start a new chat or sign
  in again. The Session and Weekly bars come from OpenAI independently.
  Child sessions (subagent spawns and forks) replay the parent's entire token
  history at spawn — those replayed lines are skipped, so subagent-heavy
  use doesn't inflate spend. Turns that ran on the fast/priority service
  tier (recorded per session in the rollout itself, never inferred from
  `config.toml`) price at each model's Codex priority multiplier, and
  supported GPT-5 and GPT-6 requests above 272,000 prompt tokens use
  OpenAI's long-context rates for the whole request. This includes
  GPT-6.1/6.2 Sol and GPT-6.2/6.3 Astra. Cached input counts toward the
  threshold; output does not. Auto-review usage
  keeps the name `codex-auto-review` in the model breakdown; dollars use
  the dated GPT fallback for that day (gpt-5.5 from April 2026 onward).
  Auto-review is counted at $0 from 2026-10-06 for ChatGPT sign-ins
  (OpenAI made it free): a session that records its ChatGPT account is
  free; for older sessions the login of the folder it was read from
  decides, and API-key logins still price it.
  Daybreak Blue (`gpt-daybreak-blue-latest`) prices as GPT-5.6 Sol.
  Pi coding agent sessions that drove this Codex account (provider
  `openai-codex`) fold into this card's spend the same way they do for
  Claude. Turns logged as `kimi-oauth/…` or `moonshot-ai/…` (a router
  pointed at the Kimi plan) stay on this card too — usage inside Codex
  counts here, priced by the route.
- **Weekly capacity row:** same as Claude — an in-window estimate of
  what 100% of the weekly limit is worth (tokens + API-equivalent
  dollars) from models that look first-party (`gpt-*`, `codex-*`,
  `o1`/`o3`/`o4` — a model-based guess, not proof of billing), a frozen
  "observed" sample once Pane sees the window hit
  100%, an "incomplete" mark when it resets first, and a per-week
  history with the observed average on hover.

## OpenCode (Go plan)

- **Reads:** the Go key from OpenCode's local credential store: on
  OpenCode 2 that is the `credential` table in
  `%USERPROFILE%\.local\share\opencode\opencode*.db` (read-only), which
  becomes authoritative once OpenCode 2 imports logins — `auth.json`
  is only used on OpenCode 1 installs and can never revive an account
  you logged out of in v2. Extra profiles come from `OPENCODE_HOME`,
  `~\.local\share\opencode-*`, and the same scan roots as Claude/Codex
  (one card per login). An extra dir that holds ledgers but names no
  Go login — a BYOK-only install — still folds its external-provider
  spend onto the base card, minus any `opencode-go` rows (that history
  could belong to a different login). Every `opencode*.db` channel database (stable,
  `-next`, …) is read live and read-only for spend — message costs your
  own OpenCode history already contains; OpenCode 2's `session_message`
  table is unioned with OpenCode 1's `message` table and the rows v2
  copied over are counted once. Swapping the credential drops the old
  account's cached snapshot (fingerprint of the current key, never the
  key itself).
- **Calls:** `opencode.ai/zen/go/v1/usage` (the official account-wide
  usage API, shipped in anomalyco/opencode#16513) — Session / Weekly /
  Monthly percentages and resets counted on OpenCode's servers, the
  same numbers the Zen dashboard shows, so usage from your other
  devices and shared-subscription participants is included. If the API
  is unreachable, meters fall back to the old local computation from
  `opencode*.db` (rolling 5-hour session, UTC Monday-start week, monthly
  cycle anchored to your first-ever Go usage) — the fallback counts
  this PC only. Dollar spend rows are always computed locally, from
  the cost OpenCode records per message — a message's token total
  includes the cache read/write counters OpenCode logs separately, so
  cache-only turns count too. When OpenCode records `$0`
  with real tokens (its own price table doesn't know the model, e.g.
  brand-new `qwen4-max` on Go), Pane prices the tokens through its own
  price chain instead. `-free` / `:free` models, Zen (`opencode`)
  rows, and models no source prices stay at OpenCode's `$0`. Every
  provider routed through OpenCode — Go, Zen, AihubMix, StepFun, any
  configured gateway — counts on this card: Step models used through
  OpenCode Go or Zen stay here, not on the StepFun card.

## GitHub Copilot

- **Reads:** gh CLI / Copilot tokens from Windows Credential Manager
  (`gh:github.com:<user>`) or legacy `hosts.yml` files — in every source,
  only the `github.com` entry; a GitHub Enterprise token sharing the
  file is never selected (this card only ever talks to api.github.com).
- **Calls:** `api.github.com/copilot_internal/user`.
- **Shows:** credits/quota and plan.

## Grok (Grok Build, Grok CLI)

Cursor became the Grok Build desktop app on 2026-11-30 and bills through
the same subscription as Grok (The X Subscription), so Pane shows one
**Grok** card fed by two sign-ins. Either one is enough: a PC with only
the Grok CLI, or only the desktop app, still gets the card.

**The Grok account** (Grok CLI / Grok Build TUI sign-in)

- **Reads:** `%USERPROFILE%\.grok\auth.json`.
- **Calls:** `cli-chat-proxy.grok.com/v1/billing`,
  `/v1/settings`, and `/v1/user?include=subscription`;
  `grok.com/prod_mc_billing.ConsumerUiSvc/GetRemainingResets`;
  `auth.x.ai` token refresh (written back).
- **Plan:** prefers `subscription_tier_display` from settings, then maps
  `subscriptionTier` from the user endpoint. Plan lookup failures do not
  hide otherwise valid usage data.
- **Shows:** subscription plan; the subscription's shared pool as one
  bar named for its window (**Weekly**; **Monthly** or plain **Usage**
  for other period types); a **Grok Build** bar — the coding product's
  share of that pool from `config.productUsage`. It is a breakdown, not
  a second quota (Chat can empty the pool while Build's share is small),
  so it reads "N% of the pool" and has no "left", pace, alert, star or
  tray number — those stay on the pool bar; a
  **Used by** text row behind Show more for the other products that
  used some of the pool ("Grok Chat 3% · Grok Bot <1%"); pay-as-you-go cap
  badge in dollars (`onDemandCap.val` is cents); **Credits** when
  prepaid credit is left (`prepaidBalance.val`, read as the same cents);
  remaining reset credits. API activity in a separate CLI profile does
  not change which account Pane uses for subscription quota.

**Local Grok CLI spend** (including API profiles)

- Pane reads `logs\unified.jsonl` under `GROK_HOME` (if set for Pane),
  `~\.grok`, and direct `~\.grok-*` profile directories such as
  `~\.grok-xai-native`, including profiles or log folders relocated
  through Windows junctions. It combines the logs on one Grok card. Paths to
  the same physical file count once. An explicit `GROK_HOME` takes
  priority; otherwise Pane prefers the profile with its own log over a
  redirected log. Keep independent backup copies outside this naming pattern.
- Logs larger than 512 MiB are read incrementally across refreshes.
  Pane saves the byte offset, model state and totals together, so a
  restart can resume the scan. A first scan or alias change can take
  several refreshes to show the full history.
- Each profile's `[model.<alias>].model` in `config.toml` maps picker
  names to API model IDs. Changing a mapping reprices that log's history
  using the current mapping. Pane doesn't execute CLI provider commands.
- [Grok 5 Beta](https://docs.grok.com/developers/models/grok-5-beta)
  uses per-request pricing. At 256,000 prompt tokens (including cached
  input), the higher rates apply to the entire request. Beta rates per
  million fresh input / cached input / output are $1 / $0.10 / $3 below
  that threshold and $2 / $0.20 / $6 at or above it. The downloaded
  catalog can update those rates. These are token cost estimates, not
  an account invoice. Aggregate desktop export rows don't trigger a
  per-request long-context tier.

**The Grok Build desktop app** (formerly Cursor)

- **Reads:** the app's local state database
  (`%APPDATA%\Cursor\User\globalStorage\state.vscdb` — read live,
  read-only; a Temp copy is last-resort only and capped at 64 MB) for
  its sign-in token. Since the Grok Build rename the app seals that
  token at rest (`cursor-safe-storage:v1:` — Electron safeStorage:
  AES-256-GCM under a key in `%APPDATA%\Cursor\Local State` that Windows
  DPAPI protects for your user account). Pane opens it the way the app
  itself does, in memory only: nothing is written back, the unsealed
  token is never stored, and it is sent only to the vendor hosts below.
  Tokens from older builds, stored unsealed, are read as before.
- **Calls:** `api2.cursor.sh` Connect RPCs (`GetCurrentPeriodUsage`,
  `GetPlanInfo`, `GetCreditGrantsBalance`, `GetSandUsageStatus` — Grok
  Bot weekly allowance; optional — skipped when the RPC host is
  unreachable, never delays the card); the dashboard's
  usage-events CSV export (for spend). `GetCreditGrantsBalance` cents
  fields may be strings or numbers. A plan name missing from
  `GetPlanInfo` falls back to `GET cursor.com/api/auth/stripe`
  (`membershipType`, same `WorkosCursorSessionToken` web cookie). When
  the RPC host is unreachable or hides `planUsage` (Enterprise/team),
  `cursor.com/api/usage-summary` (web session cookie) supplies the same
  plan figures; the pre-2025 request-count endpoint
  `cursor.com/api/usage` is the last resort and only counts when it
  reports a real quota.
- **Shows:** on legacy Grok Build plans (Hobby, Pro, Pro+, Ultra, Teams)
  the two monthly pools, **First-party Models** and **Other Models**; a
  **Credits** progress row when the account has promo grants
  (`totalCents` vs remaining); a **Bonus** text row behind Show more
  when `planUsage.bonusSpend` is reported — free provider-sponsored
  usage, with the pool estimate (derived from `totalPercentUsed`) as
  context when it is sane; a **Grok Bot** bar (weekly percent used +
  reset) after Other Models on accounts with an included Grok Bot
  allowance — hidden for pooled-enterprise / no-allowance accounts;
  Total usage text on bucket-era personal plans; per-day spend from the
  usage export, marked "estimated" because the export aggregates
  requests.

**How the two combine**

- Rows from the Grok account come first; a row both sources report
  under the same name is shown once, from the Grok account.
- The plan label is the Grok plan. A paid desktop plan on a separate
  account is appended ("SuperGrok + Pro"); a free one is not.
- When the desktop plan is the free one and a Grok account carries the
  card, an untouched **First-party Models** or **Other Models** pool is
  left off: that is not where a subscriber's usage is counted. Used
  pools, paid plans, and desktop-only PCs always show them.
- Each source keeps its own refresh, cache and last-good data. If one
  cannot refresh, its rows show the last good numbers and the card is
  marked outdated; if it has never worked, the other source carries the
  card alone.
- Spend from the CLI logs and from the desktop usage export is added
  together on the card and in Total Spend.
- One switch in Customize turns the whole card, and both sources' network
  calls, on or off. A saved Cursor card (position, row order, hidden
  rows, stars, tray pin) carries over to the Grok card on first launch.
- **Accounts unified under The X Subscription** (Cursor, X and Grok
  merged — the desktop app's `GetPlanInfo` says `isMerged`): the desktop
  source reports the one weekly pool as **Weekly**
  (`planUsage.totalPercentUsed`), prepaid **Credits**
  (`GetComplatCreditBalance.usdRemainingCents`, when any is left) and
  **On-demand** — this month's additional usage from
  `cursor.com/api/dashboard/v2/usage-status` (`monthlyUsage`), against
  its limit when there is one, hidden when it is off or the limit is
  $0. It shows no First-party Models, Other Models or Grok Bot rows:
  those all draw from the same pool. Next to a Grok sign-in the pool
  bar appears once, the plan is the unified plan's name, and On-demand
  replaces the Grok side's cap badge. These shapes and rules follow
  upstream OpenUsage (robinebers/openusage#1693); Pane itself has only
  been run against separate Grok and Grok Build accounts so far.

## Devin (Devin CLI)

- **Reads:** `%APPDATA%\devin\credentials.toml`;
  `%APPDATA%\devin\cli\sessions.db` and the Devin Desktop (Devin Next)
  store `%APPDATA%\devin\cli-next\sessions.db` (both read live,
  read-only — the WAL is followed in place, never copied to Temp) for
  local spend.
- **Calls:** Devin's `GetUserStatus` RPC.
- **Shows:** weekly/daily quota, extra balance, plan; local spend from
  Devin CLI and Devin Next sessions (cloud Devin sessions bill ACUs and
  keep no local logs, so they can't be priced). Effort tails
  (`claude-fable-5-2-xhigh`) price at the base model's rates; Fable 5.2
  uses the same built-in Anthropic card as the Claude card. Gemini 4
  Argon and Carbon price at Google's rates: $2 in / $10 out / $0.10
  cache read through Nov 30, 2026 (Pacific time), then $4 / $20 / $0.20.
  Cognition's own models use built-in cards: SWE-1.6 / SWE-1.7 / Penguin
  $0.50 / $2.50 / $0.20 (Lightning $2.50 / $12.50 / $1.00); SWE-2 and
  SWE-2 Flash are free ($0.00, no ⚠); SWE-2 Max Lightning $1 / $5 /
  $0.10 cache read at its promo rate. Devin's `-fast` mode on these
  models bills at the same card, not a 2× fast tier. SWE-2.1 comes
  from Pane's price feed, following Devin's published schedule: free
  through Dec 8, 2026 (Pacific time), $0.50 / $2.50 / $0.05 cache read
  through Jan 30, 2027, then $2 / $10 / $0.20. SWE-2.1 Ultrafast
  (logged as `swe-2-1-…-lightning`) is $5 / $25 / $0.50 cache read and
  is never part of that offer. The free window is Devin's self-serve
  offer; Pane cannot tell an enterprise plan apart, so enterprise users
  see the free estimate during it even though Devin charges them.

## Droid (Factory)

- **Reads:** `%USERPROFILE%\.factory\auth.v2.keyring` (or
  `auth.v2.file` + `auth.v2.key` when the keyring is off) — CLI login
  only, no API-key option. The file is one line of `iv:tag:ciphertext`
  AES-256-GCM; the key lives in the Windows Credential Manager entry
  `Factory CLI/auth-encryption-key`. Decrypted in memory only. The
  access token lasts ~24 h; when it's expired (or about to be) Pane
  renews the login itself — see Calls — but only while no `droid`
  process runs and no fresh `auth.v2.write.lock` is held, since the
  refresh token rotates on use and a running CLI still holds the old
  pair. If a refresh can't safely land, the card quietly keeps the last
  good numbers (no Outdated badge) for up to 24 h, then shows the "open
  Droid" message; the numbers update the next time Droid is opened.
- **Calls:** `api.factory.ai` `/api/billing/limits` (and
  `/api/app/auth/me` for the plan name; the legacy
  `/api/organization/subscription/usage` when the account isn't on
  token rate limits). Expired logins are renewed via WorkOS
  (`api.workos.com/user_management/authenticate`, the same refresh-token
  grant the CLI runs, with the client id from the token's own JWT claim);
  the new pair is re-encrypted and written back into the same auth file
  under a `.pane-bak` backup — again only when Droid isn't running.
- **Shows:** Session/Weekly/Monthly windows (Core pool rows only when
  they carry usage), extra-usage balance, plan tier.
- **Spend:** reads per-session token totals from
  `~/.factory/sessions/<cwd>/<session>.settings.json` — read-only —
  split evenly across the session's replies by time. Dollars are an
  API-equivalent estimate, not a Factory charge (factoryCredits are
  not converted).

## MiniMax

- **Reads:** the MiniMax Code (mcode) CLI's OAuth sign-in at
  `%USERPROFILE%\.minimax\auth\prod\<en|cn>\mcode-public\auth.json` —
  read-only, never refreshed or written (mcode owns that file under its
  own lock/generation scheme); the `com.minimax.mcode.oauth.prod.*`
  record with the latest expiry is used (expired and unrelated records
  are skipped), and only while its `expiresAtMs` is still in the
  future. The account id comes from
  `%USERPROFILE%\.minimax\cli-auth\prod\<en|cn>\account-identity.json`
  (`realUserID`). Without a usable mcode login: pasted key (Settings),
  `MINIMAX_API_KEY`, or
  `%USERPROFILE%\.minimax\config.yaml` (exactly
  `provider.minimax.options.apiKey` — a same-named key under another
  provider's section is never used).
- **When MiniMax Code access expires:** without a fallback key, Pane keeps
  the last verified readings for that login, even across restarts. Each
  affected row shows **Outdated** and the original update time. Pane does
  not guess a reset, project usage, or send alerts from those readings.
  Extra plans keep refreshing independently. Once MiniMax Code renews
  access, the next successful refresh replaces the old values. Sign-out
  or a different login invalidates the old readings. If Pane can't verify
  the source (including snapshots from older versions), it waits for a
  fresh reading instead. Open `mcode` and run `/status` to check the login.
- **Local spend:** from
  `%USERPROFILE%\.minimax\sqlite.db` (the Agent CLI's per-turn
  token_usage table, frozen July 2026 but still read for its history)
  plus mcode's `%USERPROFILE%\.minimax\v2\sqlite\runtime-state.sqlite`
  (`local_runtime_token_usage`, model joined from the turn's assistant
  `context_usage_telemetry`). Usage billed by MiniMax's own API in other apps counts on this
  card too, wherever it was run: Claude Code sessions pointed at
  MiniMax's Anthropic-compatible endpoint (`MiniMax-…` models in
  `~\.claude\projects\`), pi / oh-my-pi / Step Code rows with a
  `minimax*` provider, DeepSeek-app and Hermes rows on a MiniMax route.
  Those rows leave the app's card, so nothing is counted twice — and
  only while the MiniMax card is switched on; with it off they stay on
  the app's card, so a hidden card never swallows spend. Where a log
  names the provider (pi, DeepSeek Harness, Hermes), the name decides:
  a row counts when the provider is `minimax*`, never because of its
  model name. Hermes also records the base URL, which wins: MiniMax's
  own hosts (`minimax.io`, `minimaxi.com`) count, any other host — a
  pasted AihubMix URL, another gateway — does not. Claude Code logs
  name no provider or endpoint, so there the model's spelling decides:
  `MiniMax-…`, the vendor's own spelling, is taken to be MiniMax's API
  (a best guess — a gateway that serves the model under that exact name
  is indistinguishable), while resellers' own slugs (`minimax-m4` on
  AihubMix, `minimax/…` on OpenRouter) stay with the gateway or the
  app. OpenCode rows stay on the OpenCode card.
- **Calls:** via the mcode login — `agent.minimax.io` matrix POST
  `user/get_user_extra_info` with mcode's request signing
  (`yy`/`x-timestamp`/`x-signature`; required — without a default
  workspace's `op_group_id` the OAuth path fails over to the key), then
  `platform.minimax.io/v1/api/openplatform/coding_plan/remains` with the
  workspace's `X-Group-Id`; the matrix `commerce/get_membership_info`
  POST runs only when the workspace lookup didn't yield a plan tier
  (CN hosts: `agent.minimaxi.com` / `www.minimaxi.com`); via a key —
  `api.minimax.io/v1/token_plan/remains` (+ regional fallbacks).
- **Shows:** 5 Hours + Weekly plan windows and the Video allowance row —
  the same three bars mcode's Usage screen draws; the plan tier verbatim
  (e.g. "Ultra Plan") on the mcode login. The last tier the login
  reported is remembered in `minimax-plan.json` so the chip survives the
  OAuth token lapsing while mcode isn't running — scoped to the mcode
  account id, refreshed while mcode keeps confirming it (the 30-day TTL
  only bites after a month without an mcode login), and dropped when the
  MiniMax key is changed or cleared — though not on re-saving an
  unchanged key — so a pasted key never inherits another account's tier;
  a key with no remembered tier still shows "Coding Plan". Today / Yesterday / 30-day spend with per-model
  breakdown (the CLI's own cost_usd is preferred; catalog
  pricing otherwise).
- **More plans:** the MiniMax field in Settings → API keys takes every
  key. A key saved while the card already has anything at all (a live
  mcode sign-in, a key from Settings, the environment or the CLI
  config, or a saved plan) is tracked as an extra plan; a key saved
  while it has nothing becomes the card's main key, as before, and
  saving the field empty still clears that key. While an mcode sign-in is live it feeds
  the card's own rows, so any key can be added as a plan — including
  one that is also saved or exported as the fallback key (it stops
  being the fallback); with no sign-in, re-saving the key that feeds
  the card's rows just saves it again. Extra plans are listed under the field (rename inline, Remove;
  unnamed ones are "Account 2", "Account 3", …). Every plan shows on
  the one MiniMax card: the signed-in plan's rows keep their names, and
  each extra plan adds its own rows with its name after the row name —
  "5 Hours · Account 2", "Weekly · Account 2", "Video · Account 2".
  Each row is a normal row: it can be hidden, moved to Show more,
  starred and pinned to the tray. Alerts judge each plan separately, on
  its own freshness, so one plan's failing key never mutes another
  plan's alerts. An extra plan is read with only its saved key — never
  the mcode login, its remembered tier, the main key or an environment
  key — against the same key endpoints (`api.minimax.io` /
  `api.minimaxi.com` `…/token_plan/remains`). The card keeps the main
  plan's chip, if any. When only extra plans are available, the card
  shows their rows without a plan chip. Spend rows and the trend are
  one set for the card: logs do not say which key a request used. A plan
  whose key fails keeps its last good numbers and the card is marked
  Outdated, with the plan named in the note; with nothing cached it shows one
  row instead, "Plan · <name>" — "Key not accepted" or "Can't
  refresh". One key never feeds two sets of rows: a key saved as a plan
  always shows as that plan, under its named rows, and the card's own
  rows never use it — a failing or lapsed sign-in does not fall back to
  it, and with nothing else to read the card shows the plans alone.
  Saving such a key again is refused, and adding the current fallback
  key as a plan drops the card's cached own rows. Switching the MiniMax card off
  stops the requests for every plan. Keys are stored in
  `%APPDATA%\Pane\minimax-accounts.json`, written owner-only; Settings
  lists names only. Up to 20 extra plans. Plan names cannot contain
  `·`, `|` or `::` (replaced on save). Removing a plan drops its rows,
  their saved settings and its cached data.

## OpenRouter

- **Reads:** pasted key, `OPENROUTER_API_KEY`, or the key OpenCode stores.
- **Calls:** `openrouter.ai/api/v1/credits` and `/key`.
- **Shows:** balance, credits meter, key limit.

## Z.ai (GLM Coding Plan)

- **Reads:** pasted key (Settings → **Z.ai / GLM**), `ZAI_API_KEY` /
  `GLM_API_KEY`, or the Z.ai CLI's key file. A GLM Coding Plan key from
  `open.bigmodel.cn` works here too — no CLI login needed.
- **Calls:** `api.z.ai` then `open.bigmodel.cn` quota + subscription
  endpoints. Success on either site wins. A 401, 5xx, or unreachable
  first site falls through; if every site fails, a 429 is preferred
  over a later 5xx/parse or sibling 401 so cooldown still sees the
  rate limit.
- **Shows:** Session/Weekly, monthly Web Searches quota, plan.

## Antigravity

- **Unified CLI sign-in:** when Windows Credential Manager has the
  `gemini:antigravity-unified` entry, Pane runs the standard Windows
  installation (`%LOCALAPPDATA%\agy\bin\agy.exe usage --json`). The CLI
  handles authentication. Pane uses the entry's modification time to
  detect sign-in changes, not its token or email. It takes only the
  quota buckets from the report, not a plan name or rows from a possibly
  different IDE account. CLI auto-update is disabled only for this
  command. If Pane's outbound proxy is enabled, this command inherits
  Pane's HTTP, HTTPS or SOCKS5 proxy setting without changing your shell.
  Automatic refreshes can reuse a result for up to three
  minutes; manual refresh, a quota reset or a login change bypasses it.
  Switching accounts clears the old alert history so the new account's
  first reading cannot trigger a false reset notification.
- **Older sign-ins and IDE-only setups:** Pane reads the running IDE's
  local language server (loopback), or uses the `gemini:antigravity`
  sign-in in Windows Credential Manager.
- **Legacy calls:** the local language-server RPC when the IDE runs (an answer
  missing any of the four windows is topped up from Cloud Code);
  otherwise Google's Cloud Code quota API with Google's own token
  refresh — `daily-cloudcode-pa.googleapis.com` first (the host agy's
  own /usage reads; it only serves the Gemini group to the `…/cli/…`
  User-Agent agy sends), then `cloudcode-pa.googleapis.com` only to fill
  Claude/GPT windows daily lacked — prod's Gemini group is a different
  pool, so Gemini rows come from daily or not at all.
  Answers merge per bucket, first host wins.
- **Reading the bars:** `Session` and `Weekly` are the Gemini five-hour
  and weekly windows. `Claude` and `Claude Weekly` are the five-hour
  and weekly windows shared by Claude and GPT. The IDE's language server
  can also report `Argon Weekly`. A missing plan name is normal on unified login.
- **After signing in again:** run `agy usage` and click **Refresh** in
  Pane. Compare the CLI's remaining percentages with the card in
  **left** mode. An unused five-hour window can say **Not started**.
- **Spend:** reads per-generation token counts from the conversation
  databases under `~/.gemini/antigravity*/conversations/*.db` — strictly
  read-only (the .pb transcripts carry no token data). Dollars are a
  catalog-rate estimate, not a charge.

## DeepSeek / Kimi API / ElevenLabs key providers

- **Reads:** pasted key or env var only (`DEEPSEEK_API_KEY`,
  `MOONSHOT_API_KEY`/`KIMI_API_KEY`, `ELEVENLABS_API_KEY`).
  The Customize toggle and Settings field are labeled **Kimi API**;
  the internal id is still `moonshot`.
- **Calls:** `api.deepseek.com/user/balance`;
  `api.moonshot.ai|cn/v1/users/me/balance`;
  `api.elevenlabs.io/v1/user/subscription`.
- **Shows:** balances / character quota with reset pacing; Kimi API and
  DeepSeek add a "Credits used" percent bar metered against the highest
  balance Pane has seen locally (top-ups raise it; feeds the Almost Out
  notification). Saving a key in Settings turns that provider on if
  Customize had it off.
- **DeepSeek local spend:** sessions of the DeepSeek Harness desktop
  app are read from `~/.dsh/sessions/**` (`DSH_HOME` relocates the
  home) — `session*.jsonl.zstd` (zstd-framed JSONL, possibly several
  concatenated frames; a frame still being written stops the decode
  early and is retried next scan) or plain `session*.jsonl`. Each
  assistant turn bills the route its request logged — but every route
  lands on the DeepSeek card: `deepseek-*` providers (account sign-in
  and API key alike) price at DeepSeek's official platform rates,
  `aihubmix` routes price at the gateway's own card, and other billing
  providers are priced by their logged model — tokens counted unpriced
  when no source knows them, never skipped. The one route that leaves
  the card is MiniMax's own API (a `minimax*` provider): those turns
  count on the MiniMax card while that card is switched on. With no pasted key, a machine that has Harness sessions
  still gets a DeepSeek card — plan chip "Harness" — whose only section
  is that local spend.

## StepFun

- **Reads:** pasted key or env var (`STEPFUN_API_KEY`,
  `STEP_API_KEY`), or — when neither is set — the API key Step Code
  (StepFun's official CLI) stores for its `platform_*` profiles, tried
  in order at `%STEP_CODING_AGENT_DIR%\auth.json`,
  `~\.stepcode\agent\auth.json`, and `~\.stepcode\auth.json`
  (`step_plan*` profiles hold an OAuth token the accounts endpoint
  can't use, so those are ignored).
- **Calls:** `api.stepfun.ai/v1/accounts` then `api.stepfun.com` on a
  401/403/429/5xx or transport error (CN keys live on the mirror host).
  If both reject the key it may
  be a Step Plan key — `/step_plan/v1/models` is probed on both hosts
  and a 200 proves the key is real.
- **Shows:** a Prepaid/Postpaid plan chip with Balance (and Vouchers
  when any are held) plus a "Credits used" percent bar metered against
  the highest balance Pane has seen locally. When the whole balance is
  vouchers, only the Balance row shows (no duplicate Vouchers row).
  .ai accounts display in USD; .com accounts bill in CNY and display
  in ¥. Usage Trend and Today / Yesterday / Last 30 Days spend rows
  stay on the card even in a month with no local StepFun usage (the
  trend draws as a flat line until usage is logged). A
  Step Plan subscription can't be detected over the API —
  `/step_plan/v1/models` answers 200 for any valid key, subscribed or
  not — and StepFun's API has no plan-quota endpoint, so a plan-only
  key (one the wallet endpoints reject) shows a "Plan Credits" text
  estimate of this month's Credits from local logs (USD spend × 7,
  since 1M Credit = ¥1 at model list price). The estimate only counts
  rows whose logged provider names an identified plan route —
  `stepfun-step-plan` / `stepfun-ai-step-plan` in pi, oh-my-pi, Step
  Code or OpenCode logs. `step`/`stepfun*`/`stepfun-ai` providers are
  vendor and pay-as-you-go routes — they don't say which plan paid —
  and a `step-*` model name on another provider is a guess at most, so
  neither feeds the estimate. Step models used *through other apps* (a
  `step-*` slug in Claude, Codex or OpenCode history) still count on
  those apps' own cards; only the explicitly plan-tagged OpenCode rows
  also join the estimate.
  Step models here price at the models.dev catalog, falling back to
  baked StepFun list prices (`step-5-preview` from Artificial
  Analysis — $1.00 in / $2.70 out / $0.05 cache hit — because StepFun's
  own price pages omit it). Token-billed `stepaudio-*` chat models
  price the same way; models with no public token rate —
  `step-router-v1`, per-image `step-image-edit-2`, character-billed TTS
  and hour-billed ASR — stay unpriced ⚠ rather than guess. Local spend
  on this card comes from
  Step Code — StepFun's own CLI (`~\.stepcode\agent\sessions`,
  `STEP_CODING_AGENT_SESSION_DIR`/`STEP_CODING_AGENT_DIR` overrides):
  it's a pi fork, and since Step Code *is* the StepFun app every
  billing route its sessions drove lands here — `step`/`stepfun*`
  providers, `aihubmix`, and any BYOK route alike. Ordinary pi and
  oh-my-pi sessions (`~\.pi\agent\sessions`, `~\.omp\agent\sessions`)
  land on the card of the account each message billed; rows with a
  `step`/`stepfun*` provider, or a `step-*`/`stepaudio-*` model on an
  unrecognized provider, land on this card — and only the identified
  `stepfun*-step-plan` rows count toward the Plan Credits estimate.

## Kimi Code

- **Reads:** `%USERPROFILE%\.kimi-code\credentials\kimi-code.json` (honors
  `KIMI_CODE_HOME`; falls back to `~\.kimi\credentials\kimi-code.json`).
  That is the official CLI's OAuth login. Refresh tokens rotate on use
  and are written back beside the CLI's file, like Claude/Codex — but
  the `*.pane-bak` backup made first is deleted again once the
  refreshed file is safely in place. **No CLI?** Paste your Kimi For Coding plan key in
  Settings → API keys → **Kimi Code** (stored in `%APPDATA%\Pane\kimi.json`,
  no env var is read). The login is used when both exist; the key is the
  fallback (issue #173). This is the plan key, not the platform.kimi.ai
  wallet key — that one goes in the **Kimi API** field.
- **Calls:** `api.kimi.com/coding/v1/usages` (Session + Weekly request
  windows, sent the OAuth token or the pasted plan key as Bearer);
  `api.kimi.com/coding/v1/me` (plan name — login (OAuth) token only,
  requested alongside usages with a 4 s cap; the pasted plan key never
  calls it); `auth.kimi.com/api/oauth/token` (refresh, login only); and,
  when a Moonshot/Kimi API key is saved,
  `api.moonshot.ai|cn/v1/users/me/balance`
  for the API bar. This is the Kimi Code *subscription* plus the
  pay-as-you-go wallet on the same card.
- **Shows:** Session (5-hour) and Weekly bars with reset pacing, plus the
  plan name from `/me`'s `user_level_name`, shown verbatim — Kimi's own
  pricing-page names at
  [kimi.ai/membership/pricing](https://www.kimi.ai/membership/pricing):
  Moderato ($19), Allegretto ($39), Allegro ($99), Vivace ($199).

  Fallback when `/me` is unavailable and usages still carries
  `user.membership.level` (Kimi dropped that field from usages in
  Sep 2026):

  | API `user.membership.level` | Card name |
  |---|---|
  | `LEVEL_STANDARD` / `LEVEL_MODERATO` | Moderato |
  | `LEVEL_INTERMEDIATE` | Allegretto |
  | `LEVEL_ADVANCED` | Allegro |
  | `LEVEL_PREMIUM` | Vivace |

  Older codes still map if the API sends them (`LEVEL_FREE` /
  `LEVEL_BASIC` → Adagio, `LEVEL_ANDANTE` → Andante). Weekly request
  caps 1024 / 2048 / 7168 are a fallback only, when the API omits the
  level. Kimi's new plans (Go, Plus, Pro, Max, Ultra) show by the name
  the account API sends; legacy subscribers keep their old names, and
  the new plans carry no Weekly limit, so that row simply doesn't
  appear.
  Those two windows are the same clocks as Kimi's website "5-hour Code"
  and "7-day Code" rows; the coding usage API currently reports remaining
  as whole percents (`limit`/`remaining` of 100), so usage under 1% can
  still show as 0% in Pane. The website's **Total usage** bar is a
  separate monthly membership credit pool (Kimi chat + Code) and is not
  on this card. The **API** bar (credits used vs the highest balance Pane
  has seen) only appears when a Moonshot/Kimi API key is saved — plan-only
  installs never get a third quota row. Balance/Vouchers sit behind
  Show more on that bar. Local spend from
  `~\.kimi-code\sessions\**\wire.jsonl` (one usage.record per turn),
  priced at [Moonshot's API rates](https://platform.kimi.ai/docs/pricing/chat)
  per million tokens (input/output/cache hit): K3.2 Flash $0.30/$1.20/$0.006,
  K3.1 Pro $2/$10/$0.20,
  K3.1 Pro Highspeed $4/$20/$0.20; K3 $3/$15/$0.30 cache;
  K2.7 Code $0.95/$4/$0.19, HighSpeed 2×; K2.6 $0.95/$4/$0.16;
  K2.5 $0.60/$3/$0.10; V1 8k/32k/128k at $0.20/$2, $1/$3, $2/$5.
  The pricing feed maps `kimi-code/k3.2-flash` and `k3.2-flash` to
  `kimi-k3.2-flash` and estimates `Kimi Preview Beta/kimi-1218-preview`
  at the same rates. Flash cache writes cost $0.30/MTok for the default
  five minutes or $0.60/MTok for one hour. Kimi Code logs without a TTL
  use five minutes. These are usage estimates, not subscription charges.
  Plan logs name K3.1 Pro `k3.1-pro` / `kimi-code/k3.1-pro`, K3 `k3` /
  `kimi-code/k3` and K2.7 Code `kimi-for-coding`; those map to the same
  cards as `kimi-k3.1-pro`, `kimi-k3` and `kimi-k2.7-code`.
  Codex (and Claude) sessions that log `kimi-oauth/…` or `moonshot-ai/…`
  via a router keep those spend rows on the Codex/Claude card — Moonshot
  billed them, but the usage happened inside that app.
  The leftover Kimi API (Moonshot) card is hidden while this card is
  connected. Switching **Kimi API** off in Customize still skips the
  wallet fetch (no API bar, no `api.moonshot.ai|cn` call).

## Hermes (Nous Research desktop)

- **Reads:** the Hermes desktop app's local ledger
  (`%LOCALAPPDATA%\hermes\state.db` — read live, read-only;
  `session_model_usage` table — model,
  billing route, token buckets, and the app's own cost per session).
  Detected when that file exists; no API key.
- **Calls:** nothing. Pane reads the ledger locally. It uses a positive
  cost from the ledger (actual preferred over estimated); otherwise,
  Pane prices the tokens from its catalog.
- **Shows:** a card with the two most recent user-selected models, their
  billing backends (AihubMix, MiniMax, a custom URL, …), and session count.
  Hermes's internal title/approval tasks still count toward real usage but
  do not replace that model summary. Today / Yesterday / Last 30 Days spend
  (with a per-model breakdown on hover) sits behind Show more. Billing
  routes land on this card — OpenRouter, AihubMix, a custom
  OpenAI-compatible URL; the route only scopes the price — except
  MiniMax's own API, whose rows count on the MiniMax card while it is
  switched on. The base URL takes precedence: a MiniMax host counts,
  another host does not, and only without a URL does a `minimax*`
  provider count. Scoped AihubMix pricing covers HY4 Preview, Qwen3.8
  Flash, and the dated Qwen3.8-Max-0902 spellings without leaking those
  gateway rates to other routes.

## Ollama

- **Reads:** nothing.
- **Calls:** your own PC only — `127.0.0.1:11434` (`/api/version`,
  `/api/tags`, `/api/ps`).
- **Shows:** installed models, loaded models.

## Codebuff

- **Reads:** `%USERPROFILE%\.config\manicode\credentials.json` (the
  `codebuff login` file) or a pasted key.
- **Calls:** `codebuff.com/api/v1/usage` + `/api/user/subscription`.
- **Shows:** credits, weekly limit, plan.

## Kilo

- **Reads:** `%USERPROFILE%\.local\share\kilo\auth.json` or a pasted key.
- **Calls:** `app.kilo.ai/api/trpc/user.getCreditBlocks,kiloPass.getState`.
- **Shows:** credit blocks, Kilo Pass window, tier.

## AihubMix

- **Reads:** pasted key (Settings), `AIHUBMIX_API_KEY`, or the `aihubmix`
  key OpenCode stores locally — the `credential` table on OpenCode 2,
  `auth.json` before it (AihubMix is typically used through OpenCode as
  an OpenAI-compatible gateway).
- **Calls:** `aihubmix.com/v1/dashboard/billing/subscription` (spending
  limit) and `/usage` (month-to-date usage).
- **Shows:** usage metered against your account's spending limit, plan.
  Spend on this card comes from pi / oh-my-pi session rows carrying
  `provider: "aihubmix"` — the billed account's own traffic. AihubMix
  traffic inside *other* apps counts on those apps' cards instead:
  requests routed through OpenCode appear in the OpenCode card and the
  Total Spend donut like any other OpenCode model, and Claude Code
  sessions pointed at AihubMix's Anthropic-compatible endpoint
  (qwen/deepseek/gemini/hy4 models in `~\.claude\projects\` logs) stay
  on the Claude card — priced at AihubMix's card either way. That
  includes AihubMix's `coding-qwen4-max-preview` Token Plan model,
  priced at AihubMix's published card ($0.353 in / $1.059 out / $0.0441
  cache read / $0.4412 cache write); AihubMix logs those replies as
  `qwen4-max-preview`, so Pane prices them by the requested model.
  Claude Code logs don't record which gateway served a request, so
  that gateway pricing is a best guess: qwen rows are assumed to come
  via AihubMix (sessions run through Alibaba's own Anthropic-compatible
  proxy price the same way), and so are DeepSeek, Gemini and Hy4 rows.
  The rows never leave the Claude
  card on a guess; only the price follows the probable route.
- **New models:** when a row AihubMix billed uses a model no other
  source can price, Pane prices it from AihubMix's own public price
  list (`aihubmix.com/api/v1/models`, fetched without a key, about once
  a day and only on PCs that use AihubMix). This applies to pi /
  oh-my-pi, Hermes and DeepSeek Harness rows on the `aihubmix` route,
  and to Claude Code rows whose model nothing else knows — those are
  named `aihubmix/<model>` in the breakdown so the price source shows.
  Claude-named models are left out of that, because Claude Code's logs
  can't tell a native Anthropic session from a gateway one.
  Prices Pane already has are never replaced by this list, and
  image / video / embedding models are not priced from it.

## One/New API

- **Reads:** nested `%APPDATA%\Pane\onenewapi.json` (versioned
  `{ version, sites: [{ id, name, baseUrl, displayUnit, keys }] }`) — **not**
  `config.json`, and not the single-key `set_api_key` Settings list.
  Written atomically and stored owner-only (Windows protected DACL /
  Unix `0600`), not inherited from a permissive parent. Settings
  manages a hierarchy of sites and keys; pasted secrets never
  come back out of the UI after save.
- **Discovery:** `GET {origin}/api/status` with no API key, no redirects,
  and a bounded JSON body — only when creating a site or changing its
  base URL. Accepts branding-agnostic OneAPI / NewAPI payloads whose
  `success` is `true` and whose `data.version` or `data.system_name` is
  a non-empty string. Display unit (`USD` / `CNY` / tokens) is not
  required. Custom branding text is not required. HTTP 404 or a
  structural mismatch is shown as not a compatible OneAPI / NewAPI
  panel, not as a raw HTTP status.
- **Calls (per enabled key):** `GET {origin}/v1/dashboard/billing/subscription`
  and `GET {origin}/v1/dashboard/billing/usage` with
  `Authorization: Bearer <that key>` and **no date query parameters**.
  Do not call `/api/usage/token` or `/api/log/token`.
- **HTTP:** `https://` for any valid host. Plain `http://` is limited to
  IPv4 private/loopback/link-local addresses and IPv6
  loopback/unique-local/link-local addresses. Every HTTP hostname,
  including `localhost` and `*.local`, is rejected without DNS resolution.
- **Shows:** one dashboard/tray card per key, id `onenewapi@<key-id>`,
  titled `<site name> · <key label>`. Usage `{used} of {limit}` using the
  site's display unit from `/api/status` (`USD` → `$`, `CNY` → `¥`,
  tokens as integer counts, OneAPI `display_in_currency: false` as
  tokens). `total_usage` is always cents-style (`/ 100`) in every mode,
  matching NewAPI/OneAPI's OpenAI-compatible billing handlers. Plus an
  Expiry row when `access_until` is a positive timestamp. Empty sites
  produce no card and spawn no billing requests. Sentinel `>= 100000000`
  on `hard_limit_usd` / `system_hard_limit_usd` means unlimited: the
  card shows Used (including `$0.00` / `¥0.00` / `0` when usage is
  missing) instead of a fake percent bar. Display unit is stored on the
  site at fingerprint time; existing sites missing it get one
  unauthenticated status backfill.
- **AihubMix** stays its own family; an `aihubmix.com` origin may also
  be added here as a manual site — both cards can coexist and are not
  folded into Total Spend.
- **Shared quota:** some panels return the same user-level numbers for
  every key of one account. Pane shows each key's response independently
  and does not sum or dedupe equal values.
- **Accuracy:** OneAPI's `DisplayTokenStatEnabled=false` can hide
  token-level stats so the panel reports user-level quota instead; treat
  the card as what that credential observed. Pane does not call native
  `/api/usage/token` or `/api/log/token` to compensate.
- **Telemetry:** family `onenewapi` at most once per refresh. Site ids,
  key ids, origins, labels, and configured key counts never leave the
  machine.
- **Local HTTP:** each key is `GET /v1/usage/onenewapi@<key-id>`. The
  JSON is `providerId`, `displayName`, `plan`, `lines`, `fetchedAt` —
  no dashboard URL, origin, or secrets.

## Qwen Code (Alibaba Coding Plan / QwenCloud Token Plan)

- **Reads:** pasted key (Settings), `BAILIAN_TOKEN_PLAN_API_KEY` (the env
  var Qwen Code itself uses), or `DASHSCOPE_API_KEY`; local spend from
  the CLI's own per-request ledger
  (`%USERPROFILE%\.qwen\usage\token-usage-YYYY-MM.jsonl`).
- **Calls:** the Model Studio console's Coding Plan RPC
  (`modelstudio.console.alibabacloud.com/data/api.json`, China-console
  fallback) — the same call the Coding Plan page makes; Alibaba publishes
  no dedicated quota API (approach credited to CodexBar's notes).
- **Shows:** the plan's three request-counted windows — rolling 5-hour
  session, weekly, monthly — with resets and plan name. If the console
  RPC rejects the key, the card falls back to local request/token counts
  for today and the month. Spend rows and the donut slice come from the
  local ledger either way.
- **Token Plan:** when Qwen Code's own `~\.qwen\settings.json` points
  at QwenCloud's Token Plan (the active `model.baseUrl` contains
  `token-plan`; `providerMetadata.token-plan` counts only when no base
  URL is set), the Token Plan key (`BAILIAN_TOKEN_PLAN_API_KEY` /
  `QWENCLOUD_TOKEN_PLAN_API_KEY`, from the process or the settings'
  `env` block) is never sent to the Coding Plan console. Only a
  different key pasted into Pane is tried there, so a separate Coding
  Plan subscription keeps its quota card. Otherwise the card shows "Token Plan",
  request counts for today and the month from the local ledger, and a
  Dashboard link to QwenCloud's Token Plan Usage page. Pane makes no
  network call for it: the Token Plan key only serves inference and
  `/models`, and the plan's Credits quota is shown only on the
  logged-in QwenCloud website, which Pane does not touch.
  `qwen4-max-preview` / `qwen4.0-max-preview` (Token Plan only, no
  published per-token price) is priced as an estimate at AIHubMix's
  rate for the same model ($0.353 in / $1.059 out / $0.0441 cache read
  / $0.4412 cache write per million tokens).

---

Provider request formats were researched from two MIT-licensed macOS
projects: [robinebers/openusage](https://github.com/robinebers/openusage)
and [steipete/CodexBar](https://github.com/steipete/CodexBar) — both
credited in [LICENSE](../LICENSE).
## Sub2API

Add a site in Settings → Sub2API, then paste an API key created in that
site's console. Each site can have several keys; each key has its own card
with a stable `sub2api@<key-id>` identity. Empty sites remain in Settings.
Saving validates the address and input locally, so an unavailable site or
an unauthorized key can still be saved and corrected later.

Pane stores keys in `%APPDATA%\Pane\sub2api.json`, a versioned document
written atomically with an owner-only Windows DACL (Unix `0600`). Damaged
or unreadable storage is reported rather than replaced with an empty file.
Saved keys and key fragments are never returned to Settings. The only
remote request is `GET <site>/v1/usage` with that key as a Bearer token;
there is no status probe, dashboard JWT, billing fallback, model request,
or remote icon download. Requests use Pane's proxy and timeout settings,
a bounded response body and concurrency, and never follow redirects.

Addresses accept an HTTPS origin or an origin ending in `/v1`; HTTP is
limited to private, loopback, and link-local IP literals. Userinfo, query
strings, fragments, and other paths are rejected. Names default to the
hostname and stable `Key N` labels. Duplicate normalized sites, keys within
a site, and nonempty labels within a site are rejected.

The response selects the card's mode on every refresh:

- **Key quota:** total USD allowance and configured 5h, 1d, 7d windows,
  including valid server reset times and a separate key expiry/status.
  Window-only keys work without a total quota. Actual amounts remain
  visible when usage exceeds the limit; bars stop at 100%.
- **Subscription:** plan and configured daily, weekly, monthly USD
  allowances, plus separate subscription expiry. Explicit unlimited
  subscriptions show Unlimited. Missing periods are not zero quotas.
- **Wallet:** actual balance, including zero and negative debt. No
  percentage is invented from a historical maximum.

Main information stays visible; expand the card for today's and total
requests, tokens, and **actual_cost**. Missing or invalid fields display
Unknown; `cost` never substitutes for actual cost. Subscription allowances
belong to the group subscription and wallet balances to the account,
whereas usage summaries describe the current key. Equal values across
keys remain separate and are never added, deduplicated, or included in
Total Spend. No reset time is inferred from calendar boundaries, window
starts, expiry, or usage statistics.

Legacy responses without `mode` can use explicit quota, subscription, or
wallet structure. Ambiguous structures or a lone `remaining` show Unknown
type and a readable remaining amount when available, without guessing a
currency. An unknown explicit mode does not invoke legacy detection.
Unrecognizable responses show a safe error. First refresh failures show
an error card; subsequent failures retain the same key/context's last
successful snapshot with a stale warning. Partial successful responses do
not copy missing fields from older data. Expired or exhausted keys can
still refresh.

Rename sites or keys without losing card identity, ordering or pins. Leave
the edited key blank to keep its secret. Rotating a key clears its old
usage; changing a site's address requires confirmation for the affected
keys and clears their usage. Delete a key to remove its cached data and
preferences, or delete a site to remove all its keys. Deleting the last
key keeps the empty site. Family and per-key enable switches are separate;
disabling the family preserves each key's choice. The first configured key
enables the family; subsequent additions respect a disabled family.

The tray automatically selects the valid allowance with the highest used
percentage, with ties resolved in the standard order listed above. Its
tooltip names that allowance. Wallets show balance text, without a low
balance alert. Existing quota notification settings apply independently
per key and allowance; stale, unknown, and disabled results produce no
new quota alerts. Dashboard links open the configured site root.

Sub2API adds no telemetry: its family, dynamic identities, site/key counts,
addresses, labels, values and raw errors are excluded. The local HTTP API
publishes only display data by snapshot ID, with current error/stale state;
it excludes origins, dashboard links, secrets and raw responses. See
[local-http-api.md](local-http-api.md).
