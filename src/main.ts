import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getVersion } from "@tauri-apps/api/app";
import { reconcileSub2ApiLayout, sub2ApiLiveLayout, sub2ApiOnDemand, sub2ApiPrimaryMetric, Sub2ApiSnapshotContexts, sub2ApiStatusDetails } from "./sub2api-display";
import { applyWidgetState, initWidget } from "./widget";
import { startSnowfall } from "./themes/snowfall";
import {
  applyStaticI18n,
  displayLinkLabel,
  displayMetricDetail,
  displayMetricLabel,
  localeTag,
  normalizeLocalePref,
  resolveLocale,
  setActiveLocale,
  setSystemLocale,
  t,
  type Locale,
  type LocalePref,
} from "./i18n";

// Injected by vite.config.ts at build time, e.g. "0707.1432".
declare const __BUILD_STAMP__: string;

// Official provider marks from the MIT-licensed macOS OpenUsage, rendered
// inline so CSS can recolor them like template icons.
import antigravityIcon from "./assets/providers/antigravity.svg?raw";
import claudeIcon from "./assets/providers/claude.svg?raw";
import codexIcon from "./assets/providers/codex.svg?raw";
import copilotIcon from "./assets/providers/copilot.svg?raw";
import devinIcon from "./assets/providers/devin.svg?raw";
import droidIcon from "./assets/providers/droid.svg?raw";
import grokIcon from "./assets/providers/grok.svg?raw";
import hermesIcon from "./assets/providers/hermes.svg?raw";
import kimiIcon from "./assets/providers/kimi.svg?raw";
import minimaxIcon from "./assets/providers/minimax.svg?raw";
import onenewapiIcon from "./assets/providers/onenewapi.svg?raw";
import stepfunIcon from "./assets/providers/stepfun.svg?raw";
import sub2apiIcon from "./assets/providers/sub2api.svg?raw";
import opencodeIcon from "./assets/providers/opencode.svg?raw";
import openrouterIcon from "./assets/providers/openrouter.svg?raw";
// Inlined as data URIs (not URLs) so the share-card SVG snapshot can
// embed them — rasterized SVG images can't load external resources.
// The bare ring suits the sidebar; the footer uses the full rounded
// app icon, which stays legible at tiny sizes.
import paneLogo from "./assets/pane-logo.png?inline";
import paneIcon from "./assets/pane-icon.png?inline";
import zaiIcon from "./assets/providers/zai.svg?raw";
// The repo's changelog ships inside the bundle, so the "What's new" dialog
// and the Settings changelog viewer read the exact file releases maintain.
import changelogRaw from "../CHANGELOG.md?raw";

const PROVIDER_ICONS: Record<string, string> = {
  antigravity: antigravityIcon,
  claude: claudeIcon,
  codex: codexIcon,
  copilot: copilotIcon,
  devin: devinIcon,
  droid: droidIcon,
  grok: grokIcon,
  hermes: hermesIcon,
  kimi: kimiIcon,
  minimax: minimaxIcon,
  onenewapi: onenewapiIcon,
  sub2api: sub2apiIcon,
  opencode: opencodeIcon,
  openrouter: openrouterIcon,
  stepfun: stepfunIcon,
  zai: zaiIcon,
};

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

interface Metric {
  label: string;
  kind: string; // "progress" | "share" | "text" | "action" | "resets"
  used_percent: number | null;
  detail: string | null;
  value: string | null;
  resets_at: number | null;
  period_ms: number | null;
  last_known_at?: number;
  /** Set when resets_at is an expiry — the value is lost, not renewed. */
  expires?: boolean;
}

/// One banked reset credit inside a "resets" row's detail JSON. `id` is
/// present only when the credit can be redeemed (Codex); Grok's are
/// read-only.
interface ResetCredit {
  id?: string;
  expires_at: number | null;
}

interface Snapshot {
  id: string;
  name: string;
  plan: string | null;
  status: string;
  error: string | null;
  metrics: Metric[];
  stale: boolean;
  warning: string | null;
  login_refresh_needed?: boolean;
  dashboard_url?: string | null;
}

interface ModelSpend {
  model: string;
  cost: number;
  tokens: number;
}

interface SpendWindow {
  cost: number;
  tokens: number;
  models: ModelSpend[];
}

interface ProviderSpend {
  id: string;
  name: string;
  today: SpendWindow;
  yesterday: SpendWindow;
  last30: SpendWindow;
  trend: number[];
  unpriced: number;
  unpriced_models: string[];
  month_cost: number;
  /// Part of the dollars comes from an aggregated export (the Grok Build
  /// desktop usage CSV), so the rows read as estimates.
  estimated?: boolean;
}

/// How to get each provider signed in again, for the ⚠ Outdated tooltip.
const RELOGIN_KEYS: Record<string, string> = {
  claude: "stale.relogin.claude",
  codex: "stale.relogin.codex",
  grok: "stale.relogin.grok",
  copilot: "stale.relogin.copilot",
  devin: "stale.relogin.devin",
  droid: "stale.relogin.droid",
  opencode: "stale.relogin.opencode",
  antigravity: "stale.relogin.antigravity",
  ollama: "stale.relogin.ollama",
  hermes: "stale.relogin.hermes",
  kimi: "stale.relogin.kimi",
};

/// The ⚠ Outdated tooltip: what went wrong, what fixes it, and the
/// reassurance that the visible numbers are the last good ones. Errors are
/// classified into sign-in / rate-limit / vendor-outage / connection
/// buckets so the fix is concrete instead of a bare HTTP code.
function staleHelp(s: Snapshot): string {
  const w = (s.warning ?? t("stale.lastFailed")).replace(/[.\s]+$/, "");
  const lw = w.toLowerCase();
  const relogin = RELOGIN_KEYS[s.id] ? t(RELOGIN_KEYS[s.id]) : t("stale.reloginDefault");
  let fix = t("stale.fixRetry");
  if (/run `|open the/.test(lw)) {
    // The provider's own message already says what to do.
    fix = t("stale.fixDone");
  } else if (/http 40[13]|invalid_grant|expired|no refresh token|sign[- ]?in|log ?in|credentials/.test(lw)) {
    fix = t("stale.fixRelogin", { how: relogin });
  } else if (/http 429|rate limit/.test(lw)) {
    fix = t("stale.fix429");
  } else if (/http 5\d\d/.test(lw)) {
    fix = t("stale.fix5xx");
  } else if (/error sending request|timed? ?out|connect|network|dns|proxy/.test(lw)) {
    fix = t("stale.fixNet");
  }
  return `${w}.\n${fix}\n${t("stale.tail")}`;
}

/// ⚠ shown when some events have no known model price — their tokens are
/// counted, but no dollars are guessed, so dollar totals under-report.
function unpricedWarn(sp: ProviderSpend | undefined): string {
  if (!sp || sp.unpriced <= 0) return "";
  const models = sp.unpriced_models.join(", ") || "unknown models";
  return `<span class="stale" title="${escapeHtml(
    t("unpriced.tip", { n: sp.unpriced, models }),
  )}">⚠</span>`;
}

type SpendTab = "today" | "yesterday" | "last30";

// Per-provider layout: which rows show, their order, which are tucked
// behind the caret ("On Demand"), and which are starred for the tray strip.
interface ProviderLayout {
  metricOrder: string[];
  onDemand: string[];
  hidden: string[];
  starred: string[];
  expanded: boolean;
  // One-shot: Bonus used to be a bar (always-visible). After the demotion
  // to a text row we tuck it once; later drags out of Show more stick.
  tuckedBonus?: boolean;
}

interface Layout {
  providerOrder: string[];
  providers: Record<string, ProviderLayout>;
}

export interface Config {
  refreshMinutes: number;
  disabled: string[];
  pinned: { provider: string; label: string } | null;
  trayProviders: string[];
  pacingAlways: boolean;
  notifyAlmostOut: boolean;
  notifyCuttingClose: boolean;
  notifyWillRunOut: boolean;
  notifyReset: boolean;
  spendTab: SpendTab;
  spendMetric: "cost" | "tokens" | "mtok";
  showUsed: boolean;
  resetExact: boolean;
  timeFormat: "auto" | "12" | "24";
  layout: Layout | null;
  appearance: "system" | "light" | "dark";
  density: "regular" | "compact";
  minimal: boolean;
  glassEffects: boolean;
  shortcut: string;
  proxy: { enabled: boolean; url: string };
  showTotalSpend: boolean;
  welcomeDismissed: boolean;
  lastSeenVersion: string;
  firstSeenMs: number;
  starPromptDone: boolean;
  starPromptDay: string;
  starPromptDayCount: number;
  starPromptLastMs: number;
  reduceAnimations: boolean;
  seasonalThemes: boolean;
  snowfall: boolean;
  seasonShown: string;
  configRev: number;
  appearanceBeforeSeason: string;
  locale: LocalePref;
  widgetMode: boolean;
  widgetCollapsed: boolean;
  widgetLocked: boolean;
  codexExtraDirs: string[];
}

const FRONTEND_CONFIG_KEYS = [
  "refreshMinutes",
  "disabled",
  "pinned",
  "trayProviders",
  "pacingAlways",
  "notifyAlmostOut",
  "notifyCuttingClose",
  "notifyWillRunOut",
  "notifyReset",
  "spendTab",
  "spendMetric",
  "showUsed",
  "resetExact",
  "timeFormat",
  "layout",
  "appearance",
  "density",
  "minimal",
  "glassEffects",
  "shortcut",
  "proxy",
  "showTotalSpend",
  "welcomeDismissed",
  "lastSeenVersion",
  "firstSeenMs",
  "starPromptDone",
  "starPromptDay",
  "starPromptDayCount",
  "starPromptLastMs",
  "reduceAnimations",
  "seasonalThemes",
  "snowfall",
  "seasonShown",
  "configRev",
  "appearanceBeforeSeason",
  "locale",
  "widgetMode",
  "widgetCollapsed",
  "widgetLocked",
  "codexExtraDirs",
] as const satisfies readonly (keyof Config)[];
type _AssertAllConfigKeys = Exclude<keyof Config, (typeof FRONTEND_CONFIG_KEYS)[number]> extends never
  ? true
  : Exclude<keyof Config, (typeof FRONTEND_CONFIG_KEYS)[number]>;
const _assertAllConfigKeys: _AssertAllConfigKeys = true;
void _assertAllConfigKeys;

interface TrayProjectionProvider {
  metricOrder: string[];
  hidden: string[];
  starred: string[];
}

interface TrayProjectionConfig {
  disabled: string[];
  providerOrder: string[];
  providers: Record<string, TrayProjectionProvider>;
  pinned: Config["pinned"];
  locale: Locale;
}

interface TrayStripEntry {
  id: string;
  logo: number[];
  values: number[];
  tooltip: string;
}

const ALL_PROVIDERS: [string, string][] = [
  ["claude", "Claude"],
  ["codex", "Codex"],
  ["opencode", "OpenCode"],
  ["copilot", "Copilot"],
  ["grok", "Grok"],
  ["devin", "Devin"],
  ["droid", "Droid"],
  ["minimax", "MiniMax"],
  ["openrouter", "OpenRouter"],
  ["zai", "Z.ai"],
  ["antigravity", "Antigravity"],
  ["deepseek", "DeepSeek"],
  // Internal id stays "moonshot" (config/layout/telemetry compatibility);
  // the toggle reads "Kimi API" because that's what it gates: the API bar
  // on the Kimi card (or the standalone wallet card without a CLI login).
  ["moonshot", "Kimi API"],
  ["elevenlabs", "ElevenLabs"],
  ["ollama", "Ollama"],
  ["codebuff", "Codebuff"],
  ["kilo", "Kilo"],
  ["aihubmix", "AihubMix"],
  ["onenewapi", "One/New API"],
  ["sub2api", "Sub2API"],
  ["qwen", "Qwen Code"],
  ["hermes", "Hermes"],
  ["kimi", "Kimi Code"],
  ["stepfun", "StepFun"],
];

function providerDisplayName(id: string): string {
  return ALL_PROVIDERS.find(([pid]) => pid === id)?.[1] ?? id;
}

// Same quick links the Mac app ships (status pages + vendor dashboards).
const PROVIDER_LINKS: Record<string, { label: string; url: string }[]> = {
  claude: [
    { label: "Status", url: "https://status.anthropic.com/" },
    { label: "Dashboard", url: "https://claude.ai/settings/usage" },
  ],
  codex: [
    { label: "Status", url: "https://status.openai.com/" },
    { label: "Dashboard", url: "https://chatgpt.com/codex/settings/usage" },
    { label: "API balance", url: "https://platform.openai.com/account/billing/overview" },
  ],
  copilot: [
    { label: "Status", url: "https://www.githubstatus.com/" },
    { label: "Dashboard", url: "https://github.com/settings/billing" },
  ],
  grok: [
    { label: "Status", url: "https://status.x.ai" },
    { label: "Dashboard", url: "https://grok.com/dashboard/usage" },
  ],
  devin: [{ label: "Dashboard", url: "https://app.devin.ai/settings/plans" }],
  droid: [
    { label: "Status", url: "https://status.factory.ai" },
    { label: "Usage", url: "https://app.factory.ai/settings/billing" },
  ],
  minimax: [{ label: "Platform", url: "https://platform.minimax.io/" }],
  openrouter: [
    { label: "Activity", url: "https://openrouter.ai/activity" },
    { label: "Credits", url: "https://openrouter.ai/settings/credits" },
  ],
  zai: [
    { label: "Dashboard", url: "https://z.ai/manage-apikey/coding-plan/personal/my-plan" },
    { label: "API Keys", url: "https://z.ai/manage-apikey/apikey-list" },
    { label: "BigModel Keys", url: "https://open.bigmodel.cn/usercenter/apikeys" },
  ],
  opencode: [{ label: "Console", url: "https://opencode.ai/console" }],
  aihubmix: [{ label: "Console", url: "https://console.aihubmix.com/" }],
  qwen: [
    { label: "Coding Plan", url: "https://modelstudio.console.alibabacloud.com/ap-southeast-1/?tab=globalset#/efm/coding_plan" },
  ],
  deepseek: [
    { label: "Status", url: "https://status.deepseek.com/" },
    { label: "Platform", url: "https://platform.deepseek.com/usage" },
  ],
  moonshot: [{ label: "Console", url: "https://platform.moonshot.ai/console" }],
  elevenlabs: [
    { label: "Status", url: "https://status.elevenlabs.io/" },
    { label: "Usage", url: "https://elevenlabs.io/app/usage" },
  ],
  ollama: [{ label: "Library", url: "https://ollama.com/library" }],
  codebuff: [{ label: "Dashboard", url: "https://www.codebuff.com/profile" }],
  kilo: [{ label: "Dashboard", url: "https://app.kilo.ai/" }],
  hermes: [{ label: "Site", url: "https://hermes-agent.com/" }],
  kimi: [
    { label: "Console", url: "https://www.kimi.com/code/console" },
    { label: "Quota", url: "https://www.kimi.com/membership/subscription?tab=quota" },
    { label: "API", url: "https://platform.moonshot.ai/console" },
  ],
  stepfun: [
    { label: "Platform", url: "https://platform.stepfun.ai/" },
    { label: "Docs", url: "https://platform.stepfun.ai/docs/en/step-plan/overview" },
  ],
};

// Brand palette for the Total Spend ring (Mac parity); unknown providers
// get a stable hue derived from their id.
const SPEND_COLORS: Record<string, string> = {
  claude: "#de7356", // Anthropic terracotta
  codex: "#3b82f6", // OpenAI royal blue
  opencode: "#4ade80", // spring green
  copilot: "#8b5cf6", // deep violet
  grok: "#10a37f", // xAI emerald
  devin: "#38bdf8", // Cognition sky cyan
  droid: "#ec4899", // Factory hot pink
  minimax: "#ef4444", // crimson red
  openrouter: "#14b8a6", // turquoise teal
  zai: "#06b6d4", // Z.ai cyan
  antigravity: "#6366f1", // indigo
  deepseek: "#2563eb", // cobalt blue
  moonshot: "#eab308", // moon gold
  elevenlabs: "#fb7185", // coral rose
  ollama: "#cbd5e1", // cool silver
  codebuff: "#34d399", // mint green
  kilo: "#fbbf24", // marigold
  aihubmix: "#a3e635", // hub lime
  onenewapi: "#2dd4bf", // aqua
  sub2api: "#84cc16", // olive lime
  qwen: "#e879f9", // Qwen orchid magenta
  hermes: "#c2a878", // Nous tan
  kimi: "#facc15", // Kimi Code sun yellow
  stepfun: "#a855f7", // StepFun vivid purple
  __others__: "#8b8b94", // the folded small-spenders wedge
};

function spendColor(id: string): string {
  const fixed = SPEND_COLORS[id];
  if (fixed) return fixed;
  let hash = 0;
  for (const ch of id) hash = (hash * 31 + ch.charCodeAt(0)) >>> 0;
  return `hsl(${hash % 360} 62% 58%)`;
}

const SPEND_KEYS: [string, SpendTab][] = [
  ["Today", "today"],
  ["Yesterday", "yesterday"],
  ["Last 30 Days", "last30"],
];
const TREND_KEY = "Usage Trend";
const DIVIDER = "__ondemand__";

const STALE_MS = 60 * 1000;
let config: Config = {
  refreshMinutes: 5,
  disabled: [],
  pinned: null,
  trayProviders: [],
  pacingAlways: false,
  notifyAlmostOut: false,
  notifyCuttingClose: false,
  notifyWillRunOut: false,
  notifyReset: false,
  spendTab: "today",
  spendMetric: "cost",
  showUsed: false,
  resetExact: false,
  timeFormat: "auto",
  layout: null,
  appearance: "system",
  density: "regular",
  minimal: false,
  glassEffects: true,
  shortcut: "",
  proxy: { enabled: false, url: "" },
  showTotalSpend: true,
  welcomeDismissed: false,
  lastSeenVersion: "",
  firstSeenMs: 0,
  starPromptDone: false,
  starPromptDay: "",
  starPromptDayCount: 0,
  starPromptLastMs: 0,
  reduceAnimations: false,
  seasonalThemes: true,
  snowfall: true,
  seasonShown: "",
  configRev: 0,
  appearanceBeforeSeason: "",
  locale: "auto",
  widgetMode: false,
  widgetCollapsed: false,
  widgetLocked: false,
  codexExtraDirs: [],
};
let lastFetch = 0;
let refreshing = false;
// The StepFun plan bar reads the spend scan's month-to-date; on a cold
// start the usage fetch usually finishes first, so we re-fetch usage once
// when spend lands (see refresh()'s tail).
let stepPlanNudged = false;
// A forced refresh requested while one was already in flight (saving an
// API key races the auto-refresh timer). Dropping it would leave the new
// state unfetched and the status line stuck on the save message.
let refreshQueued = false;
let refreshQueuedUsageOnly = true;
// A key saved while the first refresh is still in flight. First-run (and
// "new provider") auto-disable keys off that fetch's no_credentials list,
// which can predate the save and park the provider we just turned on.
// Value is the refresh generation that was in flight (or last completed)
// at save time — the exemption lasts through that pass plus one more.
const recentlyKeyed = new Map<string, number>();
// Newly enabled providers stay out of every Tray projection until their
// required forced usage attempt has completed. Value is the enable
// generation that must finish before this id may appear.
const pendingProviderEnables = new Map<string, number>();
let providerEnableGeneration = 0;

function markProviderEnablePending(id: string): number {
  const generation = ++providerEnableGeneration;
  pendingProviderEnables.set(id, generation);
  return generation;
}

function finishProviderEnable(id: string, generation: number): void {
  if (pendingProviderEnables.get(id) !== generation) return;
  pendingProviderEnables.delete(id);
  requestTraySync();
}

let refreshGeneration = 0;
let completedRefreshGeneration = 0;
const refreshAttemptWaiters: Array<{ generation: number; resolve: () => void }> = [];
let lastAppliedSpendGen = 0;
let refreshTimer: number | undefined;
let lastSnapshots: Snapshot[] = [];
let lastSpend: ProviderSpend[] = [];

/// Cards whose spend rows stay up through a quiet month, like DeepSeek's:
/// the scan drops providers with no 30-day usage (that keeps the Total
/// Spend donut honest), so these cards fill in an empty block themselves.
const ALWAYS_SPEND_ROWS = new Set(["stepfun"]);

function emptyWindow(): SpendWindow {
  return { cost: 0, tokens: 0, models: [] };
}

/// One card's spend block for its rows, trend and tooltips.
function spendFor(id: string | undefined): ProviderSpend | undefined {
  const found = lastSpend.find((sp) => sp.id === id);
  if (found || !id || !ALWAYS_SPEND_ROWS.has(id) || !spendScanned || !lastSnapshots.some((s) => s.id === id)) return found;
  const name = lastSnapshots.find((s) => s.id === id)?.name ?? id;
  return {
    id,
    name,
    today: emptyWindow(),
    yesterday: emptyWindow(),
    last30: emptyWindow(),
    trend: new Array(30).fill(0),
    unpriced: 0,
    unpriced_models: [],
    month_cost: 0,
  };
}
let spendLoaded = false;
/// True once a spend scan actually returned (even empty). Cards that keep
/// their spend rows through a quiet month may only fill in an empty block
/// after this — a missing entry means "no usage" solely once the scan ran.
let spendScanned = false;
let spendTab: SpendTab = "today";
let customizeOpen = false;
let revealTimer = 0;
let animateExpandId: string | null = null;

/// One pass of entrance animations (cards slide in, bars fill) — played when
/// the popover opens or the first data lands, never on background re-renders.
function playReveal(): void {
  if (reduceMotion()) return;
  const el = document.querySelector<HTMLElement>("#providers");
  if (!el) return;
  el.classList.remove("reveal");
  void el.offsetWidth; // restart CSS animations
  el.classList.add("reveal");
  clearTimeout(revealTimer);
  revealTimer = window.setTimeout(() => el.classList.remove("reveal"), 950);
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

function escapeHtml(text: string): string {
  return text.replace(/[&<>"']/g, (c) => {
    const map: Record<string, string> = {
      "&": "&amp;",
      "<": "&lt;",
      ">": "&gt;",
      '"': "&quot;",
      "'": "&#39;",
    };
    return map[c];
  });
}

function clampPercent(value: number): number {
  return Math.min(100, Math.max(0, value));
}

function remainingPercent(metric: Metric): number {
  return Math.round(100 - clampPercent(metric.used_percent ?? 0));
}

function fmtMoney(v: number): string {
  if (v >= 1000) return `$${(v / 1000).toFixed(1)}K`;
  return `$${v.toFixed(2)}`;
}

function fmtTokens(v: number): string {
  if (v >= 1e9) return `${(v / 1e9).toFixed(1)}B`;
  if (v >= 1e6) return `${(v / 1e6).toFixed(1)}M`;
  if (v >= 1e3) return `${(v / 1e3).toFixed(1)}K`;
  return String(Math.round(v));
}

function fmtDuration(ms: number): string {
  const mins = Math.max(1, Math.round(ms / 60000));
  const days = Math.floor(mins / 1440);
  const hours = Math.floor((mins % 1440) / 60);
  const rem = mins % 60;
  if (days > 0) return t("time.daysHours", { d: days, h: hours });
  if (hours > 0) return t("time.hoursMins", { h: hours, m: String(rem).padStart(2, "0") });
  return t("time.mins", { m: rem });
}

// "today at 6:38 PM" / "tomorrow at 18:38" / "Sat, Jul 11 at 9:00 AM",
// honoring the Time Format setting.
function fmtExact(ts: number): string {
  const d = new Date(ts);
  const now = new Date();
  const hour12 =
    config.timeFormat === "12" ? true : config.timeFormat === "24" ? false : undefined;
  const tag = localeTag();
  const time = d.toLocaleTimeString(tag, { hour: "numeric", minute: "2-digit", hour12 });
  const dayStart = (x: Date) => new Date(x.getFullYear(), x.getMonth(), x.getDate()).getTime();
  const diffDays = Math.round((dayStart(d) - dayStart(now)) / 86400000);
  if (diffDays === 0) return t("time.today", { time });
  if (diffDays === 1) return t("time.tomorrow", { time });
  const date = d.toLocaleDateString(tag, { weekday: "short", month: "short", day: "numeric" });
  return t("time.dateAt", { date, time });
}

let configSaveQueue: Promise<void> = Promise.resolve();
let configSaveError: string | null = null;

function snapshotConfig(): Config {
  const payload = {} as Record<string, unknown>;
  for (const key of FRONTEND_CONFIG_KEYS) {
    payload[key] = config[key];
  }
  return JSON.parse(JSON.stringify(payload)) as Config;
}

function applyConfigEcho(sent: Config, echoed: Config): void {
  // Keep newer in-memory fields. Only take server canonicalization for
  // frontend keys that still match the snapshot this save actually wrote.
  const current = config as unknown as Record<string, unknown>;
  const from = sent as unknown as Record<string, unknown>;
  const echo = echoed as unknown as Record<string, unknown>;
  for (const key of FRONTEND_CONFIG_KEYS) {
    if (JSON.stringify(current[key]) === JSON.stringify(from[key])) {
      current[key] = echo[key];
    }
  }
}

async function patchConfig(patch: Partial<Config>): Promise<void> {
  Object.assign(config, patch);
  // Send a full current snapshot. If an earlier serialized write failed,
  // the next save retries that still-live in-memory state as well.
  const payload = snapshotConfig();
  const save = configSaveQueue.then(async () => {
    const echoed = await invoke<Config>("set_config", { patch: payload });
    applyConfigEcho(payload, echoed);
    configSaveError = null;
  });
  configSaveQueue = save.catch(() => {});
  try {
    await save;
  } catch (err) {
    configSaveError = String(err);
    const status = document.querySelector("#status");
    if (status) status.textContent = t("footer.configSaveFailed", { err: configSaveError });
    throw err;
  }
}

// ---------------------------------------------------------------------------
// Layout: defaults, repair, persistence
// ---------------------------------------------------------------------------

function defaultProviderLayout(s: Snapshot | undefined, spend: ProviderSpend | undefined, migrateStar: boolean): ProviderLayout {
  const order: string[] = [];
  const onDemand: string[] = [];
  for (const m of s?.metrics ?? []) {
    if (order.includes(m.label)) continue; // one row per label
    order.push(m.label);
    // Used stays on the card: unlimited One/New API keys have no bar.
    if (s && providerFamily(s.id) === "sub2api" ? sub2ApiOnDemand(m.label) : m.kind !== "progress" && m.kind !== "share" && m.label !== "Used") onDemand.push(m.label);
  }
  // Balance-only providers (Moonshot, DeepSeek…) have no progress rows at
  // all — tucking everything would leave an empty card with a floating
  // caret, so their text rows stay visible.
  if (order.length > 0 && onDemand.length === order.length) onDemand.length = 0;
  if (spend) {
    order.push(TREND_KEY); // trend stays always-visible, like the Mac
    for (const [label] of SPEND_KEYS) {
      order.push(label);
      onDemand.push(label);
    }
  }
  const starred = migrateStar
    ? (s?.metrics ?? []).filter((m) => m.kind === "progress").slice(0, 2).map((m) => m.label)
    : [];
  return { metricOrder: order, onDemand, hidden: [], starred, expanded: false };
}

const ONA_QUOTA_LABELS = ["Usage", "Used", "Limit"] as const;

function liveOnaQuotaLabel(s: Snapshot): string | undefined {
  return s.metrics.find((m) => (ONA_QUOTA_LABELS as readonly string[]).includes(m.label))?.label;
}

/// One/New API emits one quota row: Usage (limited bar), Used (unlimited),
/// or Limit. Switching unlimited↔limited must replace that slot so the
/// card never shows both 用量 and 已用.
function migrateOnaQuotaLayout(s: Snapshot, L: ProviderLayout): boolean {
  if (providerFamily(s.id) !== "onenewapi") return false;
  const live = liveOnaQuotaLabel(s);
  if (!live) return false;
  let swapped = false;
  for (const old of ONA_QUOTA_LABELS) {
    if (old === live) continue;
    for (const list of [L.metricOrder, L.hidden, L.starred, L.onDemand]) {
      const at = list.indexOf(old);
      if (at < 0) continue;
      if (list.includes(live)) list.splice(at, 1);
      else list[at] = live;
      swapped = true;
    }
  }
  if (!swapped) return false;
  // The replacement inherits the old row's slot; unlimited Used and the
  // limited bar should land on the card, not behind Show more.
  if (live === "Usage" || live === "Used") {
    const at = L.onDemand.indexOf(live);
    if (at >= 0) L.onDemand.splice(at, 1);
  }
  if (live !== "Usage") {
    const starAt = L.starred.indexOf(live);
    if (starAt >= 0) L.starred.splice(starAt, 1);
  }
  return true;
}

function rankSnapshot(s: Snapshot): number {
  const FREE = /free|trial/i;
  if (s.status === "ok") {
    if (s.plan && !FREE.test(s.plan)) return 0;
    if (s.plan) return 2;
    return 1;
  }
  return s.status === "error" ? 3 : 4;
}

/// Builds the layout on first run and folds in newly-appeared providers or
/// metrics afterwards. Saves only when something actually changed.
function ensureLayout(): void {
  let changed = false;
  let layout = config.layout;

  if (!layout) {
    const orderedIds = [...lastSnapshots].sort((a, b) => rankSnapshot(a) - rankSnapshot(b)).map((s) => s.id);
    for (const [id] of ALL_PROVIDERS) if (!orderedIds.includes(id)) orderedIds.push(id);
    layout = { providerOrder: orderedIds, providers: {} };
    changed = true;
  }

  for (const [id] of ALL_PROVIDERS) {
    if (!layout.providerOrder.includes(id)) {
      layout.providerOrder.push(id);
      changed = true;
    }
  }
  // Configured One/New API keys keep an independent layout slot even
  // when the family is off (no snapshot). Append only — never regroup.
  for (const manager of siteKeyManagers) if (manager.foldLayout(layout)) changed = true;

  // One-time label migration (Cursor bucket-era rename, 0.4.35): "Auto
  // usage" → "First-party Models", "API usage" → "Other Models". Stars, pins,
  // hidden/on-demand flags and row order carry over — without this, a
  // starred/pinned old row silently loses its setting and the stale label
  // rots in metricOrder forever (no rename migration existed before).
  // The Cursor card is the Grok card now (Cursor became Grok Build), and
  // its included pool is called "First-party Models" there.
  const CURSOR_RENAMES: Record<string, string> = {
    "Auto usage": "First-party Models",
    "API usage": "Other Models",
    "Cursor Models": "First-party Models",
  };
  for (const [pid, L] of Object.entries(layout.providers)) {
    if (providerFamily(pid) !== "grok") continue;
    for (const list of [L.metricOrder, L.hidden, L.starred, L.onDemand]) {
      for (const [oldLabel, newLabel] of Object.entries(CURSOR_RENAMES)) {
        const at = list.indexOf(oldLabel);
        if (at < 0) continue;
        if (list.includes(newLabel)) list.splice(at, 1);
        else list[at] = newLabel;
        changed = true;
      }
    }
  }

  // MiniMax's rolling window is mcode's "5 Hours" row now. Same shape as
  // CURSOR_RENAMES: rename in place, splice out a surviving duplicate.
  const MINIMAX_RENAMES: Record<string, string> = { Session: "5 Hours" };
  for (const [pid, L] of Object.entries(layout.providers)) {
    if (providerFamily(pid) !== "minimax") continue;
    for (const list of [L.metricOrder, L.hidden, L.starred, L.onDemand]) {
      for (const [oldLabel, newLabel] of Object.entries(MINIMAX_RENAMES)) {
        const at = list.indexOf(oldLabel);
        if (at < 0) continue;
        if (list.includes(newLabel)) list.splice(at, 1);
        else list[at] = newLabel;
        changed = true;
      }
    }
  }
  if (config.pinned && providerFamily(config.pinned.provider) === "minimax") {
    const to = MINIMAX_RENAMES[config.pinned.label];
    if (to) {
      config.pinned = { ...config.pinned, label: to };
      void patchConfig({ pinned: config.pinned }).catch(() => {});
    }
  }

  // Claude's per-model weekly now names Fable; before it landed in the
  // catch-all "Model weekly" (Fable is the only model that ever reached
  // that fallback, so the rename is safe). Same shape as MINIMAX_RENAMES,
  // but gated on the card's CURRENT snapshot actually showing "Fable
  // weekly" and no "Model weekly": a cached pre-upgrade snapshot still
  // displays the old label, and its settings must not move until the
  // live fetch replaces it; likewise a "Model weekly" belonging to some
  // other unknown family keeps its rows.
  const CLAUDE_RENAMES: Record<string, string> = { "Model weekly": "Fable weekly" };
  const claudeShowsFable = (pid: string): boolean => {
    const snap = lastSnapshots.find((s) => s.id === pid);
    if (!snap) return false;
    const labels = snap.metrics.map((m) => m.label);
    return labels.includes("Fable weekly") && !labels.includes("Model weekly");
  };
  for (const [pid, L] of Object.entries(layout.providers)) {
    if (providerFamily(pid) !== "claude" || !claudeShowsFable(pid)) continue;
    for (const list of [L.metricOrder, L.hidden, L.starred, L.onDemand]) {
      for (const [oldLabel, newLabel] of Object.entries(CLAUDE_RENAMES)) {
        const at = list.indexOf(oldLabel);
        if (at < 0) continue;
        if (list.includes(newLabel)) list.splice(at, 1);
        else list[at] = newLabel;
        changed = true;
      }
    }
  }
  if (
    config.pinned &&
    providerFamily(config.pinned.provider) === "claude" &&
    claudeShowsFable(config.pinned.provider)
  ) {
    const to = CLAUDE_RENAMES[config.pinned.label];
    if (to) {
      config.pinned = { ...config.pinned, label: to };
      void patchConfig({ pinned: config.pinned }).catch(() => {});
    }
  }

  // The Grok pool row is named for its window now ("Weekly"; it used to
  // be the vague "Usage"). Rename in place once the live card confirms
  // the new name, so stars, the tray pin and row order carry over.
  const grokSnap = lastSnapshots.find((s) => s.id === "grok" && s.status === "ok");
  const grokPool = grokSnap?.metrics.find((m) => m.label === "Weekly" || m.label === "Monthly")?.label;
  if (grokPool && !grokSnap?.metrics.some((m) => m.label === "Usage")) {
    const L = layout.providers.grok;
    for (const list of L ? [L.metricOrder, L.hidden, L.starred, L.onDemand] : []) {
      const at = list.indexOf("Usage");
      if (at < 0) continue;
      if (list.includes(grokPool)) list.splice(at, 1);
      else list[at] = grokPool;
      changed = true;
    }
    if (config.pinned?.provider === "grok" && config.pinned.label === "Usage") {
      config.pinned = { provider: "grok", label: grokPool };
      void patchConfig({ pinned: config.pinned }).catch(() => {});
    }
  }

  // The per-credit "Reset credit"/"Reset credit N" rows collapsed into a
  // single "Rate Limit Resets" row. Same shape as CURSOR_RENAMES: the
  // first match is renamed in place (stars/order carry over), later
  // duplicates are spliced out.
  for (const [pid, L] of Object.entries(layout.providers)) {
    const family = providerFamily(pid);
    if (family !== "codex" && family !== "grok") continue;
    for (const list of [L.metricOrder, L.hidden, L.starred, L.onDemand]) {
      for (let i = 0; i < list.length; i++) {
        if (!/^Reset credits?(?: \d+)?$/.test(list[i])) continue;
        if (list.includes("Rate Limit Resets")) list.splice(i--, 1);
        else list[i] = "Rate Limit Resets";
        changed = true;
      }
    }
  }
  const hermesHasRecentModels = lastSnapshots.some(
    (s) => providerFamily(s.id) === "hermes" && s.metrics.some((m) => m.label === "Recent models"),
  );
  if (hermesHasRecentModels) {
    for (const [pid, L] of Object.entries(layout.providers)) {
      if (providerFamily(pid) !== "hermes") continue;
      for (const list of [L.metricOrder, L.hidden, L.starred, L.onDemand]) {
        const at = list.indexOf("Last used");
        if (at < 0) continue;
        if (list.includes("Recent models")) list.splice(at, 1);
        else list[at] = "Recent models";
        changed = true;
      }
    }
  }
  // On bucket-era accounts "Total usage" became a text row — the tray
  // strip and pinned tray number only accept progress metrics, so a
  // star/pin on it would silently vanish. Repoint both to the nearest
  // equivalent meter, "First-party Models" (only when the live snapshot
  // confirms the row is text; pre-bucket accounts keep their bar).
  const cursorSnap = lastSnapshots.find((s) => providerFamily(s.id) === "grok");
  const totalIsText =
    cursorSnap?.metrics.find((m) => m.label === "Total usage")?.kind === "text";
  if (totalIsText) {
    for (const [pid, L] of Object.entries(layout.providers)) {
      if (providerFamily(pid) !== "grok") continue;
      const at = L.starred.indexOf("Total usage");
      if (at >= 0) {
        if (L.starred.includes("First-party Models")) L.starred.splice(at, 1);
        else L.starred[at] = "First-party Models";
        changed = true;
      }
    }
  }

    if (config.pinned && providerFamily(config.pinned.provider) === "grok") {
    const renamed = CURSOR_RENAMES[config.pinned.label];
    const to = renamed ?? (totalIsText && config.pinned.label === "Total usage" ? "First-party Models" : null);
    if (to) {
      config.pinned = { ...config.pinned, label: to };
      void patchConfig({ pinned: config.pinned }).catch(() => {});
    }
  }

  // "Bonus" briefly rendered as a bar and is now a text row (free
  // provider-sponsored usage — context, not a meter). Layouts saved in
  // that window placed it always-visible; tuck it behind Show more once,
  // then leave later Customize drags alone. Stars/pins on it still drop
  // every pass — the tray strip only accepts progress metrics.
  const bonusIsText =
    cursorSnap?.metrics.find((m) => m.label === "Bonus")?.kind === "text";
  if (bonusIsText) {
    for (const [pid, L] of Object.entries(layout.providers)) {
      if (providerFamily(pid) !== "grok") continue;
      if (!L.tuckedBonus) {
        if (L.metricOrder.includes("Bonus") && !L.onDemand.includes("Bonus")) {
          L.onDemand.push("Bonus");
        }
        L.tuckedBonus = true;
        changed = true;
      }
      const starAt = L.starred.indexOf("Bonus");
      if (starAt >= 0) {
        L.starred.splice(starAt, 1);
        changed = true;
      }
    }
    if (
      config.pinned &&
      providerFamily(config.pinned.provider) === "grok" &&
      config.pinned.label === "Bonus"
    ) {
      config.pinned = null;
      void patchConfig({ pinned: null }).catch(() => {});
    }
  }

  // Kimi Code folds the Moonshot wallet onto the plan card. Stars and the
  // tray pin on "Credits used" would otherwise vanish with that card —
  // but only migrate when the API bar is actually on that card, or we
  // plant a phantom star and the tray number goes blank.
  const kimiLive = lastSnapshots.some(
    (s) => s.id === "kimi" && s.status === "ok" && s.metrics.some((m) => m.label === "API"),
  );
  if (kimiLive) {
    const moonL = layout.providers.moonshot;
    const starAt = moonL?.starred.indexOf("Credits used") ?? -1;
    if (starAt >= 0 && moonL) {
      moonL.starred.splice(starAt, 1);
      let kimiL = layout.providers.kimi;
      if (!kimiL) {
        kimiL = defaultProviderLayout(
          lastSnapshots.find((s) => s.id === "kimi"),
          spendFor("kimi"),
          false,
        );
        layout.providers.kimi = kimiL;
      }
      if (!kimiL.starred.includes("API")) {
        if (kimiL.starred.length >= 2) kimiL.starred.pop();
        kimiL.starred.push("API");
      }
      changed = true;
    }
    if (
      config.pinned?.provider === "moonshot" &&
      (config.pinned.label === "Credits used" || config.pinned.label === "API")
    ) {
      config.pinned = { provider: "kimi", label: "API" };
      void patchConfig({ pinned: config.pinned }).catch(() => {});
    }
  }

  for (const s of lastSnapshots) {
    if (!layout.providerOrder.includes(s.id)) {
      layout.providerOrder.push(s.id);
      changed = true;
    }
    const spend = spendFor(s.id);
    let L = layout.providers[s.id];
    if (!L) {
      // One-time migration: providers picked in the old tray-strip setting
      // become starred so the strip carries over.
      L = defaultProviderLayout(s, spend, config.trayProviders.includes(s.id));
      layout.providers[s.id] = L;
      changed = true;
      continue;
    }
    if (migrateOnaQuotaLayout(s, L)) changed = true;
    if (providerFamily(s.id) === "sub2api" && s.status === "ok" && reconcileSub2ApiLayout(s.metrics, L)) changed = true;
    const liveQuota = liveOnaQuotaLabel(s);
    if (
      providerFamily(s.id) === "onenewapi" &&
      config.pinned?.provider === s.id &&
      (ONA_QUOTA_LABELS as readonly string[]).includes(config.pinned.label)
    ) {
      if (liveQuota === "Usage") {
        if (config.pinned.label !== "Usage") {
          config.pinned = { provider: s.id, label: "Usage" };
          void patchConfig({ pinned: config.pinned }).catch(() => {});
        }
      } else {
        config.pinned = null;
        void patchConfig({ pinned: null }).catch(() => {});
      }
    }
    // New metrics ship once; spend rows appear when spend data first exists.
    for (const m of s.metrics) {
      if (!L.metricOrder.includes(m.label)) {
        // Progress bars slot in above the Usage Trend (bars first, trend
        // after, like the Mac cards); everything else appends at the end.
        const trendAt = L.metricOrder.indexOf(TREND_KEY);
        const otherModelsAt = L.metricOrder.indexOf("Other Models");
        if (m.label === "Grok Bot" && otherModelsAt >= 0) {
          // One-off: Grok Bot belongs right after the "Other Models"
          // bucket bar — the spot a fresh layout gives it.
          L.metricOrder.splice(otherModelsAt + 1, 0, m.label);
        } else if ((m.kind === "progress" || m.kind === "share") && trendAt >= 0) {
          L.metricOrder.splice(trendAt, 0, m.label);
        } else {
          L.metricOrder.push(m.label);
        }
        // ("Plan · <name>" is a MiniMax plan whose key is failing — it must
        // stay in view, not behind Show more.)
        if (providerFamily(s.id) === "sub2api" ? sub2ApiOnDemand(m.label) : m.kind !== "progress" && m.kind !== "share" && m.label !== "Used" && !m.label.startsWith("Plan · ")) L.onDemand.push(m.label);
        changed = true;
      }
      // Do not yank an existing progress row out of Show more or shuffle
      // it above Usage Trend on later refreshes. Extra credits flips
      // text↔progress with balance; a Customize drag would otherwise
      // bounce back on the next snapshot (issue #166). New rows still
      // land always-visible above the trend via the first-seen branch.
    }
    if (spend) {
      if (!L.metricOrder.includes(TREND_KEY)) {
        L.metricOrder.push(TREND_KEY);
        changed = true;
      }
      for (const [label] of SPEND_KEYS) {
        if (!L.metricOrder.includes(label)) {
          L.metricOrder.push(label);
          L.onDemand.push(label);
          changed = true;
        }
      }
    }
    // Repair layouts saved while a provider emitted duplicate labels (old
    // Grok billing bug): the label landed in metricOrder twice and the
    // card rendered the same row twice.
    const seenKeys = new Set<string>();
    const dedupedOrder = L.metricOrder.filter((k) => !seenKeys.has(k) && (seenKeys.add(k), true));
    if (dedupedOrder.length !== L.metricOrder.length) {
      L.metricOrder = dedupedOrder;
      changed = true;
    }
    // Repair saved layouts where EVERY visible row sits behind the caret
    // (balance-only cards defaulted that way before this rule existed):
    // an all-tucked card renders as an empty panel with a floating ⌄, so
    // its own metric rows are promoted back to always-visible.
    const alwaysVisible = L.metricOrder.filter(
      (k) => !L.onDemand.includes(k) && !L.hidden.includes(k),
    );
    // Partial Sub2API responses must not rewrite saved on-demand preferences.
    if (alwaysVisible.length === 0 && providerFamily(s.id) !== "sub2api") {
      const own = new Set(s.metrics.map((m) => m.label));
      if (s.metrics.length > 0 && L.onDemand.some((k) => own.has(k))) {
        L.onDemand = L.onDemand.filter((k) => !own.has(k));
        changed = true;
      }
    }
  }

  config.layout = layout;
  if (changed) void patchConfig({ layout });
}

function providerLayout(id: string): ProviderLayout {
  return (
    config.layout?.providers[id] ?? {
      metricOrder: [],
      onDemand: [],
      hidden: [],
      starred: [],
      expanded: false,
    }
  );
}

function liveProviderLayout(id: string): ProviderLayout {
  const layout = providerLayout(id);
  return providerFamily(id) === "sub2api"
    ? sub2ApiLiveLayout(lastSnapshots.find((s) => s.id === id)?.metrics ?? [], layout)
    : layout;
}

function saveLayout(syncTray = true): void {
  if (!config.layout) return;
  // Undo history: remember the state we're moving away from.
  const next = JSON.stringify(config.layout);
  if (lastLayoutSnapshot && lastLayoutSnapshot !== next) {
    undoStack.push(lastLayoutSnapshot);
    if (undoStack.length > 50) undoStack.shift();
  }
  lastLayoutSnapshot = next;
  void patchConfig({ layout: config.layout });
  if (syncTray) requestTraySync();
}

// ---------------------------------------------------------------------------
// Pace engine (unchanged from Wave 1/4)
// ---------------------------------------------------------------------------

interface Pace {
  cls: string;
  note: string;
  noteClass: string;
  title: string;
  tick: number | null;
  /// Running out before reset — renderMetric draws a flame glyph.
  flame: boolean;
}

function computePace(m: Metric): Pace {
  const used = clampPercent(m.used_percent ?? 0);
  const left = 100 - used;
  const none: Pace = { cls: "", note: "", noteClass: "", title: "", tick: null, flame: false };
  if (m.last_known_at) return none;

  if (left < 0.5) {
    return { cls: "low", note: t("pace.limitReached"), noteClass: "danger", title: t("pace.limitReachedTitle"), tick: null, flame: true };
  }

  const byLevel = (): Pace => {
    if (left <= 10) return { ...none, cls: "low", title: t("card.pctLeft", { n: Math.round(left) }) };
    if (used >= 80) return { ...none, cls: "warn", title: t("card.pctUsed", { n: Math.round(used) }) };
    return none;
  };
  if (!m.resets_at || !m.period_ms) return byLevel();

  const now = Date.now();
  const remainMs = Math.max(0, m.resets_at - now);
  const elapsedMs = m.period_ms - remainMs;
  const frac = elapsedMs / m.period_ms;
  if (frac < 0.05 || elapsedMs < 5 * 60000) return byLevel();
  // Near-empty windows stay calm: a floored 1% reading right at the
  // projection gate can land exactly on the limit and flash red (Mac
  // keeps the same 5% safeguard).
  if (used < 5) return byLevel();

  const projected = used / frac;
  const tick = clampPercent(frac * 100);

  if (projected >= 100) {
    const over = Math.round(projected - 100);
    const runOutAt = now + (left * elapsedMs) / used;
    if (runOutAt < m.resets_at - 60000) {
      const when = config.resetExact
        ? t("pace.limitAt", { when: fmtExact(runOutAt) })
        : t("pace.limitIn", { time: fmtDuration(runOutAt - now) });
      return { cls: "low", note: when, noteClass: "danger", title: t("pace.overReset", { n: over }), tick, flame: true };
    }
    return { cls: "low", note: "", noteClass: "danger", title: t("pace.fullReset"), tick, flame: true };
  }

  const spare = Math.max(1, Math.round(100 - projected));
  if (projected >= 90) {
    return {
      cls: "warn",
      note: t("pace.spare", { n: spare }),
      noteClass: "warn",
      title: t("pace.usedReset", { n: Math.round(projected) }),
      tick,
      flame: false,
    };
  }
  return {
    cls: "",
    note: config.pacingAlways ? t("pace.leftReset", { n: spare }) : "",
    noteClass: "",
    title: t("pace.leftReset", { n: spare }),
    tick: config.pacingAlways ? tick : null,
    flame: false,
  };
}

// ---------------------------------------------------------------------------
// Dashboard rendering
// ---------------------------------------------------------------------------

type ExpirySeverity = "normal" | "warning" | "critical";

/// Same bands as upstream's WidgetData.expirySeverity: critical within
/// 48h, warning within a week, normal beyond.
function expirySeverity(msRemaining: number): ExpirySeverity {
  if (msRemaining <= 48 * 3_600_000) return "critical";
  if (msRemaining <= 7 * 86_400_000) return "warning";
  return "normal";
}

/// Per-credit list carried in a "resets" row's detail; null when the count
/// came from a source without per-credit expiries (or the JSON is broken).
function parseResetCredits(m: Metric): ResetCredit[] | null {
  if (!m.detail) return null;
  try {
    const parsed = JSON.parse(m.detail);
    return Array.isArray(parsed) ? (parsed as ResetCredit[]) : null;
  } catch {
    return null;
  }
}

function lastKnownBadge(at: number): string {
  const date = new Date(at);
  const stamp = date.toLocaleString(localeTag(), {
    month: "short", day: "numeric",
    year: date.getFullYear() === new Date().getFullYear() ? undefined : "numeric",
    hour: "numeric", minute: "2-digit",
    hour12: config.timeFormat === "12" ? true : config.timeFormat === "24" ? false : undefined,
  });
  const hint = t("card.minimaxLastKnown", { when: stamp });
  return `<span class="last-known" title="${escapeHtml(hint)}"><span class="stale">${escapeHtml(t("card.outdated"))}</span> · ${escapeHtml(stamp)}</span>`;
}

function renderMetric(m: Metric, providerId: string): string {
  // A share of a pool another row meters (Grok Build inside Weekly). It
  // is a breakdown, not a quota: its complement is not "left", so the row
  // has no left/used flip, no pace and no reset of its own.
  if (m.kind === "share" && m.used_percent !== null) {
    const used = clampPercent(m.used_percent);
    const shown = used > 0 && used < 1 ? "<1" : String(Math.round(used));
    return `
      <div class="metric" data-mkey="${escapeHtml(`${providerId}:${m.label}`)}">
        <div class="metric-head">
          <span class="metric-label">${escapeHtml(displayMetricLabel(m.label))}</span>
        </div>
        <div class="bar">
          <div class="fill" style="width:${used}%"></div>
        </div>
        <div class="metric-foot">
          <span class="left-val">${escapeHtml(t("card.pctOfPool", { n: shown }))}</span>
        </div>
      </div>`;
  }
  if (m.kind === "progress" && m.used_percent !== null) {
    // An expiring credit past its deadline is dead — a stale/restored
    // snapshot can outlive resets_at, so render it fully gone rather
    // than trusting the last balance the API reported.
    const expired = m.expires === true && m.resets_at !== null && m.resets_at <= Date.now();
    const used = expired ? 100 : clampPercent(m.used_percent);
    const left = Math.round(100 - used);
    const pace: Pace = expired
      ? { cls: "low", note: "", noteClass: "", title: "", tick: null, flame: false }
      : computePace(m);
    const tick =
      pace.tick !== null && pace.tick > 1 && pace.tick < 99
        ? `<span class="tick" style="left:${pace.tick}%"></span>`
        : "";
    // The running-out glyph is drawn, not an emoji, so it matches the
    // note's color (danger red) and scales with the row's font.
    const flame = pace.flame
      ? `<svg class="pace-flame" viewBox="0 0 16 16" aria-hidden="true"><path fill="currentColor" d="M8 16c3.314 0 6-2 6-5.5 0-1.5-.5-4-2.5-6 .25 1.5-1.25 2-1.25 2C11 4 9 .5 6 0c.357 2 .5 4-2 6-1.25 1-2 2.729-2 4.5C2 14 4.686 16 8 16Zm0-1c-1.657 0-3-1-3-2.75 0-.75.25-2 1.25-3C6.125 10 7 10.5 7 10.5c-.375-1.25.5-3.25 2-3.5-.179 1-.25 2 1 3 .625.5 1 1.364 1 2.25C11 14 9.657 15 8 15Z"/></svg>`
      : "";
    const note = pace.flame || pace.note
      ? `<span class="pace-note ${pace.noteClass}" title="${escapeHtml(pace.title)}">${flame}${escapeHtml(pace.note)}</span>`
      : "";
    const headline = expired
      ? t("card.expired")
      : config.showUsed
        ? t("card.pctUsed", { n: Math.round(used) })
        : t("card.pctLeft", { n: left });
    const headlineAlt = expired
      ? t("card.expired")
      : config.showUsed
        ? t("card.pctLeft", { n: left })
        : t("card.pctUsed", { n: Math.round(used) });

    let resetHtml = "";
    if (expired) {
      resetHtml = `<span>${escapeHtml(t("card.expiredAt", { when: fmtExact(m.resets_at!) }))}</span>`;
    } else if (m.expires && m.resets_at !== null && m.resets_at > Date.now()) {
      // Expiring credit (e.g. Claude Cloud credits): the remaining value
      // dies at resets_at rather than refreshing — count down to the
      // loss, and never apply the notStarted grace (its clock doesn't
      // start on first use).
      const remain = m.resets_at - Date.now();
      const countdown = remain < 60_000 ? t("card.expiresSoon") : t("card.expiresIn", { time: fmtDuration(remain) });
      const exact = t("card.expires", { when: fmtExact(m.resets_at) });
      const [text, alt] = config.resetExact ? [exact, countdown] : [countdown, exact];
      resetHtml = `<span class="clickable" data-flip="reset" title="${escapeHtml(alt)}">${escapeHtml(text)}</span>`;
    } else if (m.resets_at !== null && m.resets_at > Date.now()) {
      // A rolling session window (≤6h period) that is still full-length
      // hasn't begun — its clock starts on the first message, so a
      // countdown would lie. Codex floors percentages and reports 1% on an
      // untouched window, so the label keys on the window being fresh
      // (with a grace for server-side reset staleness), not on a zero the
      // backend no longer fabricates.
      let notStarted = false;
      if (m.period_ms !== null && m.period_ms <= 6 * 3_600_000 && used <= 1) {
        const grace = Math.max(60_000, m.period_ms / 100);
        notStarted = m.resets_at - Date.now() >= m.period_ms - grace;
      }
      if (notStarted) {
        resetHtml = `<span title="${escapeHtml(t("card.notStartedTip"))}">${escapeHtml(t("card.notStarted"))}</span>`;
      } else {
        const remain = m.resets_at - Date.now();
        const countdown = remain < 60_000 ? t("card.resetsSoon") : t("card.resetsIn", { time: fmtDuration(remain) });
        const exact = t("card.resetsAt", { when: fmtExact(m.resets_at) });
        const [text, alt] = config.resetExact ? [exact, countdown] : [countdown, exact];
        resetHtml = `<span class="clickable" data-flip="reset" title="${escapeHtml(alt)}">${escapeHtml(text)}</span>`;
      }
    }
    const detailHtml = [
      expired || !m.detail ? "" : escapeHtml(displayMetricDetail(m.detail)),
      resetHtml,
    ].filter(Boolean).join(" · ");
    return `
      <div class="metric" data-mkey="${escapeHtml(`${providerId}:${m.label}`)}">
        <div class="metric-head">
          <span class="metric-label">${escapeHtml(displayMetricLabel(m.label))}</span>
          ${m.last_known_at ? lastKnownBadge(m.last_known_at) : note}
        </div>
        <div class="bar" title="${escapeHtml(pace.title)}">
          <div class="fill ${pace.cls}" style="width:${used}%"></div>
          ${tick}
        </div>
        <div class="metric-foot">
          <span class="left-val clickable" data-flip="usage" title="${escapeHtml(headlineAlt)}">${headline}</span>
          <span class="detail">${detailHtml}</span>
        </div>
      </div>`;
  }
  // One row for all banked reset credits — count plus a severity dot off
  // the soonest expiry. The value is the hover target for the timeline
  // popover (Use → confirm → claim for Codex; read-only for Grok).
  if (m.kind === "resets") {
    const count = Number(m.value ?? 0) || 0;
    const credits = parseResetCredits(m);
    const soonest = credits
      ?.map((c) => c.expires_at)
      .filter((x): x is number => x !== null)
      .sort((a, b) => a - b)[0];
    const dot =
      count > 0 && soonest !== undefined
        ? `<span class="status-dot ${expirySeverity(soonest - Date.now())}"></span>`
        : "";
    return `
      <div class="metric-text resets-row">
        <span>${escapeHtml(displayMetricLabel(m.label))}</span>
        <span class="detail resets-value clickable" data-resets="${escapeHtml(providerId)}|${escapeHtml(m.label)}">${dot}${escapeHtml(t("card.nAvailable", { n: count }))}</span>
      </div>`;
  }
  // Action row (e.g. One/New API "Expiry"): exact expiry, and an amber dot
  // when a credit dies within 24h.
  if (m.kind === "action") {
    const expiry =
      m.resets_at !== null
        ? t("card.expires", { when: fmtExact(m.resets_at) })
        : displayMetricDetail(m.value ?? t("card.available"));
    const remaining = m.resets_at === null ? null : m.resets_at - Date.now();
    const soon =
      remaining !== null && remaining > 0 && remaining < 86_400_000
        ? `<span class="warn-dot" title="${escapeHtml(t("card.creditDying", { time: fmtDuration(remaining) }))}">●</span> `
        : "";
    return `
      <div class="metric-text action-row">
        <span>${soon}${escapeHtml(displayMetricLabel(m.label))}</span>
        <span class="action-right">
          <span class="detail">${escapeHtml(expiry)}</span>
        </span>
      </div>`;
  }
  // Weekly capacity (#236): a text row whose value chip opens the
  // per-week breakdown tooltip. The display value is rebuilt from the
  // detail JSON so it localizes; the backend's `value` is the fallback
  // (and what the local HTTP API serves).
  if (m.kind === "text" && m.label === "Weekly capacity") {
    const detail = parseCapacityDetail(m.detail);
    const text = detail ? capacityRowText(detail) : displayMetricDetail(m.value ?? "");
    return `
      <div class="metric-text">
        <span>${escapeHtml(displayMetricLabel(m.label))}</span>
        <span class="detail clickable" data-cap="${escapeHtml(providerId)}|${escapeHtml(m.label)}">${escapeHtml(text)}</span>
      </div>`;
  }
  return `
    <div class="metric-text">
      <span>${escapeHtml(displayMetricLabel(m.label))}</span>
      ${m.last_known_at ? lastKnownBadge(m.last_known_at) : ""}
      <span class="detail">${escapeHtml(displayMetricDetail(m.value ?? ""))}</span>
    </div>`;
}

function renderTrend(spend: ProviderSpend): string {
  // Only cards kept through a quiet month (StepFun) arrive all-zero:
  // they draw a flat baseline instead of dropping the row.
  const empty = !spend.trend.some((v) => v > 0);
  const max = Math.max(...spend.trend);
  const peakIdx = spend.trend.indexOf(max);
  const dayMs = 86_400_000;
  const dateOf = (i: number) =>
    new Date(Date.now() - (29 - i) * dayMs).toLocaleDateString(localeTag(), { month: "short", day: "numeric" });
  // Each day is a group: the visible bar plus a full-height invisible hit
  // area so thin bars are easy to hover; [data-trend] drives the tooltip.
  const slot = 128 / spend.trend.length;
  const bars = spend.trend
    .map((v, i) => {
      const h = v > 0 ? Math.max(2, (v / max) * 16) : 1;
      return `<g class="trend-day">
        <rect class="${v > 0 ? "trend-bar" : "trend-zero"}" x="${i * slot + slot / 4}" y="${18 - h}" width="${slot / 2}" height="${h}" rx="1"/>
        <rect class="trend-hit" data-trend="${escapeHtml(spend.id)}|${i}" x="${i * slot}" y="0" width="${slot}" height="18" fill="transparent"/>
      </g>`;
    })
    .join("");
  const title = empty
    ? t("spend.trend")
    : t("spend.trendTip", {
        from: dateOf(0),
        to: dateOf(29),
        tokens: fmtTokens(max),
        peak: dateOf(peakIdx),
      });
  return `
    <div class="metric-text trend-row">
      <span title="${escapeHtml(title)}">${escapeHtml(t("spend.trend"))}</span>
      <svg class="trend-spark" viewBox="0 0 128 18" preserveAspectRatio="none">${bars}</svg>
    </div>`;
}

function renderSpendRow(
  providerId: string,
  label: string,
  key: SpendTab,
  w: SpendWindow,
  sp?: ProviderSpend,
): string {
  // Grok Build's usage export aggregates requests, so dollars that include
  // it are honest estimates.
  const text =
    w.tokens > 0 || w.cost > 0.005
      ? sp?.estimated
        ? t("card.tokensEst", { cost: fmtMoney(w.cost), n: fmtTokens(w.tokens) })
        : t("card.tokensPlain", { cost: fmtMoney(w.cost), n: fmtTokens(w.tokens) })
      : t("card.noData");
  const warn = key === "last30" ? unpricedWarn(sp) : "";
  return `
    <div class="metric-text spend-row" data-spend="${escapeHtml(providerId)}|${key}">
      <span>${escapeHtml(displayMetricLabel(label))} ${warn}</span>
      <span class="detail">${text}</span>
    </div>`;
}

/// One card row addressed by its layout key. The key rides on the row's
/// root element as data-row so an in-card pointer drag can address it;
/// every renderer below returns a <div> root.
function renderItem(s: Snapshot, spend: ProviderSpend | undefined, key: string): string {
  let html: string;
  if (key === TREND_KEY) {
    html = spend ? renderTrend(spend) : "";
  } else {
    const spendKey = SPEND_KEYS.find(([label]) => label === key);
    if (spendKey) {
      html = spend ? renderSpendRow(s.id, spendKey[0], spendKey[1], spend[spendKey[1]], spend) : "";
    } else {
      const metric = s.metrics.find((m) => m.label === key);
      html = metric ? renderMetric(metric, s.id) : "";
    }
  }
  return html.replace("<div", `<div data-row="${escapeHtml(key)}"`);
}

/// Account-scoped cards (claude@<hash>) inherit their family's chrome —
/// icon, quick links — while keeping their own identity everywhere else.
function providerFamily(id: string): string {
  return id.split("@")[0];
}

/// One/New API is two-level: family id `onenewapi` hides every key card.
/// Claude/Codex extra accounts stay independent of the bare family id.
function isCardDisabled(id: string, disabled: string[] = config.disabled): boolean {
  if (disabled.includes(id)) return true;
  const fam = providerFamily(id);
  return (fam === "onenewapi" || fam === "sub2api") && disabled.includes(fam);
}

/// True when this layout key can actually paint a row right now.
function canRenderMinimal(s: Snapshot, spend: ProviderSpend | undefined, key: string): boolean {
  if (key === TREND_KEY) return Boolean(spend?.trend.some((v) => v > 0));
  if (SPEND_KEYS.some(([label]) => label === key)) return Boolean(spend);
  return s.metrics.some((m) => m.label === key);
}

/// The one row a card keeps in minimal view: a visible starred meter,
/// else the first visible progress meter, else the status word.
function minimalItemKey(s: Snapshot): string | null {
  const L =
    providerFamily(s.id) === "sub2api"
      ? sub2ApiLiveLayout(s.metrics, providerLayout(s.id))
      : providerLayout(s.id);
  const spend = spendFor(s.id);
  const visible = L.metricOrder.filter(
    (k) => !L.hidden.includes(k) && canRenderMinimal(s, spend, k),
  );
  const starred = L.starred.find((k) => visible.includes(k));
  if (starred) return starred;
  const progress = visible.find((k) =>
    s.metrics.some((m) => m.label === k && m.kind === "progress"),
  );
  if (progress) return progress;
  // Balance / credits / Used / spend rows have no progress meter.
  // Show that first visible value instead of collapsing the card to "ok".
  return visible[0] ?? null;
}

/// Local source base ids whose spend comes from app logs on this
/// machine — a no_credentials quota snapshot may still show that
/// spend. Raw base ids only, so account-scoped ids (`claude@…`) can
/// never take the branch.
const LOCAL_SPEND_CARDS = new Set([
  "claude", "codex", "opencode", "grok", "devin", "droid", "antigravity",
  "deepseek", "hermes", "stepfun", "minimax", "kimi", "qwen", "aihubmix",
]);

function renderCard(s: Snapshot): string {
  const plan = s.plan ? `<span class="plan">${escapeHtml(providerFamily(s.id) === "sub2api" ? displayMetricDetail(s.plan) : s.plan)}</span>` : "";
  const icon = PROVIDER_ICONS[s.id] ?? PROVIDER_ICONS[providerFamily(s.id)] ?? "";
  const muted = s.status === "ok" ? "" : " muted";

  let body: string;
  let caret = "";
  // An enabled local-source card with real local spend keeps its spend
  // rows even when the quota credential is missing — BYOK usage on the
  // app belongs on its card either way. Only local spend/trend keys
  // render there (no quota meters to guess at) and the
  // missing-credentials notice stays visible alongside. `estimated`
  // entries are excluded: on the Grok card a merged desktop-app export
  // marks the whole entry remote-derived, which must not surface after
  // sign-out — pure Grok CLI totals still qualify. The spend shown is
  // real backend rows — never spendFor's synthetic quiet-month block.
  const localSpend = lastSpend.find((sp) => sp.id === s.id && !sp.estimated);
  const keylessSpend =
    s.status === "no_credentials" &&
    LOCAL_SPEND_CARDS.has(s.id) &&
    Boolean(localSpend);
  const refreshLogin = s.id === "minimax" && s.login_refresh_needed;
  const notice = refreshLogin || s.status !== "ok"
    ? `<p class="placeholder">${escapeHtml(refreshLogin ? t("card.minimaxRefresh") : s.error ?? t("card.notConnected"))}</p>`
    : "";
  if (s.status === "ok" || keylessSpend) {
    const L = providerFamily(s.id) === "sub2api" ? sub2ApiLiveLayout(s.metrics, providerLayout(s.id)) : providerLayout(s.id);
    const spend = keylessSpend ? localSpend : spendFor(s.id);
    const spendKey = (k: string) =>
      k === TREND_KEY || SPEND_KEYS.some(([label]) => label === k);
    if (config.minimal) {
      let key: string | null;
      if (keylessSpend) {
        const visibleSpend = L.metricOrder.filter(
          (k) => !L.hidden.includes(k) && spendKey(k) && canRenderMinimal(s, spend, k),
        );
        key = L.starred.find((k) => visibleSpend.includes(k)) ?? visibleSpend[0] ?? null;
      } else {
        key = minimalItemKey(s);
      }
      body = notice + (key
        ? renderItem(s, spend, key)
        : keylessSpend ? "" : `<p class="placeholder">${escapeHtml(s.status)}</p>`);
    } else {
      const visible = L.metricOrder.filter(
        (k) => !L.hidden.includes(k) && (!keylessSpend || spendKey(k)),
      );
      const always = visible.filter((k) => !L.onDemand.includes(k));
      const onDemand = visible.filter((k) => L.onDemand.includes(k));

      body = notice + always.map((k) => renderItem(s, spend, k)).join("");
      const onDemandHtml = onDemand.map((k) => renderItem(s, spend, k)).join("");
      if (onDemandHtml.trim()) {
        const anim = L.expanded && animateExpandId === s.id ? " anim" : "";
        caret = `
        <button class="card-caret${L.expanded ? " expanded" : ""}" data-caret="${escapeHtml(s.id)}" title="${L.expanded ? t("card.showLess") : t("card.showMore")}"><svg class="caret-svg" viewBox="0 0 24 24" width="12" height="12" aria-hidden="true"><path d="M6 9l6 6 6-6" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/></svg></button>
        ${L.expanded ? `<div class="on-demand${anim}">${onDemandHtml}</div>` : ""}`;
      }
    }
  } else {
    body = notice;
  }

  const stale = s.stale
    ? `<span class="stale" title="${escapeHtml(staleHelp(s))}">${escapeHtml(t("card.outdated"))}</span>`
    : "";
  const family = providerFamily(s.id);
  const dashUrl = (s.dashboard_url ?? "").trim();
  const dashOk = /^https?:\/\//i.test(dashUrl);
  // A Qwen Token Plan card carries QwenCloud's usage page; the static
  // Coding Plan link points at a different product's console.
  const staticLinks =
    dashOk && family === "qwen" ? [] : (PROVIDER_LINKS[s.id] ?? PROVIDER_LINKS[family] ?? []);
  const linkItems = dashOk
    ? [{ label: "Dashboard", url: dashUrl }, ...staticLinks.filter((l) => l.label !== "Dashboard")]
    : staticLinks;
  const links = linkItems
    .filter((l) => l.label !== "API" || s.metrics.some((m) => m.label === "API"))
    .map((l) => `<button class="quick-link" data-link="${escapeHtml(l.url)}">${escapeHtml(displayLinkLabel(l.label))}</button>`)
    .join("<span class='quick-sep'>·</span>");
  const linksRow = config.minimal || !links ? "" : `<div class="quick-links">${links}</div>`;
  const share =
    !config.minimal && s.status === "ok"
      ? `<button class="share-btn" data-share="${escapeHtml(s.id)}" title="${escapeHtml(t("card.share"))}">⧉</button>`
      : "";
  const planChip = plan;
  return `
    <article class="provider${muted}" data-provider="${escapeHtml(s.id)}">
      <div class="provider-head">
        <span class="provider-icon drag-handle" title="${escapeHtml(t("card.drag"))}">${icon || '<span class="grip-glyph">⠿</span>'}</span>
        <span class="provider-name">${escapeHtml(s.name)}</span>
        ${planChip}
        ${stale}
        <span class="spacer"></span>
        ${share}
      </div>
      <div class="card-panel">
        ${body}
        ${linksRow}
        ${caret}
      </div>
    </article>`;
}

function orderedSnapshots(): Snapshot[] {
  const order = config.layout?.providerOrder ?? [];
  // Disabled providers disappear immediately — not on the next fetch.
  return lastSnapshots.filter((s) => !isCardDisabled(s.id)).sort((a, b) => {
    const ia = order.indexOf(a.id);
    const ib = order.indexOf(b.id);
    if (ia !== -1 && ib !== -1) return ia - ib;
    return rankSnapshot(a) - rankSnapshot(b);
  });
}

// The ring is built from annular wedges (like the Mac's SectorMark chart):
// radial-cut ends with softly rounded corners and angular gaps, so tiny
// spenders stay thin slivers instead of ballooning to a round-cap dot.
const TAU = Math.PI * 2;
const DONUT_OUT = 44; // outer radius
const DONUT_IN = 30; // inner radius — 14 thick, centered on r=37
const DONUT_PAD = 2.2 / 37; // angular gap between neighbors (~2px mid-ring)
const DONUT_MIN = 0.07; // slimmest visible sliver (~2.6px mid-ring)

type DonutEntry = {
  s: ProviderSpend;
  w: SpendWindow;
  /// Present on the synthetic "Others" entry: the folded-in providers,
  /// largest first, for the hover breakdown.
  parts?: { name: string; w: SpendWindow }[];
  /// The dollar bar the parts fell under (period-specific).
  foldLimit?: number;
};

const OTHERS_ID = "__others__";
/// Providers under this many dollars (in the visible window) fold into
/// one "Others" wedge; hovering it lists who spent what. The bar scales
/// with the period — a day's ring earns a slice at $5, a month's at $10.
function othersFoldUsd(tab: SpendTab): number {
  return tab === "last30" ? 10 : 5;
}

function donutEntries(tab: SpendTab): DonutEntry[] {
  const all: DonutEntry[] = lastSpend
    .filter((s) => !isCardDisabled(s.id)) // disabled = gone everywhere
    .map((s) => ({ s, w: s[tab] }))
    // Membership, order, and wedge share all follow the active metric so
    // the legend ranking always matches the ring (cost keeps a half-cent
    // noise floor).
    .filter((e) =>
      config.spendMetric === "tokens"
        ? e.w.tokens > 0
        : config.spendMetric === "mtok"
          ? e.w.tokens > 0 && e.w.cost > 0.005
          : e.w.cost > 0.005,
    )
    .sort((a, b) => spendVal(b.w) - spendVal(a.w));

  // Small spenders fold into a single "Others" wedge — even a lone one,
  // so under-threshold providers never claim their own legend row. Only
  // exception: at least one named provider must remain, because an
  // all-Others ring says nothing.
  const limit = othersFoldUsd(tab);
  const small = all.filter((e) => e.w.cost < limit);
  if (small.length === 0 || small.length === all.length) return all;

  const others: DonutEntry = {
    s: {
      id: OTHERS_ID,
      name: t("spend.others"),
    } as ProviderSpend,
    w: {
      cost: small.reduce((sum, e) => sum + e.w.cost, 0),
      tokens: small.reduce((sum, e) => sum + e.w.tokens, 0),
      models: [],
    },
    parts: small.map((e) => ({ name: e.s.name, w: e.w })),
    foldLimit: limit,
  };
  return [...all.filter((e) => e.w.cost >= limit), others].sort(
    (a, b) => spendVal(b.w) - spendVal(a.w),
  );
}

/// The donut meters dollars or raw tokens — a click on the ring toggles.
function spendVal(w: SpendWindow): number {
  if (config.spendMetric === "tokens") return w.tokens;
  if (config.spendMetric === "mtok") return w.tokens > 0 ? w.cost / (w.tokens / 1e6) : 0;
  return w.cost;
}

/// Dollar-rate figure: two decimals under $1k, abbreviated above.
function fmtRate(v: number): string {
  return v < 1000 ? `$${v.toFixed(2)}` : fmtMoney(v);
}

/// The ring's two-line center (and its hover text) for the active metric.
/// Cost/MTok is the overall average — total dollars over total megatokens —
/// not a sum of per-provider rates.
function spendCenter(entries: DonutEntry[]): { primary: string; sub: string; exact: string } {
  if (config.spendMetric === "mtok") {
    const cost = entries.reduce((s, e) => s + e.w.cost, 0);
    const mtok = entries.reduce((s, e) => s + e.w.tokens, 0) / 1e6;
    const rate = mtok > 0 ? cost / mtok : 0;
    return { primary: fmtRate(rate), sub: "$/MTok", exact: `${fmtRate(rate)}/MTok average` };
  }
  if (config.spendMetric === "tokens") {
    const tokens = entries.reduce((s, e) => s + e.w.tokens, 0);
    return { primary: fmtTokens(tokens), sub: t("spend.centerTokens"), exact: t("card.tokens", { n: fmtTokens(tokens) }) };
  }
  const c = entries.reduce((s, e) => s + e.w.cost, 0);
  return { primary: fmtMoney(c), sub: t("spend.metric.cost"), exact: `$${c.toFixed(2)}` };
}

/// The metric a click (or right-click, reversed) moves to next — the Mac
/// menu's order: Cost, Cost/MTok, Tokens.
function nextSpendMetric(back: boolean): "cost" | "tokens" | "mtok" {
  const order: ("cost" | "tokens" | "mtok")[] = ["cost", "mtok", "tokens"];
  const i = order.indexOf(config.spendMetric);
  return order[(i + (back ? order.length - 1 : 1)) % order.length];
}

const METRIC_NAMES = { cost: "spend.metric.cost", mtok: "spend.metric.mtok", tokens: "spend.metric.tokens" } as const;

function fmtSpendVal(w: SpendWindow): string {
  if (config.spendMetric === "tokens") return fmtTokens(w.tokens);
  if (config.spendMetric === "mtok") return `${fmtRate(spendVal(w))}/MTok`;
  return fmtMoney(w.cost);
}

/// Angular extent per provider (slivers lifted to stay visible), shared by
/// the initial render and the tab-switch morph. Angles run clockwise from
/// 12 o'clock; the first gap straddles the top like the Mac's ring.
function donutGeometry(entries: DonutEntry[]): { total: number; geo: Map<string, { a0: number; a1: number }> } {
  const total = entries.reduce((sum, e) => sum + spendVal(e.w), 0);
  const spenders = entries.filter((e) => spendVal(e.w) > 0);
  const geo = new Map<string, { a0: number; a1: number }>();
  if (spenders.length === 0 || total <= 0) return { total, geo };
  if (spenders.length === 1) {
    geo.set(spenders[0].s.id, { a0: 0, a1: TAU });
    return { total, geo };
  }
  const avail = TAU - spenders.length * DONUT_PAD;
  const spans = spenders.map((e) => (spendVal(e.w) / total) * avail);
  let excess = 0;
  for (let i = 0; i < spans.length; i++) {
    if (spans[i] < DONUT_MIN) {
      excess += DONUT_MIN - spans[i];
      spans[i] = DONUT_MIN;
    }
  }
  if (excess > 0) {
    const big = spans.indexOf(Math.max(...spans));
    spans[big] = Math.max(DONUT_MIN, spans[big] - excess);
  }
  let a = DONUT_PAD / 2;
  spenders.forEach((e, i) => {
    geo.set(e.s.id, { a0: a, a1: a + spans[i] });
    a += spans[i] + DONUT_PAD;
  });
  return { total, geo };
}

function donutPt(r: number, a: number): string {
  return `${(48 + r * Math.sin(a)).toFixed(2)} ${(48 - r * Math.cos(a)).toFixed(2)}`;
}

/// SVG path for one annular sector with rounded corners (d3-arc style).
/// A full-circle span comes back as a two-ring evenodd annulus instead.
function sectorPath(a0: number, a1: number): string {
  const span = a1 - a0;
  if (span >= TAU - 0.0001) {
    const ring = (r: number, sweep: number) =>
      `M ${donutPt(r, 0)} A ${r} ${r} 0 1 ${sweep} ${donutPt(r, Math.PI)} A ${r} ${r} 0 1 ${sweep} ${donutPt(r, TAU)} Z`;
    return `${ring(DONUT_OUT, 1)} ${ring(DONUT_IN, 0)}`;
  }
  // Corner radius shrinks on thin slivers so the roundings never overlap.
  const s = Math.sin(span / 2);
  const rc = Math.max(
    0.2,
    Math.min(3, (DONUT_OUT - DONUT_IN) / 2, (DONUT_IN * s) / (1 - s), (DONUT_OUT * s) / (1 + s)),
  );
  const f1 = Math.asin(rc / (DONUT_OUT - rc)); // angle eaten by an outer corner
  const f0 = Math.asin(rc / (DONUT_IN + rc)); // …and by an inner corner
  const d1 = Math.sqrt((DONUT_OUT - rc) ** 2 - rc * rc); // corner tangents on the radial cuts
  const d0 = Math.sqrt((DONUT_IN + rc) ** 2 - rc * rc);
  return [
    `M ${donutPt(d1, a0)}`,
    `A ${rc} ${rc} 0 0 1 ${donutPt(DONUT_OUT, a0 + f1)}`,
    `A ${DONUT_OUT} ${DONUT_OUT} 0 ${span - 2 * f1 > Math.PI ? 1 : 0} 1 ${donutPt(DONUT_OUT, a1 - f1)}`,
    `A ${rc} ${rc} 0 0 1 ${donutPt(d1, a1)}`,
    `L ${donutPt(d0, a1)}`,
    `A ${rc} ${rc} 0 0 1 ${donutPt(DONUT_IN, a1 - f0)}`,
    `A ${DONUT_IN} ${DONUT_IN} 0 ${span - 2 * f0 > Math.PI ? 1 : 0} 0 ${donutPt(DONUT_IN, a0 + f0)}`,
    `A ${rc} ${rc} 0 0 1 ${donutPt(d0, a0)}`,
    "Z",
  ].join(" ");
}

/// Hover nudges a wedge outward along its bisector, Mac-style.
function donutPop(g: { a0: number; a1: number }): { tx: string; ty: string } {
  const mid = (g.a0 + g.a1) / 2;
  return { tx: `${(2.5 * Math.sin(mid)).toFixed(2)}px`, ty: `${(-2.5 * Math.cos(mid)).toFixed(2)}px` };
}

/// Hover text for the "Others" wedge/row: who's inside and what each spent.
function othersBreakdown(e: DonutEntry): string {
  if (!e.parts) return "";
  return (
    `${t("spend.underEach", { limit: e.foldLimit ?? 1 })}\n` +
    e.parts.map((p) => `${p.name}  ${fmtSpendVal(p.w)}`).join("\n")
  );
}

function legendHtml(entries: DonutEntry[]): string {
  return entries
    .map(
      (e) => `
        <div class="legend-row" data-pid="${escapeHtml(e.s.id)}"${e.parts ? ` title="${escapeHtml(othersBreakdown(e))}"` : ""}>
          <span class="dot" style="background:${spendColor(e.s.id)}"></span>
          <span class="legend-name">${escapeHtml(e.s.name)}</span>
          <span class="legend-val">${fmtSpendVal(e.w)}</span>
        </div>`,
    )
    .join("");
}

/// Tab switch morphs the existing arcs in place (identity-keyed per
/// provider, CSS-transitioned) instead of rebuilding the card.
function switchSpendTab(tab: SpendTab): void {
  spendTab = tab;
  void patchConfig({ spendTab });
  const card = document.querySelector<HTMLElement>(".total-spend");
  const paths = card ? Array.from(card.querySelectorAll<SVGPathElement>("path.seg")) : [];
  const entries = donutEntries(tab);
  const { geo } = donutGeometry(entries);
  // Wedge paths share one command structure so CSS can tween `d`; a
  // full-circle annulus doesn't, so single-spender states rebuild instead.
  const morphable =
    card &&
    paths.length > 0 &&
    geo.size >= 2 &&
    paths.every((p) => !p.dataset.full) &&
    [...geo.keys()].every((id) => paths.some((p) => p.dataset.pid === id));
  if (!morphable) {
    renderAll();
    return;
  }
  const entryById = new Map(entries.map((en) => [en.s.id, en]));
  for (const p of paths) {
    const g = geo.get(p.dataset.pid ?? "");
    if (g) {
      const pop = donutPop(g);
      p.style.opacity = "1";
      p.style.setProperty("d", `path("${sectorPath(g.a0, g.a1)}")`);
      p.style.setProperty("--tx", pop.tx);
      p.style.setProperty("--ty", pop.ty);
    } else {
      p.style.opacity = "0";
    }
    // The Others wedge bakes its breakdown into an SVG <title>; the legend
    // rebuilds below but this child wouldn't, so sync it to the new period
    // (and drop it from any wedge that no longer carries a breakdown).
    const en = entryById.get(p.dataset.pid ?? "");
    const text = en?.parts ? othersBreakdown(en) : "";
    const t = p.querySelector("title");
    if (text) {
      if (t) {
        t.textContent = text;
      } else {
        const nt = document.createElementNS("http://www.w3.org/2000/svg", "title");
        nt.textContent = text;
        p.appendChild(nt);
      }
    } else if (t) {
      t.remove();
    }
  }
  const totalEl = card.querySelector(".donut-total");
  const center = spendCenter(entries);
  if (totalEl) totalEl.textContent = center.primary;
  const legend = card.querySelector(".legend");
  if (legend) legend.innerHTML = legendHtml(entries);
  card.querySelectorAll(".tab").forEach((t) => {
    t.classList.toggle("active", t.getAttribute("data-tab") === tab);
  });
  const wrap = card.querySelector<HTMLElement>(".donut-wrap");
  if (wrap) {
    wrap.title = t("spend.clickTip", {
      exact: center.exact,
      next: t(`spend.metric.${nextSpendMetric(false)}`),
    });
  }
}

function renderTotalSpend(): string {
  if (!config.showTotalSpend) return "";
  const entries = donutEntries(spendTab);
  if (lastSpend.length === 0) {
    // Quiet state instead of a missing card — on a fresh PC the donut only
    // appears after a CLI (Claude Code, Codex, Grok…) has logged some usage.
    const note = spendLoaded ? t("spend.emptyFirst") : t("spend.scanning");
    return `
      <article class="provider total-spend">
        <div class="provider-head">
          <span class="provider-name">${escapeHtml(t("spend.title"))}</span>
        </div>
        <div class="card-panel"><p class="placeholder" style="margin:4px 0">${note}</p></div>
      </article>`;
  }

  const { geo } = donutGeometry(entries);
  const segments = entries
    .filter((e) => geo.has(e.s.id))
    .map((e) => {
      const g = geo.get(e.s.id)!;
      const pop = donutPop(g);
      const full = g.a1 - g.a0 >= TAU - 0.0001 ? ` data-full="1"` : "";
      const hint = e.parts ? `<title>${escapeHtml(othersBreakdown(e))}</title>` : "";
      return `<path class="seg" data-pid="${escapeHtml(e.s.id)}"${full} fill-rule="evenodd"
        d="${sectorPath(g.a0, g.a1)}" style="fill:${spendColor(e.s.id)};--tx:${pop.tx};--ty:${pop.ty}">${hint}</path>`;
    })
    .join("");

  const legend = legendHtml(entries);

  const tab = (id: SpendTab, label: string) =>
    `<button class="tab${spendTab === id ? " active" : ""}" data-tab="${id}">${label}</button>`;

  const center = spendCenter(entries);
  const exact = t("spend.clickTip", {
    exact: center.exact,
    next: t(METRIC_NAMES[nextSpendMetric(false)]),
  });
  // An empty window still draws the ring — a zeroed track with $0.00 in the
  // center — so the card doesn't collapse to bare text between periods.
  const body = entries.length
    ? `
      <div class="donut-wrap" title="${escapeHtml(exact)}">
        <svg width="96" height="96" viewBox="0 0 96 96">
          ${segments}
          <text class="donut-total" x="48" y="50" text-anchor="middle" font-size="14" font-weight="600">${center.primary}</text>
          <text class="donut-sub" x="48" y="62" text-anchor="middle" font-size="8">${center.sub}</text>
        </svg>
        <div class="legend">${legend}</div>
      </div>`
    : `
      <div class="donut-wrap donut-empty" title="${escapeHtml(t("spend.emptyPeriodTip"))}">
        <svg width="96" height="96" viewBox="0 0 96 96">
          <path class="seg donut-zero" data-full="1" fill-rule="evenodd" d="${sectorPath(0, TAU)}"/>
          <text class="donut-total" x="48" y="50" text-anchor="middle" font-size="14" font-weight="600">${center.primary}</text>
          <text class="donut-sub" x="48" y="62" text-anchor="middle" font-size="8">${center.sub}</text>
        </svg>
        <div class="legend"><p class="placeholder" style="margin:0">${escapeHtml(t("spend.emptyPeriod"))}</p></div>
      </div>`;

  const contributors = lastSpend.map((s) => s.name).join(", ");
  return `
    <article class="provider total-spend">
      <div class="provider-head">
        <span class="provider-name">${escapeHtml(t("spend.title"))}</span>
        <span class="info" title="${escapeHtml(t("spend.info", { names: contributors }))}">&#9432;</span>
        <span class="spacer"></span>
        <button class="share-btn" data-share="__total__" title="${escapeHtml(t("card.share"))}">⧉</button>
      </div>
      <div class="card-panel">
        <div class="tabs">
          ${tab("today", t("spend.today"))}${tab("yesterday", t("spend.yesterday"))}${tab("last30", t("spend.days30"))}
        </div>
        ${body}
      </div>
    </article>`;
}

// ---------------------------------------------------------------------------
// Footer update flow — check on launch and every popover open; the backend
// also checks at launch and every 4 h. The version stamp becomes "Checking
// for updates…" and then an Update button on a hit.
// ---------------------------------------------------------------------------

let buildText = "";
let updateVersion: string | null = null;
let checkingUpdate = false;
let updateCheckError: string | null = null;
let reportUpdateCheckError = false;

function clearUpdateCheckError(): void {
  if (!updateCheckError) return;
  const status = document.querySelector("#status");
  if (status?.textContent === updateCheckError) status.textContent = "";
  updateCheckError = null;
}

function renderBuildInfo(): void {
  const el = document.querySelector<HTMLElement>("#build-info");
  if (!el) return;
  if (updateVersion) {
    if (document.querySelector("#update-btn")) return;
    const version = updateVersion;
    const btn = document.createElement("button");
    btn.id = "update-btn";
    btn.textContent = t("update.to", { version });
    btn.addEventListener("click", () => {
      btn.textContent = t("update.installing");
      btn.disabled = true;
      // On success the app restarts, so only the failure path matters:
      // re-enable the button and surface the reason.
      invoke("install_update").catch((err) => {
        btn.textContent = t("update.retry", { version });
        btn.disabled = false;
        const status = document.querySelector("#status");
        if (status) status.textContent = t("footer.updateFailed", { err: String(err) });
      });
    });
    el.replaceChildren(btn);
  } else if (updateCheckError) {
    const btn = document.createElement("button");
    btn.id = "update-check-retry";
    btn.textContent = t("update.checkRetry");
    btn.addEventListener("click", () => void checkForUpdate(true));
    el.replaceChildren(btn);
  } else {
    el.textContent = checkingUpdate ? t("update.check") : buildText;
  }
}

async function checkForUpdate(showError = false): Promise<void> {
  if (updateVersion) return;
  if (showError) reportUpdateCheckError = true;
  if (checkingUpdate) return;
  clearUpdateCheckError();
  checkingUpdate = true;
  renderBuildInfo();
  try {
    // Only ever upgrade knowledge: a null result must not erase a version
    // the background checker announced while this check was in flight.
    const v = await invoke<string | null>("check_update");
    if (v) updateVersion = v;
  } catch (err) {
    if (reportUpdateCheckError && !updateVersion) {
      updateCheckError = t("footer.updateCheckFailed", { err: String(err) });
      const status = document.querySelector("#status");
      if (status && !configSaveError) status.textContent = updateCheckError;
    }
  }
  reportUpdateCheckError = false;
  checkingUpdate = false;
  renderBuildInfo();
}

// ---------------------------------------------------------------------------
// Share cards — the live card element rasterized to PNG on the clipboard
// ---------------------------------------------------------------------------

/// Copy a card exactly as it appears on screen: serialize the live card
/// element plus the app stylesheet into an SVG <foreignObject> and
/// rasterize it at 2x. Whatever the card renders — donut, tabs, trend
/// bars, future rows — the copied image matches automatically, instead
/// of a hand-drawn approximation that drifts from the real UI.
/// In-app replacement for window.confirm: the native dialog renders as a
/// bare "localhost says" browser popup, which has no place in a glass UI.
/// Resolves true on confirm; Esc, the ✕, backdrop clicks, and Cancel all
/// resolve false. The keydown listener runs in the capture phase and stops
/// propagation so the app's global Esc (close panels) stays out of it.
/// Cancels the open appConfirm dialog, if any. The popover hides on focus
/// loss with the dialog still in the DOM — reopening must not resurface a
/// stale question, so the reopen routine dismisses it like Esc would.
let dismissConfirm: (() => void) | null = null;

function appConfirm(opts: {
  title: string;
  message: string;
  confirmLabel: string;
  danger?: boolean;
}): Promise<boolean> {
  return new Promise((resolve) => {
    const overlay = document.createElement("div");
    overlay.id = "confirm-overlay";
    overlay.innerHTML = `
      <div id="confirm-box" role="dialog" aria-modal="true">
        <h3>${escapeHtml(opts.title)}</h3>
        <p>${escapeHtml(opts.message)}</p>
        <div id="confirm-actions">
          <button id="confirm-cancel" type="button">${escapeHtml(t("dialog.cancel"))}</button>
          <button id="confirm-ok" type="button" class="${opts.danger ? "danger" : ""}">${escapeHtml(opts.confirmLabel)}</button>
        </div>
      </div>`;
    const done = (ok: boolean) => {
      dismissConfirm = null;
      document.removeEventListener("keydown", onKey, true);
      overlay.remove();
      resolve(ok);
    };
    dismissConfirm = () => done(false);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        done(false);
      }
    };
    overlay.addEventListener("click", (e) => {
      if (e.target === overlay) done(false);
    });
    overlay.querySelector("#confirm-cancel")!.addEventListener("click", () => done(false));
    overlay.querySelector("#confirm-ok")!.addEventListener("click", () => done(true));
    document.addEventListener("keydown", onKey, true);
    document.body.appendChild(overlay);
    overlay.querySelector<HTMLButtonElement>("#confirm-ok")!.focus();
  });
}

// ---------------------------------------------------------------------------
// Changelog — "What's new" after an update + the Settings viewer
// ---------------------------------------------------------------------------

interface ChangelogSection {
  version: string;
  date: string;
  body: string;
}

/// CHANGELOG.md split into per-version sections, newest first. The
/// "Unreleased" section is skipped — a shipped build's own notes carry its
/// version header (release retitles Unreleased), so users only ever see
/// released entries.
function parseChangelog(): ChangelogSection[] {
  const sections: ChangelogSection[] = [];
  for (const block of changelogRaw.split(/^## /m).slice(1)) {
    const nl = block.indexOf("\n");
    const header = block.slice(0, nl).trim();
    if (/^unreleased$/i.test(header)) continue;
    const m = header.match(/^([\d.]+)\s*—\s*(.+)$/);
    sections.push({
      version: m ? m[1] : header,
      date: m ? m[2] : "",
      body: block.slice(nl + 1).trim(),
    });
  }
  return sections;
}

/// Markdown-lite for changelog bodies: ### subheads, - bullets (with hanging
/// continuation lines), plain paragraphs, **bold**, `code`. Bullets and
/// paragraphs accumulate as raw markdown and are transformed only on flush,
/// so a bold/code span wrapped across the file's ~70-column lines still
/// matches. Input is escaped before any markup is applied, so the changelog
/// can never inject HTML.
function renderChangelogBody(md: string): string {
  const inline = (s: string) =>
    escapeHtml(s)
      .replace(/\*\*(.+?)\*\*/g, "<strong>$1</strong>")
      .replace(/`([^`]+)`/g, "<code>$1</code>");
  let html = "";
  let items: string[] = [];
  let para = "";
  const flushItems = () => {
    if (items.length) html += `<ul>${items.map((i) => `<li>${inline(i)}</li>`).join("")}</ul>`;
    items = [];
  };
  const flushPara = () => {
    if (para) html += `<p>${inline(para)}</p>`;
    para = "";
  };
  for (const line of md.split("\n")) {
    if (line.startsWith("### ")) {
      flushItems();
      flushPara();
      html += `<h5>${escapeHtml(line.slice(4).trim())}</h5>`;
    } else if (line.startsWith("- ")) {
      flushPara();
      items.push(line.slice(2));
    } else if (/^\s+\S/.test(line) && items.length) {
      items[items.length - 1] += " " + line.trim();
    } else if (line.trim()) {
      flushItems();
      para += (para ? " " : "") + line.trim();
    } else {
      flushPara();
    }
  }
  flushItems();
  flushPara();
  return html;
}

/// Same lifecycle as dismissConfirm: the popover reopen routine clears a
/// stale dialog left behind by hide-on-focus-loss.
let dismissWhatsNew: (() => void) | null = null;

/// Card-styled scrollable dialog listing changelog sections. Esc, backdrop
/// clicks (anywhere outside the card), and the Got it button all dismiss.
function showChangelogDialog(title: string, sections: ChangelogSection[]): void {
  dismissWhatsNew?.();
  const overlay = document.createElement("div");
  overlay.id = "whatsnew-overlay";
  const list = sections
    .map(
      (s) =>
        `<section><h4>v${escapeHtml(s.version)}${
          s.date ? `<span>${escapeHtml(s.date)}</span>` : ""
        }</h4>${renderChangelogBody(s.body)}</section>`,
    )
    .join("");
  overlay.innerHTML = `
    <div id="whatsnew-box" role="dialog" aria-modal="true">
      <h3>${escapeHtml(title)}</h3>
      <div id="whatsnew-body">${list}</div>
      <div id="whatsnew-actions">
        <button id="whatsnew-ok" type="button">${escapeHtml(t("dialog.gotIt"))}</button>
      </div>
    </div>`;
  const done = () => {
    dismissWhatsNew = null;
    document.removeEventListener("keydown", onKey, true);
    overlay.remove();
  };
  dismissWhatsNew = done;
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      done();
    }
  };
  overlay.addEventListener("click", (e) => {
    if (e.target === overlay) done();
  });
  overlay.querySelector("#whatsnew-ok")!.addEventListener("click", done);
  document.addEventListener("keydown", onKey, true);
  document.body.appendChild(overlay);
}

/// The sections a just-updated install hasn't seen yet (newest first,
/// capped), or null when there's nothing to announce. Marks the current
/// version as seen immediately so the dialog can only ever appear once per
/// version, even if it's dismissed by closing the popover.
let appVersion = "";
let pendingWhatsNew: ChangelogSection[] | null = null;

function computeWhatsNew(version: string): ChangelogSection[] | null {
  const last = config.lastSeenVersion;
  if (last === version) return null;
  void patchConfig({ lastSeenVersion: version });
  const all = parseChangelog();
  if (!last) {
    // First run with this feature. An install that already dismissed the
    // welcome card is an *update* — show the new version's notes. A true
    // fresh install gets the welcome card instead, not two popups. Guard
    // the empty case (e.g. a build whose notes are still Unreleased) —
    // an empty array is truthy and would present a blank dialog.
    const own = config.welcomeDismissed ? all.filter((s) => s.version === version) : [];
    return own.length ? own : null;
  }
  const out: ChangelogSection[] = [];
  for (const s of all) {
    if (s.version === last || out.length >= 5) break;
    out.push(s);
  }
  return out.length ? out : null;
}

// ---------------------------------------------------------------------------
// Star prompt — asks for a GitHub star, at most twice a day
// ---------------------------------------------------------------------------

/// Same lifecycle as dismissConfirm/dismissWhatsNew: the popover reopen
/// routine clears a stale prompt left behind by hide-on-focus-loss.
let dismissStarPrompt: (() => void) | null = null;

/// Local YYYY-MM-DD for the "twice a day" cap — day boundaries follow the
/// user's clock, not UTC.
function starPromptToday(): string {
  const d = new Date();
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

/// A roll that won but hasn't presented yet. An interrupted winning roll
/// records nothing — hiding before the timer fires just wastes the roll.
let starPromptTimer: number | undefined;

/// Eligibility + the random roll: the install must be a few days old, at
/// most twice a day, never within four hours of the last show. Winning
/// only arms the timer — the counters commit in presentStarPrompt, when
/// the dialog is actually appended (a prompt inserted into a hidden
/// webview would burn the budget unseen).
function maybeShowStarPrompt(): void {
  const now = Date.now();
  const today = starPromptToday();
  if (
    config.starPromptDone ||
    !config.firstSeenMs ||
    now - config.firstSeenMs < 3 * 86_400_000 ||
    now - config.starPromptLastMs < 4 * 3_600_000 ||
    (config.starPromptDay === today && config.starPromptDayCount >= 2)
  ) {
    return;
  }
  if (Math.random() >= 0.25) return;
  if (starPromptTimer !== undefined) return; // a roll is already pending
  // After the reveal animation; the guards are re-checked inside.
  starPromptTimer = window.setTimeout(() => {
    starPromptTimer = undefined;
    presentStarPrompt();
  }, 450);
}

/// Small glass dialog: Star on GitHub retires it forever (and opens the
/// repo), "Don't ask again" retires it, Maybe later / Esc / backdrop just
/// close.
function presentStarPrompt(): void {
  // A dialog (or a second prompt) may have presented while the reveal
  // played — never stack. And a hidden window can't see it at all.
  if (document.hidden || dismissConfirm || dismissWhatsNew || dismissStarPrompt) return;
  const today = starPromptToday();
  void patchConfig({
    starPromptLastMs: Date.now(),
    starPromptDay: today,
    starPromptDayCount:
      config.starPromptDay === today ? config.starPromptDayCount + 1 : 1,
  }).catch(() => {});
  const overlay = document.createElement("div");
  overlay.id = "star-overlay";
  overlay.innerHTML = `
    <div id="star-box" role="dialog" aria-modal="true">
      <div class="star-glyph">★</div>
      <h3>${escapeHtml(t("star.title"))}</h3>
      <p>${escapeHtml(t("star.body"))}</p>
      <div id="star-actions">
        <button id="star-go" type="button" class="primary">${escapeHtml(t("star.go"))}</button>
        <button id="star-later" type="button">${escapeHtml(t("star.later"))}</button>
      </div>
      <button id="star-never" type="button" class="linkish">${escapeHtml(t("star.never"))}</button>
    </div>`;
  const done = () => {
    dismissStarPrompt = null;
    document.removeEventListener("keydown", onKey, true);
    overlay.remove();
  };
  dismissStarPrompt = done;
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      done();
    }
  };
  const retire = () => {
    void patchConfig({ starPromptDone: true }).catch(() => {});
    done();
  };
  overlay.addEventListener("click", (e) => {
    if (e.target === overlay) done();
  });
  overlay.querySelector("#star-later")!.addEventListener("click", done);
  overlay.querySelector("#star-never")!.addEventListener("click", retire);
  overlay.querySelector("#star-go")!.addEventListener("click", () => {
    void patchConfig({ starPromptDone: true }).catch(() => {});
    void invoke("open_link", { url: "https://github.com/ItsJazii/pane" }).catch((err) => {
      document.querySelector("#status")!.textContent = t("footer.openLinkFailed", { err: String(err) });
    });
    done();
  });
  document.addEventListener("keydown", onKey, true);
  document.body.appendChild(overlay);
}

function rgbToHsl(r: number, g: number, b: number): [number, number, number] {
  r /= 255; g /= 255; b /= 255;
  const mx = Math.max(r, g, b), mn = Math.min(r, g, b);
  const l = (mx + mn) / 2, d = mx - mn;
  if (!d) return [0, 0, l];
  const sat = l > 0.5 ? d / (2 - mx - mn) : d / (mx + mn);
  const h = mx === r ? ((g - b) / d + (g < b ? 6 : 0)) * 60
    : mx === g ? ((b - r) / d + 2) * 60 : ((r - g) / d + 4) * 60;
  return [h, sat, l];
}
function hslToRgb(h: number, s: number, l: number): [number, number, number] {
  const c = (1 - Math.abs(2 * l - 1)) * s;
  const hp = (((h % 360) + 360) % 360) / 60;
  const x = c * (1 - Math.abs((hp % 2) - 1));
  let r = 0, g = 0, b = 0;
  if (hp < 1) [r, g, b] = [c, x, 0];
  else if (hp < 2) [r, g, b] = [x, c, 0];
  else if (hp < 3) [r, g, b] = [0, c, x];
  else if (hp < 4) [r, g, b] = [0, x, c];
  else if (hp < 5) [r, g, b] = [x, 0, c];
  else [r, g, b] = [c, 0, x];
  const m = l - c / 2;
  return [Math.round((r + m) * 255), Math.round((g + m) * 255), Math.round((b + m) * 255)];
}

/// Match the Rust tray logo. Cache each holiday separately in case Pane
/// stays open through a change of season.
const seasonalIcons = new Map<string, string>();
async function seasonalPaneIcon(season: string): Promise<string> {
  const cached = seasonalIcons.get(season);
  if (cached) return cached;
  const hue = season === "christmas" ? 153 : 25;
  try {
    const img = new Image();
    img.src = paneIcon;
    await img.decode();
    const cv = document.createElement("canvas");
    cv.width = img.width;
    cv.height = img.height;
    const cx = cv.getContext("2d")!;
    cx.drawImage(img, 0, 0);
    const d = cx.getImageData(0, 0, cv.width, cv.height);
    for (let i = 0; i < d.data.length; i += 4) {
      if (!d.data[i + 3]) continue;
      const [h, sat, l] = rgbToHsl(d.data[i], d.data[i + 1], d.data[i + 2]);
      if (h >= 180 && h <= 250 && sat > 0.25) {
        const [r, g, b] = hslToRgb(hue, 0.9, l * 0.75);
        d.data[i] = r; d.data[i + 1] = g; d.data[i + 2] = b;
      }
    }
    cx.putImageData(d, 0, 0);
    const icon = cv.toDataURL("image/png");
    seasonalIcons.set(season, icon);
    return icon;
  } catch {
    return paneIcon;
  }
}

async function shareCard(id: string): Promise<void> {
  const status = document.querySelector("#status")!;
  try {
    const el =
      id === "__total__"
        ? document.querySelector<HTMLElement>("article.total-spend")
        : document.querySelector<HTMLElement>(`article.provider[data-provider="${id}"]`);
    if (!el) return;

    const rect = el.getBoundingClientRect();
    const W = Math.ceil(rect.width);
    const S = 2;
    const PAD = 16; // frame around the card, like the Mac share cards
    const FOOT = 34; // logo + tagline row
    // The tagline row already carries its own breathing room, so the frame
    // under it is thin — otherwise the tagline floats with dead space below.
    const PAD_BOTTOM = 4;

    let css = "";
    for (const sheet of Array.from(document.styleSheets)) {
      try {
        for (const rule of Array.from(sheet.cssRules)) css += rule.cssText + "\n";
      } catch {
        // Inaccessible sheet (shouldn't happen — all styles are bundled).
      }
    }
    // Static rasterization renders CSS animations at time zero, which for
    // the entrance animations means an invisible card. Freeze final state.
    // The body's inherited text styles are re-declared on the wrapper since
    // the snapshot document has no <body>.
    const bodyStyle = getComputedStyle(document.body);
    css +=
      "*{animation:none!important;transition:none!important}" +
      "#snap-root .share-btn{display:none!important}" +
      `#snap-foot{display:flex;align-items:center;justify-content:center;gap:6px;` +
      `height:${FOOT}px;color:var(--muted-foreground);font-size:12px}` +
      "#snap-foot img{width:16px;height:16px;border-radius:4px}";

    const clone = el.cloneNode(true) as HTMLElement;
    clone.style.margin = "0";
    clone.style.width = `${W}px`;
    clone.style.boxSizing = "border-box";

    // Shares are strictly what's on screen: everything the card currently
    // renders — bars, pace hints, the trend, and the On Demand section
    // when it's open — copies as-is. Only interactive chrome (buttons,
    // links, carets, grips) never belongs in an image. (The old "compact
    // composition" for collapsed cards is retired: it dropped the visible
    // trend and pace hints, which read as missing data in the copy.)
    // .snap-card restores the card surface the popover no longer draws
    // (cards sit flat on the background there, panels carry the chrome).
    clone.classList.add("snap-card");
    if (id !== "__total__") {
      clone
        .querySelectorAll(".share-btn, .card-caret, .quick-links, .action-row, .drag-grip, .grip-glyph")
        .forEach((n) => n.remove());
    }

    // The curated clone is shorter than the on-screen card (chrome
    // removed), so measure IT — briefly attached offscreen — instead of
    // sizing the canvas from the original and leaving dead space.
    clone.style.position = "fixed";
    clone.style.left = "-99999px";
    clone.style.top = "0";
    document.body.appendChild(clone);
    const H = Math.ceil(clone.getBoundingClientRect().height);
    clone.remove();
    clone.style.position = "";
    clone.style.left = "";
    clone.style.top = "";
    const W2 = W + PAD * 2;
    const H2 = H + PAD + FOOT + PAD_BOTTOM;
    css +=
      `#snap-root{font-family:${bodyStyle.fontFamily};font-size:${bodyStyle.fontSize};` +
      `color:${bodyStyle.color};letter-spacing:${bodyStyle.letterSpacing};` +
      `background:var(--background);padding:${PAD}px ${PAD}px ${PAD_BOTTOM}px;box-sizing:border-box;` +
      `width:${W2}px;height:${H2}px}`;

    // data-theme / data-density live on <html>; :root of the snapshot
    // document is the <svg>, so the attributes are mirrored there for the
    // :root[data-…] rules to keep matching.
    const root = document.documentElement;
    const season = root.dataset.season;
    const footIcon = season ? await seasonalPaneIcon(season) : paneIcon;
    // "Pane" gets the brand glow only under the season; the wrap happens
    // after escaping, on the standalone word (en/zh/ru taglines all have it).
    const footTagline = season
      ? escapeHtml(t("share.tagline")).replace(/\bPane\b/, '<span class="snap-brand">Pane</span>')
      : escapeHtml(t("share.tagline"));
    const ornament = season === "christmas" ? "snap-tree" : "snap-pumpkin";
    const footOrnament = season ? `<span class="${ornament}"></span>` : "";
    const svgMarkup =
      `<svg xmlns="http://www.w3.org/2000/svg" width="${W2 * S}" height="${H2 * S}" ` +
      `viewBox="0 0 ${W2} ${H2}" data-theme="${root.dataset.theme ?? ""}" ` +
      `data-density="${root.dataset.density ?? ""}" ` +
      `data-season="${season ?? ""}" ` +
      `data-minimal="${root.dataset.minimal ?? "false"}">` +
      `<foreignObject width="${W2}" height="${H2}">` +
      `<div xmlns="http://www.w3.org/1999/xhtml" id="snap-root">` +
      // CDATA so CSS containing XML-special characters (`<`, `&` — e.g. in
      // a content: string) can never malform the snapshot document. A
      // literal "]]>" inside CSS would end the section early, so split it.
      `<style><![CDATA[${css.split("]]>").join("]]]]><![CDATA[>")}]]></style>` +
      new XMLSerializer().serializeToString(clone) +
      `<div id="snap-foot"><img src="${footIcon}" alt="" /><span>${footTagline}</span>${footOrnament}</div>` +
      `</div></foreignObject></svg>`;

    const img = new Image();
    img.src = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svgMarkup)}`;
    await img.decode();

    const canvas = document.createElement("canvas");
    canvas.width = W2 * S;
    canvas.height = H2 * S;
    const ctx = canvas.getContext("2d")!;
    ctx.drawImage(img, 0, 0);

    const dataUrl = canvas.toDataURL("image/png");
    const pngBase64 = dataUrl.slice(dataUrl.indexOf(",") + 1);
    await invoke("copy_share_image", { pngBase64 });
    status.textContent = t("footer.copied");
  } catch (err) {
    status.textContent = t("footer.shareFailed", { err: String(err) });
  }
}

// ---------------------------------------------------------------------------
// Liquid glass lens (prasen.dev original). A rounded-rect signed-distance
// field drives the displacement map, so refraction is concentrated at the
// rim while the center stays optically flat — like iOS Liquid Glass.
// ---------------------------------------------------------------------------

function generateLensMap(w: number, h: number): string | null {
  const canvas = document.createElement("canvas");
  canvas.width = w;
  canvas.height = h;
  const ctx = canvas.getContext("2d");
  if (!ctx) return null;
  const img = ctx.createImageData(w, h);
  const data = img.data;
  const cx = w / 2;
  const cy = h / 2;
  const radius = Math.min(w, h) / 2;
  const halfW = Math.max(w / 2 - radius, 0);
  const halfH = Math.max(h / 2 - radius, 0);
  const rim = 1.1 * radius; // bend zone width, measured inward from the edge
  let i = 0;
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      const ax = x + 0.5 - cx;
      const ay = y + 0.5 - cy;
      const px = Math.abs(ax) - halfW;
      const py = Math.abs(ay) - halfH;
      const sdf =
        Math.min(Math.max(px, py), 0) + Math.hypot(Math.max(px, 0), Math.max(py, 0)) - radius;
      let g = 0;
      if (sdf > -rim) {
        const e = Math.min(Math.max(1 + sdf / rim, 0), 1);
        g = e * e * (3 - 2 * e); // smoothstep toward the edge
      }
      data[i++] = Math.round(128 + (ax / (w / 2)) * g * 110);
      data[i++] = Math.round(128 + (ay / (h / 2)) * g * 110);
      data[i++] = 128;
      data[i++] = 255;
    }
  }
  ctx.putImageData(img, 0, 0);
  return canvas.toDataURL();
}

function applyLens(el: HTMLElement | null, filterId: string, imgId: string): void {
  if (!el) return;
  const w = 4 * Math.round(el.offsetWidth / 4);
  const h = 4 * Math.round(el.offsetHeight / 4);
  if (w < 8 || h < 8) return;
  const filter = document.getElementById(filterId);
  const img = document.getElementById(imgId);
  const map = generateLensMap(w, h);
  if (!filter || !img || !map) return;
  filter.setAttribute("width", String(w));
  filter.setAttribute("height", String(h));
  img.setAttribute("width", String(w));
  img.setAttribute("height", String(h));
  img.setAttribute("href", map);
  const f = `url(#${filterId}) blur(2px) saturate(1.8) brightness(1.04)`;
  el.style.backdropFilter = f;
  (el.style as unknown as Record<string, string>).webkitBackdropFilter = f;
}

/// "Liquid glass effects" off swaps the SDF refraction + backdrop blurs
/// for flat surfaces (body.no-glass CSS overrides win over the inline
/// styles applyLens sets). The expensive displacement filters then never
/// run — the fix for laptops where the popover animates below 60 fps.
function applyGlass(): void {
  document.body.classList.toggle("no-glass", config.glassEffects === false);
  // Lens init is skipped entirely while glass is off — build the maps the
  // first time the user turns it on.
  if (config.glassEffects !== false && !lensReady) initLiquidLens();
}

function reduceMotion(): boolean {
  return (
    config.reduceAnimations === true ||
    window.matchMedia("(prefers-reduced-motion: reduce)").matches
  );
}

function applyReduceMotion(): void {
  document.body.classList.toggle("reduce-anim", config.reduceAnimations === true);
  syncSeasonalFx();
}

let lensReady = false;

function initLiquidLens(): void {
  if (config.glassEffects === false || lensReady) return;
  lensReady = true;
  const surfaces: [string, string, HTMLElement | null][] = [
    ["lens-side", "lens-map-side", document.querySelector(".sidebar")],
    ["lens-footer", "lens-map-footer", document.querySelector(".main-col footer")],
  ];
  for (const [filterId, imgId, el] of surfaces) {
    if (!el) continue;
    applyLens(el, filterId, imgId);
    new ResizeObserver(() => applyLens(el, filterId, imgId)).observe(el);
  }

  // Panel header bars (Customize / Settings) share one lens sized to the
  // window width. Applied through a CSS variable so re-rendered bars keep
  // the effect without JS re-application.
  const w = 4 * Math.round(window.innerWidth / 4);
  const h = 44;
  const filter = document.getElementById("lens-bar");
  const img = document.getElementById("lens-map-bar");
  const map = generateLensMap(w, h);
  if (filter && img && map) {
    filter.setAttribute("width", String(w));
    filter.setAttribute("height", String(h));
    img.setAttribute("width", String(w));
    img.setAttribute("height", String(h));
    img.setAttribute("href", map);
    document.documentElement.style.setProperty(
      "--bar-filter",
      "url(#lens-bar) blur(2px) saturate(1.8) brightness(1.04)",
    );
  }
}

// ---------------------------------------------------------------------------
// Appearance (System / Light / Dark) + density (Regular / Compact)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Tooltip bubbles: every `title` attribute is silently upgraded to a custom
// bubble — 400ms deliberate dwell, balanced wrapping, anchored to the item.
// ---------------------------------------------------------------------------

function setupTooltips(): void {
  const tip = document.createElement("div");
  tip.id = "hover-tip";
  tip.hidden = true;
  document.body.appendChild(tip);
  let timer = 0;
  let anchor: HTMLElement | null = null;

  const hide = () => {
    clearTimeout(timer);
    tip.hidden = true;
    anchor = null;
  };

  document.addEventListener("mouseover", (e) => {
    // The collapsed widget is too short for the bubble — keep the native
    // tooltip there, which the OS draws outside the window.
    if (document.body.classList.contains("widget-collapsed")) return;
    const el = (e.target as HTMLElement).closest<HTMLElement>("[title], [data-tip]");
    if (!el) return;
    const title = el.getAttribute("title");
    if (title) {
      el.dataset.tip = title;
      el.removeAttribute("title"); // suppress the native tooltip
    }
    if (!el.dataset.tip || el === anchor) return;
    anchor = el;
    clearTimeout(timer);
    timer = window.setTimeout(() => {
      if (anchor !== el || !document.contains(el)) return;
      tip.textContent = el.dataset.tip ?? "";
      tip.hidden = false;
      const r = el.getBoundingClientRect();
      const w = tip.offsetWidth;
      const h = tip.offsetHeight;
      const x = Math.max(6, Math.min(r.left + r.width / 2 - w / 2, window.innerWidth - w - 6));
      let y = r.top - h - 8;
      if (y < 6) y = r.bottom + 8;
      tip.style.left = `${x}px`;
      tip.style.top = `${y}px`;
    }, 400);
  });
  document.addEventListener("mouseout", (e) => {
    const el = (e.target as HTMLElement).closest<HTMLElement>("[data-tip]");
    const to = e.relatedTarget as HTMLElement | null;
    if (el && (!to || !el.contains(to))) hide();
  });
  document.addEventListener("scroll", hide, true);
  document.addEventListener("mousedown", hide, true);
}

// ---------------------------------------------------------------------------
// Customize undo — whole-layout snapshots, Ctrl+Z restores.
// ---------------------------------------------------------------------------

const undoStack: string[] = [];
let lastLayoutSnapshot = "";

function undoLayout(): void {
  const prev = undoStack.pop();
  if (!prev) return;
  config.layout = JSON.parse(prev) as Layout;
  lastLayoutSnapshot = prev;
  void patchConfig({ layout: config.layout });
  renderAll();
  requestTraySync();
  document.querySelector("#status")!.textContent = "Layout change undone";
}

// ---------------------------------------------------------------------------
// Party mode 🎉 — ↑↑↓↓←→←→BA. Purely cosmetic, never persisted.
// ---------------------------------------------------------------------------

const KONAMI = [
  "ArrowUp", "ArrowUp", "ArrowDown", "ArrowDown",
  "ArrowLeft", "ArrowRight", "ArrowLeft", "ArrowRight", "b", "a",
];
let konamiAt = 0;

function toggleParty(): void {
  const on = document.body.classList.toggle("party");
  document.querySelector("#status")!.textContent = on ? "🎉 Party mode!" : "Party's over.";
}

function konamiListen(e: KeyboardEvent): void {
  const key = e.key.length === 1 ? e.key.toLowerCase() : e.key;
  konamiAt = key === KONAMI[konamiAt] ? konamiAt + 1 : key === KONAMI[0] ? 1 : 0;
  if (konamiAt === KONAMI.length) {
    konamiAt = 0;
    toggleParty();
  }
}

const systemLight = window.matchMedia("(prefers-color-scheme: light)");

function batSvg(id: number): string {
  return (
    '<div class="bat-bank">' +
    `<svg class="bat-svg" viewBox="0 0 64 32" aria-hidden="true">` +
    `<clipPath id="bw${id}l"><path d="M30 14C27 6 16 1 6 3.5L4.5 2.5C6 9 9 13.5 12 17Q15.5 11 19 18.5Q22.5 13 26 21Q28 17 30 18.5L30 14Z"/></clipPath>` +
    `<clipPath id="bw${id}r"><path d="M34 14C37 6 48 1 58 3.5L59.5 2.5C58 9 55 13.5 52 17Q48.5 11 45 18.5Q41.5 13 38 21Q36 17 34 18.5L34 14Z"/></clipPath>` +
    '<g class="wing wing-l">' +
    '<path d="M30 14C27 6 16 1 6 3.5L4.5 2.5C6 9 9 13.5 12 17Q15.5 11 19 18.5Q22.5 13 26 21Q28 17 30 18.5L30 14Z"/>' +
    `<g clip-path="url(#bw${id}l)"><path class="bones" d="M28 14.5Q18 8 6 4.2M28 14.5Q22 12.3 16.5 11.6M28 14.5Q25 13.8 23.4 14.2"/></g>` +
    '</g>' +
    '<g class="wing wing-r">' +
    '<path d="M34 14C37 6 48 1 58 3.5L59.5 2.5C58 9 55 13.5 52 17Q48.5 11 45 18.5Q41.5 13 38 21Q36 17 34 18.5L34 14Z"/>' +
    `<g clip-path="url(#bw${id}r)"><path class="bones" d="M36 14.5Q46 8 58 4.2M36 14.5Q42 12.3 47.5 11.6M36 14.5Q39 13.8 40.6 14.2"/></g>` +
    '</g>' +
    '<g class="body">' +
    '<path d="M29.5 9.5L27.8 3.5L31.2 7.8Z"/>' +
    '<path d="M34.5 9.5L36.2 3.5L32.8 7.8Z"/>' +
    '<circle cx="32" cy="10" r="3.4"/>' +
    '<ellipse cx="32" cy="16" rx="3.2" ry="5"/>' +
    '<circle class="eye" cx="30.6" cy="9.6" r="0.85"/>' +
    '<circle class="eye" cx="33.4" cy="9.6" r="0.85"/>' +
    '<g class="face">' +
    '<path d="M29.9 12.8Q32 14.4 34.1 12.8" fill="none" stroke="#cfc6e0" stroke-width="0.5" stroke-linecap="round"/>' +
    '<path d="M30.4 13.1L31.1 14.6L31.8 13.2Z" fill="#e8e4f0"/>' +
    '<path d="M32.2 13.2L32.9 14.6L33.6 13.1Z" fill="#e8e4f0"/>' +
    '</g>' +
    '</g></svg></div>'
  );
}

let batsLayer: HTMLElement | null = null;
const batTimers: number[] = [];
let batFlightId = 0;

/// Rust owns the date windows so the tray, alerts and popover agree.
function setSeasonDom(season: string | null): void {
  const root = document.documentElement;
  if (root.dataset.season !== season) pendingBursts.clear();
  if (season) root.dataset.season = season;
  else delete root.dataset.season;
  if (season === "halloween") {
    if (!batsLayer) {
      batsLayer = document.createElement("div");
      batsLayer.className = "bats";
      batsLayer.setAttribute("aria-hidden", "true");
      document.body.appendChild(batsLayer);
    }
  } else {
    stopBats();
    batsLayer?.remove();
    batsLayer = null;
  }
  syncSeasonalFx();
}

/// One bat, one flight: it removes itself when the travel animation ends.
function flyBat(n: number): void {
  if (!batsLayer) return;
  const el = document.createElement("div");
  el.className = `bat bat-${n}`;
  el.innerHTML = batSvg(++batFlightId);
  el.addEventListener("animationend", (e) => {
    if (e.target === el && e.animationName === "bat-travel") el.remove();
  });
  batsLayer.appendChild(el);
}

/// One round per popover open — a flying bat forces a whole-window
/// repaint every frame, so the flyby plays once and the window goes back
/// to fully idle until the next open: bat-1 at 0 s, bat-2 at 2 s, the
/// big near bat at 11 s. batsRoundDone stops syncSeasonalFx from re-arming on
/// visibilitychange/settings nudges while the popover stays open; it
/// resets on blur so the next open plays a round again.
let batsRoundDone = false;

function startBats(): void {
  batsRoundDone = true;
  batTimers.push(window.setTimeout(() => flyBat(1), 0));
  batTimers.push(window.setTimeout(() => flyBat(2), 2000));
  batTimers.push(window.setTimeout(() => flyBat(3), 11000));
}

function stopBats(): void {
  for (const t of batTimers) window.clearTimeout(t);
  batTimers.length = 0;
  batsLayer?.querySelectorAll(".bat").forEach((b) => b.remove());
}

let stopSnowfall: (() => void) | undefined;

function syncSeasonalFx(): void {
  const season = document.documentElement.dataset.season;
  const visible = popoverOpen && !config.widgetMode && !document.hidden && !reduceMotion();
  if (visible && season === "christmas" && config.snowfall !== false) {
    stopSnowfall ??= startSnowfall();
  } else {
    stopSnowfall?.();
    stopSnowfall = undefined;
  }
  if (visible && season === "halloween") {
    if (batTimers.length === 0 && !batsRoundDone) startBats();
  } else {
    stopBats();
  }
}

let seasonWiping = false;

/// Keep the right holiday icon available even when the user opted out.
function syncSeasonBtn(): void {
  const btn = document.querySelector<HTMLElement>("#season-btn");
  if (!btn || btn.hidden) return;
  const on = config.seasonalThemes !== false;
  const name = btn.dataset.window === "christmas" ? "christmas" : "season";
  const label = t(`sidebar.${name}${on ? "Off" : "On"}`);
  if (btn.dataset.tip) btn.dataset.tip = label;
  else btn.title = label;
  btn.setAttribute("aria-label", label);
  btn.setAttribute("aria-pressed", String(on));
}

/// Syncs the popover's look with the active season. When the look is
/// changing and the window is visible, the new look is revealed by the
/// day/night-style clip-path circle from the seasonal button (or an
/// explicit origin element); otherwise it switches instantly. While hidden
/// we keep whatever the user last saw (config.seasonShown) so the next
/// visible open can play the reveal.
async function applySeason(opts: { animate?: boolean; origin?: HTMLElement } = {}): Promise<void> {
  let inWindow: string | null;
  try {
    inWindow = await invoke<string | null>("season_window_now");
  } catch {
    return;
  }
  const btn = document.querySelector<HTMLElement>("#season-btn")!;
  btn.hidden = inWindow !== "halloween" && inWindow !== "christmas";
  btn.dataset.window = inWindow ?? "";
  document.getElementById("snowfall-row")!.hidden = inWindow !== "christmas";
  syncSeasonBtn();
  const season = config.seasonalThemes === false ? null : inWindow;
  const target = season ?? "";
  const current = document.documentElement.dataset.season ?? "";
  const visible = popoverOpen || config.widgetMode;
  // A look the user hasn't seen yet still goes through the path below even
  // when the DOM already matches: on a fresh launch after Nov 7 the page
  // starts without data-season, but the saved appearance must come back.
  if (target === current && config.seasonShown === target) return;
  // Hidden and the user has never seen this look (or the look changed since
  // they did): hold the old one until a visible open can play the reveal.
  if (!visible && target !== config.seasonShown) return;

  // Ride the look change with the user's appearance: Halloween forces
  // dark (saved so we can restore it); ending the season restores the
  // saved mode — unless the user picked something else in the meantime.
  // Only on a transition the user hasn't seen yet (not every startup), and
  // computed up front: the reveal runs its apply callback asynchronously,
  // after the save below.
  const unseen = config.seasonShown !== target;
  let appearance: Config["appearance"] = config.appearance;
  let appearanceBeforeSeason = config.appearanceBeforeSeason;
  if (unseen && target === "halloween") {
    if (appearanceBeforeSeason === "") appearanceBeforeSeason = appearance;
    appearance = "dark";
  } else if (unseen && appearanceBeforeSeason !== "") {
    if (appearance === "dark") appearance = appearanceBeforeSeason as Config["appearance"];
    appearanceBeforeSeason = "";
  }
  // The save below already updates config in memory; this just paints it.
  const applyWithAppearance = () => {
    config.appearance = appearance;
    config.appearanceBeforeSeason = appearanceBeforeSeason;
    applyAppearance();
    const select = document.querySelector<HTMLSelectElement>("#appearance");
    if (select) select.value = appearance;
    setSeasonDom(season);
  };
  if (opts.animate && visible && !seasonWiping) {
    seasonWiping = true;
    const origin =
      opts.origin ?? (!btn.hidden ? btn : document.getElementById("app-logo")!);
    circleReveal(origin, applyWithAppearance, () => {
      seasonWiping = false;
    });
  } else {
    applyWithAppearance();
  }
  if (unseen) void patchConfig({ seasonShown: target, appearance, appearanceBeforeSeason });
}

/// Holiday button in the sidebar: same flip as Settings -> Seasonal themes,
/// with the day/night circle reveal playing from the button.
function toggleSeason(): void {
  const next = config.seasonalThemes === false;
  const btn = document.querySelector<HTMLElement>("#season-btn") ?? undefined;
  void patchConfig({ seasonalThemes: next }).then(() => {
    const seasonal = document.querySelector<HTMLInputElement>("#seasonal");
    if (seasonal) seasonal.checked = next;
    void applySeason({ animate: true, origin: btn });
    requestTraySync();
  });
}

function applyAppearance(): void {
  const mode =
    config.appearance === "system" ? (systemLight.matches ? "light" : "dark") : config.appearance;
  document.documentElement.dataset.theme = mode;
  document.documentElement.dataset.density = config.density;
  document.documentElement.dataset.minimal = config.minimal ? "true" : "false";
  const minimal = document.querySelector<HTMLInputElement>("#minimal");
  if (minimal) minimal.checked = config.minimal === true;
  const btn = document.querySelector<HTMLElement>("#theme-btn");
  if (btn) {
    btn.textContent = mode === "light" ? "☾" : "☀";
    btn.title = mode === "light" ? t("sidebar.themeToDark") : t("sidebar.themeToLight");
    delete btn.dataset.tip;
  }
}

/// Circular reveal from jazii.dev, shared by the day/night and season
/// toggles: the new look expands as a clip-path circle from the origin
/// element's center via the View Transitions API. Falls back to an instant
/// switch under reduced motion or where the API is missing.
function circleReveal(origin: HTMLElement, apply: () => void, onDone?: () => void): void {
  const rect = origin.getBoundingClientRect();
  const x = rect.left + rect.width / 2;
  const y = rect.top + rect.height / 2;
  const maxRadius = Math.hypot(
    Math.max(x, window.innerWidth - x),
    Math.max(y, window.innerHeight - y),
  );

  const doc = document as Document & { startViewTransition?: (cb: () => void) => { ready: Promise<void> } };
  if (!reduceMotion() && doc.startViewTransition) {
    const transition = doc.startViewTransition(apply);
    transition.ready
      .then(() => {
        const anim = document.documentElement.animate(
          [
            { clipPath: `circle(0px at ${x}px ${y}px)` },
            { clipPath: `circle(${maxRadius}px at ${x}px ${y}px)` },
          ],
          {
            duration: 500,
            easing: "cubic-bezier(0.4, 0, 0.2, 1)",
            pseudoElement: "::view-transition-new(root)",
          },
        );
        anim.finished.finally(() => onDone?.());
      })
      .catch(() => onDone?.());
  } else {
    apply();
    onDone?.();
  }
}

/// Day/night toggle: the new theme expands as a circle from the button.
function toggleTheme(e: Event): void {
  const next = document.documentElement.dataset.theme === "light" ? "dark" : "light";
  const apply = () => {
    config.appearance = next;
    applyAppearance();
    const select = document.querySelector<HTMLSelectElement>("#appearance");
    if (select) select.value = next;
  };
  circleReveal(e.currentTarget as HTMLElement, apply);
  void patchConfig({ appearance: next });
}

systemLight.addEventListener("change", () => {
  if (config.appearance === "system") applyAppearance();
});

// ---------------------------------------------------------------------------
// Customize screen
// ---------------------------------------------------------------------------

function isStarrable(s: Snapshot | undefined, key: string): boolean {
  return s?.metrics.some((m) => m.label === key && m.kind === "progress") ?? false;
}

// Providers start collapsed in Customize; only what you're editing unfolds.
// Session-only — collapsing again on reopen keeps the list scannable.
const custExpanded = new Set<string>();

function renderCustomize(): string {
  const order = config.layout?.providerOrder ?? ALL_PROVIDERS.map(([id]) => id);
  const blocks = order
    .map((id) => {
      const snapshot = lastSnapshots.find((s) => s.id === id);
      // A retired account card (its login left this machine) keeps its
      // layout for reattachment but must not haunt Customize as a bare
      // "claude@ab12cd34" block with nothing under it. A card the USER
      // disabled also has no snapshot (disabled providers are never
      // fetched) — that one must keep rendering, or its re-enable toggle
      // vanishes with it and the account is stuck off forever.
      // One/New API keys with the family off have no snapshot either;
      // configured ones still render (name from sites) so per-key toggles
      // survive. Deleted keys with no snapshot and not in disabled skip.
      if (id.includes("@") && !snapshot && !config.disabled.includes(id) && !siteKeyManager(id)?.findKey(id)) {
        return "";
      }
      // Deleted One/New API keys must not linger as `onenewapi@…` ghosts,
      // even when they are still in `disabled` (Claude-style re-enable
      // does not apply — the site is gone).
      if (siteKeyManager(id)?.loaded && siteKeyManager(id)?.isKeyCard(id) && !siteKeyManager(id)?.findKey(id)) {
        return "";
      }
      // Family master lives in Settings once any key exists. Keep the
      // empty family row only so Customize can still discover the family
      // before the first key.
      if (id === siteKeyManager(id)?.family && (siteKeyManager(id)?.totalKeys() ?? 0) > 0) {
        return "";
      }
      // The leftover Moonshot *card* folds into Kimi Code on the dashboard.
      // This toggle (labeled "Kimi API") still owns the wallet: off means
      // no Moonshot HTTP and no API bar on the Kimi card. Hide it and
      // there's no way to stop those calls.
      // Dynamic account cards carry their name in the snapshot
      // ("Claude — Org"); static providers come from the fixed list.
      const name =
        ALL_PROVIDERS.find(([pid]) => pid === id)?.[1] ?? snapshot?.name ?? siteKeyManager(id)?.cardName(id) ?? id;
      const L = liveProviderLayout(id);
      // Per-row checkbox is exact-id only: family `onenewapi` stays its
      // own toggle, and key cards keep independent enable state while
      // the family is off.
      const enabled = !config.disabled.includes(id);

      const row = (key: string) => {
        const starrable = isStarrable(snapshot, key);
        const starred = L.starred.includes(key);
        const visible = !L.hidden.includes(key);
        return `
          <div class="cust-row" draggable="true" data-cust-row="${escapeHtml(id)}|${escapeHtml(key)}">
            <span class="grip" title="${escapeHtml(t("customize.dragRows"))}">⠿</span>
            <label class="toggle mini"><input type="checkbox" data-visible="${escapeHtml(id)}|${escapeHtml(key)}"${visible ? " checked" : ""} /></label>
            <span class="cust-label">${escapeHtml(displayMetricLabel(key))}</span>
            ${starrable ? `<button class="star${starred ? " on" : ""}" data-star="${escapeHtml(id)}|${escapeHtml(key)}" title="${escapeHtml(t("customize.star"))}">★</button>` : ""}
          </div>`;
      };

      const always = L.metricOrder.filter((k) => !L.onDemand.includes(k));
      const onDemand = L.metricOrder.filter((k) => L.onDemand.includes(k));
      const rows = L.metricOrder.length
        ? `${always.map(row).join("")}
           <div class="cust-divider" data-divider="${escapeHtml(id)}">${escapeHtml(t("customize.onDemand"))}</div>
           ${onDemand.map(row).join("")}`
        : `<p class="placeholder">${escapeHtml(t("customize.noData"))}</p>`;

      const open = custExpanded.has(id);
      return `
        <article class="provider customize-block${enabled ? "" : " muted"}${open ? " open" : ""}" data-cust-provider="${escapeHtml(id)}" draggable="true">
          <div class="provider-head">
            <span class="grip" title="${escapeHtml(t("customize.dragProviders"))}">⠿</span>
            <button class="cust-expand" data-cust-expand="${escapeHtml(id)}" title="${open ? t("customize.collapse") : t("customize.expand")}">
              <span class="provider-name">${escapeHtml(name)}</span>
              <span class="chev">⌄</span>
            </button>
            <span class="spacer"></span>
            <button class="mini-btn" data-reset="${escapeHtml(id)}" title="${escapeHtml(t("customize.resetLayoutTip"))}">${escapeHtml(t("customize.resetLayout"))}</button>
            <label class="toggle mini" title="${escapeHtml(t("customize.enable"))}"><input type="checkbox" data-enable="${escapeHtml(id)}"${enabled ? " checked" : ""} /></label>
          </div>
          <div class="acc-body"><div class="acc-inner cust-rows">${rows}</div></div>
        </article>`;
    })
    .join("");

  const starCount = Object.keys(config.layout?.providers ?? {}).reduce((n, id) => n + liveProviderLayout(id).starred.length, 0);
  return `
    <div class="customize-bar glass-bar">
      <button class="dock-btn" data-customize-close>${escapeHtml(t("customize.done"))}</button>
      <span class="detail">${escapeHtml(t("customize.starred", { n: starCount }))}</span>
      <button class="dock-btn danger" data-reset-all title="${escapeHtml(t("customize.resetAllTip"))}">${escapeHtml(t("customize.resetAll"))}</button>
    </div>
    ${blocks}`;
}

// ---------------------------------------------------------------------------
// Render root
// ---------------------------------------------------------------------------

function renderWelcome(): string {
  if (config.welcomeDismissed || !lastSnapshots.length) return "";
  return `
    <article class="provider welcome-card">
      <div class="provider-head">
        <span class="provider-name">${escapeHtml(t("welcome.title"))}</span>
        <span class="spacer"></span>
        <button class="share-btn welcome-close" data-welcome-close title="${escapeHtml(t("welcome.dismiss"))}">✕</button>
      </div>
      <p class="placeholder" style="margin:2px 0 8px">
        ${escapeHtml(t("welcome.body"))}
      </p>
      <button class="mini-btn" data-welcome-customize>${escapeHtml(t("welcome.open"))}</button>
    </article>`;
}

// ---------------------------------------------------------------------------
// In-card row dragging — pointer-based, wired onto #providers at init.
// Cards themselves keep their HTML5 grip drag; rows never touch it.
// ---------------------------------------------------------------------------

interface RowDrag {
  id: string;
  card: HTMLElement;
  row: HTMLElement;
  pointerId: number;
  startY: number;
  offsetY: number;
  lifted: boolean;
  fromDemand: boolean;
  placeholder: HTMLElement | null;
  originParent: Node | null;
  originNext: Node | null;
}

let rowDrag: RowDrag | null = null;
// A renderAll arriving mid-gesture is queued, not run — the lifted row
// floats in document.body and a re-render would orphan the gesture.
let rowRenderDeferred = false;

/// Lifts the row out of the card: a placeholder holds its slot while the
/// row follows the pointer as a fixed element in document.body.
function liftRowDrag(d: RowDrag): void {
  const row = d.row;
  const rect = row.getBoundingClientRect();
  d.lifted = true;
  d.originParent = row.parentNode;
  d.originNext = row.nextSibling;
  const ph = document.createElement("div");
  ph.className = "row-placeholder";
  ph.style.height = `${rect.height}px`;
  row.parentNode!.insertBefore(ph, row);
  d.placeholder = ph;
  row.classList.add("row-lifted");
  row.style.width = `${rect.width}px`;
  row.style.left = `${rect.left}px`;
  row.style.top = `${rect.top}px`;
  document.body.appendChild(row);
  try {
    row.setPointerCapture(d.pointerId);
  } catch {
    // The pointer may already be gone; pointerup still settles the drag.
  }
  document.body.classList.add("row-dragging");
  // The pre-lift movement can leave text selected under the pointer.
  window.getSelection()?.removeAllRanges();
  // Hover chrome must not float over a dragged row.
  document.querySelector<HTMLElement>("#model-tip")!.hidden = true;
  resetsPopover.dismiss();
}

/// FLIP pass for the live reorder: measure rows, move the placeholder,
/// then translate each shifted row from its old spot back to zero.
/// Skipped under reduce-anim.
function slideRows(card: HTMLElement, mutate: () => void): void {
  const rows = Array.from(card.querySelectorAll<HTMLElement>("[data-row]"));
  if (document.body.classList.contains("reduce-anim")) {
    mutate();
    return;
  }
  const tops = rows.map((r) => r.getBoundingClientRect().top);
  mutate();
  rows.forEach((r, i) => {
    const dy = tops[i] - r.getBoundingClientRect().top;
    if (!dy) return;
    r.style.transition = "none";
    r.style.transform = `translateY(${dy}px)`;
    requestAnimationFrame(() => {
      r.style.transition = "transform .18s ease";
      r.style.transform = "";
      r.addEventListener("transitionend", () => (r.style.transition = ""), { once: true });
    });
  });
}

/// Follows the pointer: the row tracks vertically while the placeholder
/// live-sorts among the card's rows by midpoint. The expanded .on-demand
/// container is a drop zone of its own (landing there makes the row
/// on-demand; leaving it makes the row always-visible).
function moveRowDrag(d: RowDrag, clientY: number): void {
  d.row.style.top = `${clientY - d.offsetY}px`;
  const panel = d.card.querySelector<HTMLElement>(".card-panel")!;
  const onDemand = panel.querySelector<HTMLElement>(":scope > .on-demand");
  // Never tuck the card's last always-visible row: an empty card would be
  // undone by ensureLayout promoting everything back anyway.
  const canTuck = panel.querySelector(":scope > [data-row]") !== null;
  const zone = onDemand && canTuck && clientY >= onDemand.getBoundingClientRect().top ? onDemand : panel;
  const ph = d.placeholder!;
  const rows = Array.from(zone.querySelectorAll<HTMLElement>(":scope > [data-row]"));
  let before: Element | null = null;
  for (const sib of rows) {
    const r = sib.getBoundingClientRect();
    if (clientY < r.top + r.height / 2) {
      before = sib;
      break;
    }
  }
  if (!before) {
    // Past the last row: land at the run's end (before the quick-links /
    // caret chrome in the always zone; the container end in .on-demand).
    const last = rows[rows.length - 1];
    before = last ? last.nextElementSibling : zone.firstElementChild;
  }
  if (before === ph || ph.nextElementSibling === before) return;
  slideRows(d.card, () => zone.insertBefore(ph, before));
}

/// Slot-fills the card's new DOM order back into the stored layout: only
/// slots whose key was rendered get dealt a new key, so hidden or
/// not-currently-rendered metrics keep their positions. On-demand
/// membership changes only for the dragged row, and only when it crossed
/// zones — sibling membership is left untouched (sub2ApiLiveLayout's
/// projection can render stored-tucked rows above the caret).
function persistRowDrag(d: RowDrag): void {
  ensureLayout();
  // The real stored layout — not sub2ApiLiveLayout's projection, which is
  // what the card renders from but drops keys that aren't live.
  const L = providerLayout(d.id);
  const panel = d.card.querySelector<HTMLElement>(".card-panel")!;
  const keys: string[] = [];
  panel.querySelectorAll<HTMLElement>(":scope > [data-row]").forEach((r) => {
    keys.push(r.dataset.row!);
  });
  panel
    .querySelectorAll<HTMLElement>(":scope > .on-demand > [data-row]")
    .forEach((r) => {
      keys.push(r.dataset.row!);
    });
  const keySet = new Set(keys);
  const queue = [...keys];
  L.metricOrder = L.metricOrder.map((k) => (keySet.has(k) ? queue.shift() ?? k : k));
  // The row is already back in the placeholder's slot, so its zone is
  // readable from the DOM. Only crossing zones flips membership.
  const key = d.row.dataset.row!;
  const nowDemand = !!d.row.parentElement?.classList.contains("on-demand");
  if (nowDemand !== d.fromDemand) {
    L.onDemand = nowDemand
      ? [...L.onDemand, key]
      : L.onDemand.filter((k) => k !== key);
  }
  saveLayout(true);
  renderAll(); // also re-renders the Customize drawer when it is open
}

/// Settles the gesture: commit drops the row where its placeholder sits
/// and persists; cancel restores the row to its pre-lift position.
function finishRowDrag(d: RowDrag, commit: boolean): void {
  rowDrag = null;
  const deferred = rowRenderDeferred;
  rowRenderDeferred = false;
  if (!d.lifted) {
    if (deferred) renderAll();
    return;
  }
  d.row.classList.remove("row-lifted");
  d.row.removeAttribute("style");
  document.body.classList.remove("row-dragging");
  if (commit && d.placeholder) {
    d.placeholder.replaceWith(d.row);
    persistRowDrag(d);
  } else {
    d.placeholder?.remove();
    d.originParent?.insertBefore(d.row, d.originNext);
    if (deferred) renderAll();
  }
  // The release that ends a lifted drag must not also fire the click
  // handlers under the pointer (data-flip, caret, spend rows, ...). The
  // re-render above can destroy the press targets so the click never
  // dispatches — disarm the swallower on the next tick rather than let
  // it linger and eat a later, real click.
  const swallow = (e: MouseEvent): void => {
    e.stopPropagation();
    e.preventDefault();
  };
  document.addEventListener("click", swallow, { capture: true, once: true });
  setTimeout(() => document.removeEventListener("click", swallow, { capture: true }), 0);
}

function renderAll(): void {
  if (rowDrag) {
    rowRenderDeferred = true;
    return;
  }
  const el = document.querySelector("#providers")!;
  el.innerHTML =
    renderWelcome() + renderTotalSpend() + orderedSnapshots().map(renderCard).join("");
  resetsPopover.onRender();
  if (customizeOpen) renderDrawerBody();
  rebuildTrail();
  if (popoverOpen) playPendingBursts();
}

function renderDrawerBody(): void {
  const body = document.querySelector<HTMLElement>("#drawer-body");
  if (body) body.innerHTML = renderCustomize();
}

/// Customize lives in a drawer that slides in from the left edge.
function setDrawer(open: boolean): void {
  customizeOpen = open;
  if (open) {
    renderDrawerBody();
    // Local JSON list — cheap, and required if Customize opens before Settings.
    for (const manager of siteKeyManagers) void manager.load();
  }
  document.body.classList.toggle("drawer-open", open);
  document.querySelector("#customize-btn")?.classList.toggle("active", open);
}

// ---------------------------------------------------------------------------
// Navigation trail: a slim rail of ticks — one per card — that shows where
// you are in the scroll and jumps to a card on click.
// ---------------------------------------------------------------------------

function trailCards(): HTMLElement[] {
  return Array.from(document.querySelectorAll<HTMLElement>("#providers > article"));
}

function rebuildTrail(): void {
  const trail = document.querySelector<HTMLElement>("#trail")!;
  const cards = trailCards();
  if (cards.length < 2) {
    trail.innerHTML = "";
    trail.hidden = true;
    return;
  }
  trail.hidden = false;
  trail.innerHTML = cards
    .map((card, i) => {
      const name = card.querySelector(".provider-name")?.textContent ?? `Card ${i + 1}`;
      return `<button class="trail-tick" data-trail="${i}" title="${escapeHtml(name)}"></button>`;
    })
    .join("");
  // Minimap feel: tick width follows the card's height, like Codex's rail.
  const ticks = trail.querySelectorAll<HTMLElement>(".trail-tick");
  ticks.forEach((tick, i) => {
    const h = cards[i]?.offsetHeight ?? 80;
    tick.style.width = `${Math.max(7, Math.min(16, Math.round(5 + h / 45)))}px`;
  });
  updateTrailActive();
}

/// Codex-style magnetic rail: ticks near the cursor stretch and brighten
/// with a smooth falloff; everything settles back when the mouse leaves.
function setupTrailFisheye(): void {
  const sidebar = document.querySelector<HTMLElement>(".sidebar")!;
  let raf = 0;

  const reset = () => {
    cancelAnimationFrame(raf);
    document.querySelectorAll<HTMLElement>("#trail .trail-tick").forEach((t) => {
      t.style.transform = "";
      t.style.background = "";
    });
  };

  sidebar.addEventListener("mousemove", (e) => {
    const y = e.clientY;
    cancelAnimationFrame(raf);
    raf = requestAnimationFrame(() => {
      document.querySelectorAll<HTMLElement>("#trail .trail-tick").forEach((tick) => {
        const r = tick.getBoundingClientRect();
        const d = Math.abs(y - (r.top + r.height / 2));
        const g = Math.exp(-(d * d) / (2 * 26 * 26)); // gaussian falloff, σ≈26px
        const active = tick.classList.contains("active");
        tick.style.transform = `scaleX(${(1 + 0.9 * g).toFixed(3)})`;
        const mix = Math.round(Math.max(g * 85, active ? 100 : 12));
        tick.style.background = `color-mix(in srgb, var(--foreground) ${mix}%, var(--border))`;
      });
    });
  });
  sidebar.addEventListener("mouseleave", reset);
}

function updateTrailActive(): void {
  const providersEl = document.querySelector<HTMLElement>("#providers")!;
  const cards = trailCards();
  if (!cards.length) return;
  const anchor = providersEl.scrollTop + 70;
  let active = 0;
  for (let i = 0; i < cards.length; i++) {
    if (cards[i].offsetTop <= anchor) active = i;
  }
  // Bottom of the list: light up the last tick even if a tall card above
  // still owns the anchor line.
  if (providersEl.scrollTop + providersEl.clientHeight >= providersEl.scrollHeight - 4) {
    active = cards.length - 1;
  }
  document.querySelectorAll<HTMLElement>("#trail .trail-tick").forEach((tick, i) => {
    tick.classList.toggle("active", i === active);
  });
}

// ---------------------------------------------------------------------------
// Spend row model tooltip
// ---------------------------------------------------------------------------

/// Tooltip for one Usage Trend bar: date, tokens used, share of 30 days.
function showTrendTip(el: HTMLElement): void {
  const tip = document.querySelector<HTMLElement>("#model-tip")!;
  const [id, idxStr] = (el.dataset.trend ?? "").split("|");
  const spend = spendFor(id);
  const i = Number(idxStr);
  if (!spend || Number.isNaN(i)) return;
  modelTipRow = null;

  const tokens = spend.trend[i] ?? 0;
  const total = spend.trend.reduce((a, b) => a + b, 0);
  const share = total > 0 ? (tokens / total) * 100 : 0;
  const date = new Date(Date.now() - (29 - i) * 86_400_000).toLocaleDateString(localeTag(), {
    weekday: "short",
    month: "short",
    day: "numeric",
  });
  tip.innerHTML = `
    <div class="tip-line"><span class="tip-name">${escapeHtml(date)}</span><span>${
      tokens > 0 ? escapeHtml(t("card.tokens", { n: fmtTokens(tokens) })) : escapeHtml(t("spend.noUsage"))
    }</span></div>
    ${tokens > 0 ? `<div class="tip-line detail"><span>${escapeHtml(t("spend.of30", { n: share < 1 ? "<1" : share.toFixed(0) }))}</span></div>` : ""}`;

  const rect = el.getBoundingClientRect();
  tip.hidden = false;
  const top = Math.min(rect.bottom + 6, window.innerHeight - tip.offsetHeight - 8);
  tip.style.top = `${Math.max(4, top)}px`;
  tip.style.left = `${Math.max(8, Math.min(rect.left - 50, window.innerWidth - tip.offsetWidth - 8))}px`;
}

/// The spend row whose breakdown #model-tip currently shows.
let modelTipRow: HTMLElement | null = null;

function showModelTip(row: HTMLElement): void {
  const tip = document.querySelector<HTMLElement>("#model-tip")!;
  const [id, key] = (row.dataset.spend ?? "").split("|");
  const spend = spendFor(id);
  const w = spend?.[key as SpendTab];
  if (!w) return;
  // Moving between children of the open row must not rerender or reset
  // the breakdown's scroll position.
  // A refresh rebuilds the row element, so a new element always rerenders.
  if (!tip.hidden && modelTipRow === row) return;
  modelTipRow = row;

  if (!w.models.length) {
    tip.innerHTML = `<p class="placeholder">${escapeHtml(t("spend.noModelData"))}</p>`;
  } else {
    tip.innerHTML = w.models
      .map((m) => {
        const share = w.cost > 0 ? (m.cost / w.cost) * 100 : 0;
        return `
          <div class="tip-model">
            <div class="tip-line"><span class="tip-name">${escapeHtml(m.model)}</span><span>${fmtMoney(m.cost)}</span></div>
            <div class="tip-line detail"><span>${share.toFixed(0)}%</span><span>${escapeHtml(t("card.tokens", { n: fmtTokens(m.tokens) }))}</span></div>
            <div class="tip-bar"><div style="width:${Math.max(2, share)}%"></div></div>
          </div>`;
      })
      .join("");
    tip.scrollTop = 0;
  }

  const rect = row.getBoundingClientRect();
  tip.hidden = false;
  const top = Math.min(rect.bottom + 4, window.innerHeight - tip.offsetHeight - 8);
  tip.style.top = `${Math.max(4, top)}px`;
  tip.style.left = `${Math.max(8, Math.min(rect.left + 20, window.innerWidth - tip.offsetWidth - 8))}px`;
}

// ---------------------------------------------------------------------------
// Weekly capacity tooltip
// ---------------------------------------------------------------------------

/// One quota cycle in the "Weekly capacity" row's detail JSON. History
/// entries carry `peak_pct` instead of `used_pct`.
interface CapacityCycle {
  start_ms: number;
  end_ms: number;
  used_pct?: number;
  peak_pct?: number;
  tokens: number;
  cost: number;
  est_tokens?: number;
  est_cost?: number;
  status: "active" | "observed" | "incomplete";
  /// Null on a finalizing cycle: it reached 100% and rolled over, but
  /// no post-hit scan has confirmed its totals yet.
  observed_at_ms?: number | null;
}

interface CapacityDetail {
  current?: CapacityCycle;
  history?: CapacityCycle[];
  avg?: { tokens: number; cost: number; n: number };
}

function parseCapacityDetail(detail: string | null): CapacityDetail | null {
  if (!detail) return null;
  try {
    const parsed = JSON.parse(detail);
    return parsed && typeof parsed === "object" ? (parsed as CapacityDetail) : null;
  } catch {
    return null;
  }
}

/// Whole-dollar rounding for estimates — "≈ $218" reads as the guess it
/// is; observed figures keep cents.
function fmtEstMoney(v: number): string {
  if (v >= 1000) return `$${(v / 1000).toFixed(1)}K`;
  if (v >= 100) return `$${v.toFixed(0)}`;
  return `$${v.toFixed(2)}`;
}

/// The row's right-hand value, localized from the detail JSON.
function capacityRowText(d: CapacityDetail): string {
  const cur = d.current;
  if (!cur) return "";
  const known = cur.tokens > 0 || cur.cost > 0;
  if (cur.status === "observed") {
    return t("cap.valueObserved", { cost: fmtMoney(cur.cost), n: fmtTokens(cur.tokens) });
  }
  if (cur.est_cost !== undefined && cur.est_tokens !== undefined) {
    return t("cap.valueEst", { cost: fmtEstMoney(cur.est_cost), n: fmtTokens(cur.est_tokens) });
  }
  if (!known) return t("cap.collecting");
  return t("cap.valueSoFar", { cost: fmtMoney(cur.cost), n: fmtTokens(cur.tokens) });
}

/// "Sep 12" — the date half of a past-week line.
function fmtWeekDay(ms: number): string {
  return new Date(ms).toLocaleDateString(localeTag(), { month: "short", day: "numeric" });
}

/// Hover tooltip on the capacity value chip: current cycle, past weeks,
/// observed average, and the API-equivalent disclaimer. Same surface and
/// typography as the spend rows' per-model breakdown (#model-tip).
function showCapacityTip(el: HTMLElement): void {
  const tip = document.querySelector<HTMLElement>("#model-tip")!;
  const [id] = (el.dataset.cap ?? "").split("|");
  const metric = lastSnapshots
    .find((s) => s.id === id)
    ?.metrics.find((m) => m.label === "Weekly capacity");
  const d = metric ? parseCapacityDetail(metric.detail) : null;
  const cur = d?.current;
  if (!cur) return;
  modelTipRow = null;

  const known = cur.tokens > 0 || cur.cost > 0;
  const hasEst = cur.est_tokens !== undefined && cur.est_cost !== undefined;
  const lines: string[] = [
    `<div class="tip-line"><span class="tip-name">${escapeHtml(t("cap.thisWeek"))}</span><span>${escapeHtml(t("card.pctUsed", { n: Math.round(cur.used_pct ?? cur.peak_pct ?? 0) }))}</span></div>`,
    `<div class="tip-line"><span class="tip-name">${escapeHtml(t("cap.observedSoFar"))}</span><span>${
      known ? `${escapeHtml(fmtTokens(cur.tokens))} · ${escapeHtml(fmtMoney(cur.cost))}` : "—"
    }</span></div>`,
    `<div class="tip-line"><span class="tip-name">${escapeHtml(t("cap.estAt100"))}</span><span>${
      hasEst ? `~${escapeHtml(fmtTokens(cur.est_tokens!))} · ~${escapeHtml(fmtEstMoney(cur.est_cost!))}` : "—"
    }</span></div>`,
  ];

  const history = (d!.history ?? []).slice(0, 6);
  if (history.length) {
    lines.push(`<div class="tip-line detail cap-gap"><span>${escapeHtml(t("cap.pastWeeks"))}</span></div>`);
    for (const c of history) {
      const status =
        c.status === "observed"
          ? c.observed_at_ms == null
            ? `${t("cap.observed")} · ${t("cap.finalizing")}`
            : t("cap.observed")
          : t("cap.incompletePeak", { n: Math.round(c.peak_pct ?? 0) });
      lines.push(
        `<div class="tip-line detail"><span>${escapeHtml(fmtWeekDay(c.start_ms))} – ${escapeHtml(fmtWeekDay(c.end_ms))} · ${escapeHtml(status)}</span><span>${escapeHtml(fmtTokens(c.tokens))} · ${escapeHtml(fmtMoney(c.cost))}</span></div>`,
      );
    }
  }
  if (d!.avg) {
    lines.push(
      `<div class="tip-line"><span class="tip-name">${escapeHtml(t("cap.avg"))}</span><span>~${escapeHtml(fmtTokens(d!.avg.tokens))} · ~${escapeHtml(fmtEstMoney(d!.avg.cost))} (${d!.avg.n})</span></div>`,
    );
  }
  lines.push(`<div class="tip-foot">${escapeHtml(t("cap.footnote"))}</div>`);
  tip.innerHTML = lines.join("");

  const rect = el.getBoundingClientRect();
  tip.hidden = false;
  const top = Math.min(rect.bottom + 4, window.innerHeight - tip.offsetHeight - 8);
  tip.style.top = `${Math.max(4, top)}px`;
  tip.style.left = `${Math.max(8, Math.min(rect.left + 20, window.innerWidth - tip.offsetWidth - 8))}px`;
}

// ---------------------------------------------------------------------------
// Rate Limit Resets popover
// ---------------------------------------------------------------------------

interface RedeemOutcome {
  outcome: "success" | "nothing_to_reset" | "no_credit";
  message: string;
  windows_reset: number;
}

/// Upstream's HoverPopoverState + RateLimitResetsDetail in one controller:
/// a 400ms dwell on the row's value opens the timeline, a 180ms grace lets
/// the cursor travel into the popover, and the confirm → claim flow pins
/// it so a cursor slip can't tear down a live claim.
const resetsPopover = (() => {
  let providerId = "";
  let label = "";
  let open = false;
  let overInline = false;
  let overDetail = false;
  let pinned = false;
  let showTimer: ReturnType<typeof setTimeout> | null = null;
  let hideTimer: ReturnType<typeof setTimeout> | null = null;
  // Credits claimed this session, keyed by credit id — a claimed node drops
  // out of the timeline immediately instead of waiting for the refresh.
  let claimed = new Set<string>();
  // The node currently in its inline confirm, or being claimed, keyed like
  // `claimed` (id, else `exp:<ms>` — only id'd credits are claimable).
  let confirming: string | null = null;
  let claiming: string | null = null;
  // The node the cursor is over (drives the Use reveal).
  let hovered: string | null = null;
  // The credits the last render drew — nodeHover needs them for the
  // countdown ⇄ Use swap without re-reading the snapshot.
  let visible: ResetCredit[] = [];
  // Per-credit idempotency keys, minted on first confirm and reused on
  // every retry — a retried claim can never double-spend (the server
  // answers already_redeemed, which counts as success).
  const keys = new Map<string, string>();
  let banner: { kind: "success" | "info" | "warn" | "error"; text: string } | null = null;
  // True once a claim reset usage or the server refused with
  // nothing_to_reset: the remaining Use buttons disable until the popover
  // closes — by then real usage may have resumed.
  let nothingToReset = false;

  const pop = () => document.querySelector<HTMLElement>("#resets-pop")!;
  const creditKey = (c: ResetCredit) => c.id ?? `exp:${c.expires_at}`;
  const claimBusy = () => confirming !== null || claiming !== null;

  function liveMetric(): Metric | null {
    return (
      lastSnapshots
        .find((s) => s.id === providerId)
        ?.metrics.find((m) => m.label === label) ?? null
    );
  }

  function findAnchor(): HTMLElement | null {
    const wanted = `${providerId}|${label}`;
    return (
      Array.from(document.querySelectorAll<HTMLElement>("[data-resets]")).find(
        (a) => a.dataset.resets === wanted,
      ) ?? null
    );
  }

  function setHot(hot: boolean): void {
    findAnchor()?.classList.toggle("hot", hot);
  }

  function position(): void {
    const anchor = findAnchor();
    const el = pop();
    if (!anchor) return;
    const rect = anchor.getBoundingClientRect();
    el.hidden = false;
    // Below the value, right edges aligned, clamped inside the viewport.
    const top = Math.min(rect.bottom + 4, window.innerHeight - el.offsetHeight - 8);
    el.style.top = `${Math.max(4, top)}px`;
    el.style.left = `${Math.max(8, Math.min(rect.right - el.offsetWidth, window.innerWidth - el.offsetWidth - 8))}px`;
  }

  function close(): void {
    if (showTimer) clearTimeout(showTimer);
    if (hideTimer) clearTimeout(hideTimer);
    showTimer = hideTimer = null;
    open = false;
    overInline = overDetail = pinned = false;
    hovered = confirming = claiming = null;
    visible = [];
    banner = null;
    nothingToReset = false;
    setHot(false);
    pop().hidden = true;
  }

  function scheduleHide(): void {
    if (hideTimer) clearTimeout(hideTimer);
    hideTimer = setTimeout(() => {
      hideTimer = null;
      if (!overInline && !overDetail && !pinned) close();
    }, 180);
  }

  /// Fresh per-target claim state — `claimed`/`keys` survive a close (a
  /// reopened popover shouldn't re-offer a just-claimed credit or mint a
  /// second idempotency key) but die when the anchor moves to another row.
  function retarget(pid: string, lbl: string): void {
    if (pid === providerId && lbl === label) return;
    providerId = pid;
    label = lbl;
    claimed = new Set();
    keys.clear();
    confirming = claiming = hovered = null;
    visible = [];
    banner = null;
    nothingToReset = false;
  }

  const CLOCK_SVG = `<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="9"/><path d="M12 7v5l3.2 1.8"/></svg>`;

  function bannerHtml(): string {
    if (!banner) return "";
    const glyph = { success: "✓", info: "i", warn: "⚠", error: "✕" }[banner.kind];
    return `<div class="rs-banner ${banner.kind}"><span class="rs-banner-icon">${glyph}</span>${escapeHtml(banner.text)}</div>`;
  }

  function useBtnHtml(c: ResetCredit, key: string): string {
    if (c.id === undefined || hovered !== key || claimBusy()) return "";
    const off = nothingToReset
      ? ` disabled title="${escapeHtml(t("resets.nothingToResetTip"))}"`
      : "";
    return `<button class="rs-use" data-rs-use="${escapeHtml(key)}"${off}>${escapeHtml(t("resets.use"))}</button>`;
  }

  function countdownHtml(c: ResetCredit): string {
    if (c.expires_at === null) return "";
    const remaining = c.expires_at - Date.now();
    // A past-due or ≤5-minute expiry can't print a useful countdown.
    return remaining > 5 * 60_000 ? escapeHtml(fmtDuration(remaining)) : "";
  }

  /// One node's body: resting line, inline confirm card, or the in-flight
  /// spinner row — the numbered dot stays on the rail either way.
  function nodeBodyHtml(c: ResetCredit, key: string): string {
    if (confirming === key) {
      return `<div class="rs-confirm">
        <div class="rs-q">${escapeHtml(t("resets.confirmTitle"))}</div>
        <div class="rs-sub">${escapeHtml(t("resets.confirmBody"))}</div>
        <div class="rs-actions">
          <button class="rs-go" data-rs-go="${escapeHtml(key)}">${escapeHtml(t("resets.reset"))}</button>
          <button class="rs-cancel" data-rs-cancel>${escapeHtml(t("resets.cancel"))}</button>
        </div>
      </div>`;
    }
    if (claiming === key) {
      return `<span class="rs-time detail">${escapeHtml(t("resets.resetting"))}</span><span class="rs-spinner"></span>`;
    }
    const remaining = c.expires_at === null ? null : c.expires_at - Date.now();
    const imminent = remaining !== null && remaining <= 5 * 60_000;
    const time =
      c.expires_at === null
        ? t("resets.expiryUnknown")
        : imminent
          ? t("resets.expiringSoon")
          : fmtExact(c.expires_at);
    return `<span class="rs-time">${escapeHtml(time)}</span><span class="rs-trail">${useBtnHtml(c, key) || countdownHtml(c)}</span>`;
  }

  function nodeHtml(c: ResetCredit, key: string, i: number, last: boolean): string {
    const sev = c.expires_at === null ? "normal" : expirySeverity(c.expires_at - Date.now());
    const cls = [
      "rs-node",
      i === 0 ? "first" : "",
      last ? "last" : "",
      claimBusy() && confirming !== key && claiming !== key ? "dim" : "",
    ]
      .filter(Boolean)
      .join(" ");
    return `<div class="${cls}" data-rs-credit="${escapeHtml(key)}">
      <div class="rs-rail"><span class="rs-dot ${sev}">${i + 1}</span></div>
      <div class="rs-body">${nodeBodyHtml(c, key)}</div>
    </div>`;
  }

  function render(): void {
    const m = liveMetric();
    const el = pop();
    if (!m) {
      close();
      return;
    }
    const all = parseResetCredits(m);
    // Only subtract claimed credits still present in the data — a refresh
    // that already dropped one would double-count the subtraction.
    const claimedNow = all?.filter((c) => claimed.has(creditKey(c))).length ?? 0;
    visible = (all ?? []).filter((c) => !claimed.has(creditKey(c)));
    const count = Math.max(0, (Number(m.value ?? 0) || 0) - claimedNow);

    // A credit awaiting confirmation vanished from the data (background
    // refresh): fold the card and release the pin rather than stranding a
    // pinned popover on a dead node. An in-flight claim owns its state.
    if (confirming && !visible.some((c) => creditKey(c) === confirming)) {
      confirming = null;
      pinned = false;
    }

    // The row itself left the DOM (card collapsed, provider hidden) —
    // nothing to anchor the popover to.
    if (!findAnchor()) {
      close();
      return;
    }

    let html = bannerHtml();
    if (claiming && !visible.some((c) => creditKey(c) === claiming)) {
      // The claim's own forced refresh can drop the in-flight credit a
      // beat before the outcome resolves — keep the spinner row alive so
      // it hands off to the banner instead of blinking out. Only a
      // surviving timeline renders under it; the empty state under a
      // still-running spinner would read as a contradiction.
      html += `<div class="rs-body rs-detached"><span class="rs-time detail">${escapeHtml(t("resets.resetting"))}</span><span class="rs-spinner"></span></div>`;
      html += visible
        .map((c, i) => nodeHtml(c, creditKey(c), i, i === visible.length - 1))
        .join("");
    } else if (visible.length > 0) {
      html += visible
        .map((c, i) => nodeHtml(c, creditKey(c), i, i === visible.length - 1))
        .join("");
    } else if (count > 0) {
      // Credits exist but the expiry list wasn't fetched (usage-body
      // count fallback) — state the count, not "no resets".
      html += `<div class="rs-empty">${CLOCK_SVG}
        <div>${escapeHtml(t("card.nAvailable", { n: count }))}</div>
        <div class="detail">${escapeHtml(t("resets.expiryUnknown"))}</div></div>`;
    } else {
      html += `<div class="rs-empty">${CLOCK_SVG}<div>${escapeHtml(t("resets.none"))}</div></div>`;
    }
    el.innerHTML = html;
    position();
  }

  /// The countdown ⇄ Use swap on node hover re-renders just that node's
  /// trail — rebuilding the whole popover on every mouseover flickers.
  function updateTrail(key: string | null): void {
    if (key === null) return;
    const node = pop().querySelector<HTMLElement>(`[data-rs-credit="${key}"]`);
    const trail = node?.querySelector<HTMLElement>(".rs-trail");
    const credit = visible.find((c) => creditKey(c) === key);
    if (!trail || !credit) return;
    trail.innerHTML = useBtnHtml(credit, key) || countdownHtml(credit);
  }

  function runClaim(key: string): void {
    const credit = visible.find((c) => creditKey(c) === key);
    confirming = null;
    claiming = key;
    render();
    const status = document.querySelector("#status")!;
    status.textContent = t("footer.redeeming");
    // Claude's banked resets redeem through its own endpoint; the claim
    // flow and outcome vocabulary are otherwise identical to Codex's.
    const command =
      providerId === "claude" || providerId.startsWith("claude@")
        ? "claude_redeem_credit"
        : "codex_redeem_credit";
    invoke<RedeemOutcome>(command, {
      creditId: credit?.id ?? key,
      providerId,
      redeemRequestId: keys.get(key),
    })
      .then(async (o) => {
        status.textContent = o.message;
        if (o.outcome === "success") {
          claimed.add(key);
          nothingToReset = true;
          banner = { kind: "success", text: t("resets.claimed") };
          // Await the forced refresh while still pinned: its renderAll
          // re-renders the popover (banner survives) instead of closing it.
          await refresh(true);
        } else if (o.outcome === "nothing_to_reset") {
          // The server spent no credit — the rest would refuse the same
          // way right now, so the Use buttons disable for this session.
          nothingToReset = true;
          banner = { kind: "info", text: t("resets.noNeed") };
        } else {
          claimed.add(key);
          banner = { kind: "warn", text: t("resets.gone") };
          await refresh(true);
        }
      })
      .catch((err) => {
        banner = { kind: "error", text: t("resets.failed") };
        status.textContent = t("footer.redeemFailed", { err: String(err) });
      })
      .finally(() => {
        claiming = null;
        pinned = false;
        if (open) render();
        scheduleHide();
      });
  }

  return {
    /// Cursor entered the row's value chip.
    inlineEnter(target: HTMLElement): void {
      const [pid, lbl] = (target.dataset.resets ?? "").split("|");
      if (!pid || !lbl) return;
      retarget(pid, lbl);
      overInline = true;
      if (hideTimer) {
        clearTimeout(hideTimer);
        hideTimer = null;
      }
      setHot(true);
      if (open) {
        render();
        return;
      }
      if (showTimer) return;
      showTimer = setTimeout(() => {
        showTimer = null;
        if (!overInline) return;
        open = true;
        render();
      }, 400);
    },
    /// Cursor left the row's value chip entirely.
    inlineLeave(): void {
      overInline = false;
      setHot(open);
      scheduleHide();
    },
    detailEnter(): void {
      overDetail = true;
      if (hideTimer) {
        clearTimeout(hideTimer);
        hideTimer = null;
      }
    },
    detailLeave(): void {
      overDetail = false;
      scheduleHide();
    },
    /// Node hover inside the popover: reveal that credit's Use button.
    nodeHover(key: string | null): void {
      if (claimBusy()) return;
      if (key === hovered) return;
      const prev = hovered;
      hovered = key;
      updateTrail(prev);
      updateTrail(hovered);
    },
    /// Click delegation inside the popover.
    click(target: HTMLElement): void {
      const use = target.closest<HTMLElement>("[data-rs-use]");
      if (use) {
        const key = use.dataset.rsUse!;
        if (!keys.has(key)) keys.set(key, crypto.randomUUID());
        banner = null;
        hovered = null;
        confirming = key;
        pinned = true;
        render();
        return;
      }
      if (target.closest("[data-rs-cancel]")) {
        confirming = null;
        pinned = false;
        render();
        scheduleHide();
        return;
      }
      const go = target.closest<HTMLElement>("[data-rs-go]");
      if (go) runClaim(go.dataset.rsGo!);
    },
    /// Every card-list re-render rebuilds the anchor under us — re-read
    /// the fresh metric, re-find the anchor and re-light the chip rather
    /// than closing; render() itself closes when the row or its metric is
    /// gone. A routine refresh must not kill an open timeline or banner.
    onRender(): void {
      if (!open) return;
      render();
      setHot(true);
    },
    onScroll(): void {
      if (open && !pinned) close();
    },
    dismiss(): void {
      close();
    },
  };
})();

// ---------------------------------------------------------------------------
// Refresh + tray strip
// ---------------------------------------------------------------------------

/// Background refreshes must not pay DOM costs nobody can see: while the
/// popover is hidden (99% of the time), rendering is deferred to the next
/// open instead of rebuilding a filter-heavy DOM every refresh interval.
let pendingRender = false;
const sub2ApiSnapshotContexts = new Sub2ApiSnapshotContexts();

function renderIfVisible(): void {
  if (document.hidden) {
    pendingRender = true;
    return;
  }
  pendingRender = false;
  renderAll();
  populatePinnedOptions();
}

function hideFoldedMoonshot(snapshots: Snapshot[]): Snapshot[] {
  const kimi = snapshots.find((s) => s.id === "kimi" && s.status === "ok");
  if (!kimi) return snapshots;
  const wallet = (s: Snapshot) =>
    s.metrics.some((m) => ["API", "Credits used", "Balance", "Vouchers", "Cash"].includes(m.label));
  const moon = snapshots.find((s) => s.id === "moonshot");
  if (wallet(kimi) || !moon || moon.metrics.length === 0) {
    return snapshots.filter((s) => s.id !== "moonshot");
  }
  return snapshots;
}

/// First paint from the previous run's snapshots (disk cache): numbers on
/// screen in milliseconds instead of a blank "Refreshing…" while the
/// slowest provider answers — at boot that wait ran 30-40 seconds. Cards
/// arrive marked stale ("Outdated") and the live fetch replaces them.
async function paintCachedSnapshots(): Promise<void> {
  // Only when a saved layout exists: on a true first run there is no cache
  // anyway, and refresh()'s first-launch detection must see the live list.
  if (config.layout === null) return;
  try {
    const contexts = sub2ApiSnapshotContexts.capture();
    const cached = sub2ApiSnapshotContexts.publish(
      hideFoldedMoonshot(await invoke<Snapshot[]>("cached_usage")), contexts, lastSnapshots,
    );
    // The live fetch may have already landed — never paint over it.
    if (!cached.length || lastSnapshots.length) return;
    lastSnapshots = cached;
    scheduleResetRefresh();
    ensureLayout();
    renderIfVisible();
    requestTraySync();
  } catch {
    // No cache readable — the live fetch paints, as before.
  }
}

function setRefreshLock(on: boolean): void {
  refreshing = on;
  document.body.classList.toggle("refreshing", on);
  document.querySelector("#refresh")?.setAttribute("aria-busy", on ? "true" : "false");
}

function completeRefreshAttempt(generation: number): void {
  completedRefreshGeneration = Math.max(completedRefreshGeneration, generation);
  for (let index = refreshAttemptWaiters.length - 1; index >= 0; index -= 1) {
    if (refreshAttemptWaiters[index].generation <= completedRefreshGeneration) {
      refreshAttemptWaiters.splice(index, 1)[0].resolve();
    }
  }
}

async function forceUsageRefreshAttempt(usageOnly = true): Promise<void> {
  const generation = refreshGeneration + 1;
  const completed = new Promise<void>((resolve) => {
    refreshAttemptWaiters.push({ generation, resolve });
  });
  void refresh(true, usageOnly);
  await completed;
}

async function refresh(force = false, usageOnly = false): Promise<void> {
  void applySeason({ animate: popoverOpen || config.widgetMode });
  if (refreshing) {
    // Remember a forced request instead of dropping it: the in-flight
    // fetch may have started before whatever prompted this one (a saved
    // key, a toggle), so one more pass runs when it finishes.
    if (force) {
      refreshQueuedUsageOnly = refreshQueued ? refreshQueuedUsageOnly && usageOnly : usageOnly;
      refreshQueued = true;
      // The save message (or a stale "Updated") would otherwise sit on
      // the footer until the in-flight fetch ends, and Refresh looks dead.
      document.querySelector("#status")!.textContent = t("footer.refreshing");
    }
    return;
  }
  if (!force && Date.now() - lastFetch < STALE_MS) return;
  setRefreshLock(true);
  const myGen = ++refreshGeneration;
  const status = document.querySelector("#status")!;
  status.textContent = t("footer.refreshing");
  // The spend scan re-reads every session log on a cold start and can take
  // tens of seconds — it must never hold up the usage cards' first paint,
  // or the Refresh button (the lock used to stay on until spend finished).
  const spendPromise = usageOnly
    ? Promise.resolve<ProviderSpend[] | null>(null)
    : invoke<ProviderSpend[]>("fetch_spend").catch(() => null);
  try {
    await unparkRecentlyKeyed();
    const contexts = sub2ApiSnapshotContexts.capture();
    let snapshots = await invoke<Snapshot[]>("fetch_usage", { disabled: [...config.disabled], force });
    // First launch ever (no layout yet): start with just Claude and Codex —
    // their cards are the new-user onboarding. Every other provider waits
    // in Customize regardless of what credentials the PC has.
    if (config.layout === null && snapshots.length > 0) {
      // Families, so extra accounts (claude@work, codex@home) stay on too.
      // recentlyKeyed keeps a key entered during this very first scan.
      // ALL_PROVIDERS too: some ids never come back in this fetch (Moonshot
      // folds into an ok Kimi card) and would otherwise stay enabled.
      const starters = new Set(["claude", "codex"]);
      const offIds = [
        ...new Set([...snapshots.map((s) => s.id), ...ALL_PROVIDERS.map(([id]) => id)]),
      ].filter((id) => !starters.has(providerFamily(id)) && !recentlyKeyed.has(id));
      if (offIds.length) {
        snapshots = snapshots.filter((s) => !offIds.includes(s.id));
        await patchConfig({ disabled: offIds }).catch(() => {});
        await unparkRecentlyKeyed();
      }
    } else if (config.layout) {
      // App updates ship new providers; ones this PC has no credentials for
      // start disabled instead of piling up dead cards. Seen once (a layout
      // entry marks that), so enabling one in Customize sticks.
      const known = config.layout.providers;
      const fresh = snapshots
        .filter(
          (s) =>
            s.status === "no_credentials" &&
            !(s.id in known) &&
            !config.disabled.includes(s.id) &&
            !recentlyKeyed.has(s.id)
        )
        .map((s) => s.id);
      if (fresh.length) {
        for (const id of fresh) known[id] = providerLayout(id);
        await patchConfig({
          disabled: [...config.disabled, ...fresh],
          layout: config.layout,
        }).catch(() => {});
        await unparkRecentlyKeyed();
      }

      // Updates also RETIRE providers; saved layouts keep referencing their
      // ids, which rendered ghost rows in Customize. Prune anything the app
      // no longer knows.
      const valid = new Set(ALL_PROVIDERS.map(([id]) => id));
      // Account-scoped ids (claude@<hash>) are valid whenever their family
      // is — pruning them here would wipe a multi-account user's layout and
      // disabled choices on every launch.
      const isValid = (id: string) => valid.has(id) || valid.has(providerFamily(id));
      const prunedOrder = config.layout.providerOrder.filter(isValid);
      const staleLayout = Object.keys(config.layout.providers).filter((id) => !isValid(id));
      const prunedDisabled = config.disabled.filter(isValid);
      if (
        prunedOrder.length !== config.layout.providerOrder.length ||
        staleLayout.length ||
        prunedDisabled.length !== config.disabled.length
      ) {
        config.layout.providerOrder = prunedOrder;
        for (const id of staleLayout) delete config.layout.providers[id];
        await patchConfig({ layout: config.layout, disabled: prunedDisabled }).catch(() => {});
      }
    }
    snapshots = sub2ApiSnapshotContexts.publish(hideFoldedMoonshot(snapshots), contexts, lastSnapshots);
    for (const s of snapshots) {
      if (s.status !== "no_credentials") recentlyKeyed.delete(s.id);
    }
    // Drop exemptions from saves that happened before this refresh started
    // (a failed save is removed in the catch; a cleared key is removed on
    // empty paste). One follow-up fetch is enough to pick the new key up.
    for (const [id, gen] of [...recentlyKeyed]) {
      if (gen < myGen) recentlyKeyed.delete(id);
    }
    const firstData = lastSnapshots.length === 0;
    lastFetch = Date.now();
    trackResetBursts(lastSnapshots, snapshots);
    lastSnapshots = snapshots;
    scheduleResetRefresh();
    ensureLayout();
    if (!lastLayoutSnapshot && config.layout) {
      lastLayoutSnapshot = JSON.stringify(config.layout);
    }
    renderIfVisible();
    if (firstData && !customizeOpen && !document.hidden) playReveal();
    requestTraySync();
    const time = new Date().toLocaleTimeString(localeTag(), { hour: "2-digit", minute: "2-digit" });
    status.textContent = configSaveError
      ? t("footer.configSaveFailed", { err: configSaveError })
      : t("footer.updated", { time });
  } catch (err) {
    status.textContent = configSaveError
      ? t("footer.configSaveFailed", { err: configSaveError })
      : t("footer.refreshFailed", { err: String(err) });
  } finally {
    setRefreshLock(false);
    completeRefreshAttempt(myGen);
    if (refreshQueued) {
      refreshQueued = false;
      const queuedUsageOnly = refreshQueuedUsageOnly;
      refreshQueuedUsageOnly = true;
      void refresh(true, queuedUsageOnly);
    }
  }
  const spend = await spendPromise;
  if (usageOnly) return;
  spendLoaded = true;
  // Overlapping scans are allowed now that Refresh unlocks before spend
  // finishes. Keep the newest successful result — a later failed scan
  // (null) must not discard dollars an older pass already computed.
  if (spend && myGen >= lastAppliedSpendGen) {
    lastSpend = spend;
    lastAppliedSpendGen = myGen;
    spendScanned = true;
  }
  if (lastSnapshots.length) ensureLayout();
  if (!customizeOpen && lastSnapshots.length) renderIfVisible();
  // Past the finally block, so `refreshing` is false and a forced pass is
  // safe: swap StepFun's "Estimating…" placeholder for the real estimate.
  // Keyed on the scan having landed, not on a StepFun entry: a quiet
  // provider is filtered out of the list, yet its estimate (0) is ready.
  if (
    !stepPlanNudged &&
    spend &&
    lastSnapshots.some(
      (s) =>
        s.id === "stepfun" &&
        s.status === "ok" &&
        s.metrics.some((m) => m.value === "Estimating…"),
    )
  ) {
    stepPlanNudged = true;
    void refresh(true, true);
  }
}

function scheduleAutoRefresh(): void {
  if (refreshTimer !== undefined) window.clearInterval(refreshTimer);
  const minutes = Math.max(1, config.refreshMinutes || 5);
  refreshTimer = window.setInterval(() => void refresh(), minutes * 60 * 1000);
}

// One-shot refresh ~30 s after the soonest upcoming long-window reset,
// so the reset toast lands within ~a minute of the rollover instead of
// waiting for the auto-refresh interval. A provider that hasn't rolled
// the window yet gets ONE retry 90 s later, then we stop guessing.
let resetRefreshTimer: number | undefined;
let resetRetryFor: number | null = null;
const RESET_LONG_WINDOW_MS = 6 * 24 * 3_600_000;

/// A long-window limit that rolled over while the season is active gets a
/// one-shot burst the next time the popover is open (within 6 h).
const pendingBursts = new Map<string, number>();
const BURST_MAX_AGE_MS = 6 * 3_600_000;

function trackResetBursts(prev: Snapshot[], next: Snapshot[]): void {
  if (!document.documentElement.dataset.season) return;
  const oldById = new Map(prev.map((s) => [s.id, s]));
  for (const s of next) {
    const old = oldById.get(s.id);
    if (!old) continue;
    for (const m of s.metrics) {
      const om = old.metrics.find((x) => x.label === m.label);
      if (m.resets_at && om?.resets_at && m.resets_at - om.resets_at >= RESET_LONG_WINDOW_MS) {
        pendingBursts.set(`${s.id}:${m.label}`, Date.now());
      }
    }
  }
}

function playPendingBursts(): void {
  if (!pendingBursts.size) return;
  const now = Date.now();
  for (const [key, at] of [...pendingBursts]) {
    if (now - at > BURST_MAX_AGE_MS) {
      pendingBursts.delete(key);
      continue;
    }
    const el = document.querySelector<HTMLElement>(
      `.metric[data-mkey="${CSS.escape(key)}"]`,
    );
    if (el) {
      el.classList.add("just-reset");
      setTimeout(() => el.classList.remove("just-reset"), 1600);
      pendingBursts.delete(key);
    }
  }
}

let popoverOpen = false;

/// Long-window verdicts for metrics that report no period, keyed by
/// "<snapshot id>:<label>". Decided once per observed resets_at (a reset
/// ≥6 days out, or a ≥6-day jump from the previous reset) and kept until
/// resets_at changes — never re-derived from the shrinking countdown.
/// One entry per metric keeps the map tiny; no eviction needed.
const inferredLongWindow = new Map<string, { resetsAt: number; long: boolean }>();

function scheduleResetRefresh(): void {
  if (resetRefreshTimer !== undefined) {
    window.clearTimeout(resetRefreshTimer);
    resetRefreshTimer = undefined;
  }
  if (!config.notifyReset) return;
  const now = Date.now();
  let soonest: number | null = null;
  let providerLagging = false;
  for (const s of lastSnapshots) {
    if (s.status !== "ok" || s.stale) continue;
    for (const m of s.metrics) {
      if (m.kind !== "progress" || m.resets_at === null) continue;
      let long: boolean;
      if (m.period_ms !== null) {
        long = m.period_ms >= RESET_LONG_WINDOW_MS;
      } else {
        // No declared period: decide once per resets_at and keep the
        // verdict — re-deriving it from the countdown would flip a real
        // weekly to short as the reset approaches.
        const key = `${s.id}:${m.label}`;
        const prev = inferredLongWindow.get(key);
        if (prev && prev.resetsAt === m.resets_at) {
          long = prev.long;
        } else {
          long = m.resets_at - now >= RESET_LONG_WINDOW_MS
            || (prev !== undefined && m.resets_at - prev.resetsAt >= RESET_LONG_WINDOW_MS);
          inferredLongWindow.set(key, { resetsAt: m.resets_at, long });
        }
      }
      if (!long) continue;
      if (m.resets_at > now) {
        if (soonest === null || m.resets_at < soonest) soonest = m.resets_at;
      } else if (m.resets_at === resetRetryFor && now - m.resets_at < 3 * 60_000) {
        providerLagging = true;
      }
    }
  }
  // The next reset moment and a provider-lag retry are both candidates —
  // keep exactly one pending timer, whichever lands first. Forced
  // usage-only refresh: the 60 s lastFetch guard would drop a plain one.
  const candidates: { at: number; kind: "moment" | "retry" }[] = [];
  if (soonest !== null) candidates.push({ at: soonest + 30_000, kind: "moment" });
  if (providerLagging) candidates.push({ at: now + 90_000, kind: "retry" });
  const pick = candidates.sort((a, b) => a.at - b.at)[0];
  if (pick) {
    const t = soonest;
    resetRefreshTimer = window.setTimeout(() => {
      resetRefreshTimer = undefined;
      // providerLagging only matches resets_at === resetRetryFor and the
      // retry clears it, so a lagging provider can retry exactly once.
      resetRetryFor = pick.kind === "moment" ? t : null;
      void refresh(true, true);
    }, Math.min(pick.at - now, 2_147_000_000));
  }
}

const logoPixels = new Map<string, number[]>();

async function rasterizeLogo(id: string): Promise<number[] | null> {
  const cached = logoPixels.get(id);
  if (cached) return cached;
  const svg = PROVIDER_ICONS[id];
  if (!svg) return null;

  const white = svg
    .replace(/fill="(?!none)[^"]*"/g, 'fill="#ffffff"')
    .replace(/stroke="(?!none)[^"]*"/g, 'stroke="#ffffff"');
  const url = URL.createObjectURL(new Blob([white], { type: "image/svg+xml" }));
  try {
    const img = new Image();
    await new Promise<void>((resolve, reject) => {
      img.onload = () => resolve();
      img.onerror = () => reject(new Error("svg load failed"));
      img.src = url;
    });
    const canvas = document.createElement("canvas");
    canvas.width = 32;
    canvas.height = 32;
    const ctx = canvas.getContext("2d")!;
    const scale = 28 / Math.max(img.width || 28, img.height || 28);
    const w = (img.width || 28) * scale;
    const h = (img.height || 28) * scale;
    ctx.drawImage(img, (32 - w) / 2, (32 - h) / 2, w, h);
    const pixels = Array.from(ctx.getImageData(0, 0, 32, 32).data);
    logoPixels.set(id, pixels);
    return pixels;
  } catch {
    return null;
  } finally {
    URL.revokeObjectURL(url);
  }
}

interface TraySyncState {
  snapshots: Snapshot[];
  projection: TrayProjectionConfig;
}

let pendingTraySync: TraySyncState | null = null;
let traySyncRunning = false;
let traySyncFailureShown = false;
let traySyncFailureText = "";

function captureTraySyncState(): TraySyncState {
  const providerOrder = [...(config.layout?.providerOrder ?? [])];
  const providers: Record<string, TrayProjectionProvider> = {};
  for (const id of providerOrder) {
    const layout = liveProviderLayout(id);
    providers[id] = {
      metricOrder: [...layout.metricOrder],
      hidden: [...layout.hidden],
      starred: [...layout.starred],
    };
  }
  return {
    snapshots: lastSnapshots
      .filter((snapshot) => !isCardDisabled(snapshot.id))
      .map((snapshot) => ({
        ...snapshot,
        metrics: snapshot.metrics.map((metric) => ({ ...metric })),
      })),
    projection: {
      disabled: [...new Set([...config.disabled, ...pendingProviderEnables.keys()])],
      providerOrder,
      providers,
      pinned: config.pinned ? { ...config.pinned } : null,
      locale: resolveLocale(config.locale),
    },
  };
}

async function buildTrayStripEntries(state: TraySyncState): Promise<TrayStripEntry[]> {
  const entries: TrayStripEntry[] = [];
  for (const id of state.projection.providerOrder) {
    if (entries.length >= 4) break;
    if (isCardDisabled(id, state.projection.disabled)) continue;
    const layout = state.projection.providers[id];
    if (!layout?.starred.length) continue;
    const snapshot = state.snapshots.find((candidate) => candidate.id === id && candidate.status === "ok");
    if (!snapshot) continue;
    const starredMetrics = (providerFamily(id) === "sub2api"
      ? [sub2ApiPrimaryMetric(snapshot.metrics)].filter((metric): metric is Metric => Boolean(metric?.kind === "progress"))
      : layout.starred
      .filter((label) => !layout.hidden.includes(label))
      .map((label) =>
        snapshot.metrics.find((metric) => metric.label === label && metric.kind === "progress"),
      )
      .filter((metric): metric is Metric => Boolean(metric))
      .slice(0, 2));
    if (!starredMetrics.length) continue;
    const logo = await rasterizeLogo(providerFamily(id));
    if (!logo) continue;
    const values = starredMetrics.map(remainingPercent);
    const name = snapshot.stale ? `⚠ ${snapshot.name}` : snapshot.name;
    let tooltip = `${name}\n${starredMetrics
      .map((metric) =>
        t("tray.left", {
          label: (metric.last_known_at ? "⚠ " : "") + displayMetricLabel(metric.label),
          n: remainingPercent(metric),
        }),
      )
      .join("\n")}`;
    if (providerFamily(id) === "sub2api") {
      const states = sub2ApiStatusDetails(snapshot.metrics).map(displayMetricDetail);
      if (states.length) tooltip += `\n${states.join(" · ")}`;
    }
    entries.push({ id, logo, values, tooltip });
  }
  return entries;
}

function requestTraySync(): void {
  pendingTraySync = captureTraySyncState();
  if (!traySyncRunning) void drainTraySyncQueue();
}

async function drainTraySyncQueue(): Promise<void> {
  if (traySyncRunning) return;
  traySyncRunning = true;
  try {
    while (pendingTraySync) {
      const state = pendingTraySync;
      pendingTraySync = null;
      const entries = await buildTrayStripEntries(state);
      // Rasterizing a logo may yield while the user changes configuration.
      // Skip this stale generation before it reaches either native surface.
      if (pendingTraySync) continue;
      try {
        await invoke("sync_tray_surfaces", {
          snapshots: state.snapshots,
          projection: state.projection,
          entries,
        });
        if (traySyncFailureShown) {
          const status = document.querySelector("#status");
          if (status && status.textContent === traySyncFailureText) {
            status.textContent = configSaveError
              ? t("footer.configSaveFailed", { err: configSaveError })
              : "";
          }
        }
        traySyncFailureShown = false;
        traySyncFailureText = "";
      } catch (err) {
        if (!traySyncFailureShown) {
          const status = document.querySelector("#status");
          const message = t("footer.traySyncFailed", { err: String(err) });
          if (status) status.textContent = message;
          traySyncFailureShown = true;
          traySyncFailureText = message;
        }
      }
    }
  } finally {
    traySyncRunning = false;
    if (pendingTraySync) void drainTraySyncQueue();
  }
}

// ---------------------------------------------------------------------------
// Customize interactions
// ---------------------------------------------------------------------------

interface DragPayload {
  t: "row" | "provider";
  id: string;
  key?: string;
}

let dragPayload: DragPayload | null = null;

/// Rebuilds order + On-Demand membership after a row drop. The sequence is
/// [always..., DIVIDER, onDemand...]; where the row lands relative to the
/// divider decides which side it lives on.
function moveRow(L: ProviderLayout, key: string, target: string): void {
  const always = L.metricOrder.filter((k) => !L.onDemand.includes(k));
  const onDemand = L.metricOrder.filter((k) => L.onDemand.includes(k));
  const seq = [...always, DIVIDER, ...onDemand].filter((k) => k !== key);
  const at = target === DIVIDER ? seq.indexOf(DIVIDER) + 1 : seq.indexOf(target);
  if (at < 0) return;
  seq.splice(at, 0, key);
  const dividerIdx = seq.indexOf(DIVIDER);
  L.metricOrder = seq.filter((k) => k !== DIVIDER);
  L.onDemand = seq.slice(dividerIdx + 1).filter((k) => k !== DIVIDER);
}

function handleCustomizeClick(target: HTMLElement): boolean {
  const expand = target.closest<HTMLElement>("[data-cust-expand]");
  if (expand) {
    const id = expand.dataset.custExpand!;
    if (custExpanded.has(id)) {
      custExpanded.delete(id);
    } else {
      custExpanded.add(id);
    }
    // Toggle in place so the accordion animates instead of re-rendering.
    expand.closest(".customize-block")?.classList.toggle("open", custExpanded.has(id));
    return true;
  }
  const closeBtn = target.closest("[data-customize-close]");
  if (closeBtn) {
    setDrawer(false);
    return true;
  }
  const resetAll = target.closest("[data-reset-all]");
  if (resetAll) {
    void appConfirm({
      title: t("customize.resetTitle"),
      message: t("customize.resetBody"),
      confirmLabel: t("customize.resetConfirm"),
      danger: true,
    }).then((ok) => {
      if (!ok) return;
      // Clearing layout + disabled re-arms the first-launch detection path:
      // the next refresh probes every provider and re-disables only the
      // ones with no credentials on this PC.
      config.layout = null;
      config.disabled = [];
      void patchConfig({ layout: null, disabled: [] }).catch(() => {}).then(() => {
        setDrawer(false);
        void forceUsageRefreshAttempt(false).then(requestTraySync);
      });
    });
    return true;
  }
  const reset = target.closest<HTMLElement>("[data-reset]");
  if (reset && config.layout) {
    const id = reset.dataset.reset!;
    const snapshot = lastSnapshots.find((s) => s.id === id);
    const spend = spendFor(id);
    config.layout.providers[id] = defaultProviderLayout(snapshot, spend, false);
    saveLayout();
    renderAll();
    return true;
  }
  const star = target.closest<HTMLElement>("[data-star]");
  if (star) {
    const [id, key] = star.dataset.star!.split("|");
    const L = providerLayout(id);
    if (liveProviderLayout(id).starred.includes(key)) {
      L.starred = L.starred.filter((k) => k !== key);
    } else if (liveProviderLayout(id).starred.length >= 2) {
      document.querySelector("#status")!.textContent = t("footer.twoStars");
      return true;
    } else {
      L.starred.push(key);
    }
    saveLayout();
    renderAll();
    return true;
  }
  return false;
}

// Rapid toggles used to race: each one snapshotted config.disabled before
// the previous save landed, so only the last toggle survived. Toggles are
// kept as a ledger of pending deltas merged onto whatever config.disabled
// currently is — so changes made by refresh() in the meantime (auto-disable
// of new providers, pruning) survive instead of being overwritten.
let disabledSaveQueue: Promise<unknown> = Promise.resolve();
const pendingToggles: Array<{ id: string; enable: boolean }> = [];

function withPendingToggles(base: string[]): string[] {
  const s = new Set(base);
  for (const t of pendingToggles) {
    if (t.enable) s.delete(t.id);
    else s.add(t.id);
  }
  // A just-saved key wins over a Customize disable still in the queue —
  // the save is "show me this provider".
  for (const id of recentlyKeyed.keys()) s.delete(id);
  return [...s];
}

function handleCustomizeChange(target: HTMLInputElement): void {
  if (target.dataset.enable !== undefined) {
    const id = target.dataset.enable;
    const enable = target.checked;
    const enableGeneration = enable ? markProviderEnablePending(id) : null;
    if (!enable) pendingProviderEnables.delete(id);
    pendingToggles.push({ id, enable });
    config.disabled = withPendingToggles(config.disabled); // optimistic
    renderAll(); // disabled cards vanish from the dashboard immediately
    siteKeyManager(id)?.syncToggle();
    if (!enable) requestTraySync();
    disabledSaveQueue = disabledSaveQueue.then(async () => {
      // Fresh base at save time: includes server truth plus anything
      // refresh() changed while earlier saves were in flight.
      const want = withPendingToggles(config.disabled);
      try {
        await patchConfig({ disabled: want });
      } catch {
        // keep going — the delta stays applied locally
      }
      pendingToggles.shift(); // this task's toggle is now persisted
      // Merge any newer still-pending toggles back on top of the saved state.
      config.disabled = withPendingToggles(config.disabled);
      siteKeyManager(id)?.syncToggle();
      // Only an unmatched enable generation still needs a usage attempt.
      if (
        enableGeneration !== null &&
        pendingProviderEnables.get(id) === enableGeneration
      ) {
        await forceUsageRefreshAttempt();
        finishProviderEnable(id, enableGeneration);
      }
    });
    return;
  }
  if (target.dataset.visible !== undefined) {
    const [id, key] = target.dataset.visible.split("|");
    const L = providerLayout(id);
    if (target.checked) L.hidden = L.hidden.filter((k) => k !== key);
    else if (!L.hidden.includes(key)) L.hidden.push(key);
    saveLayout();
  }
}

// Chromium's default drag snapshot on backdrop-filtered elements captures the
// glass layers behind the card too — a smeared ghost of the whole list. Hand
// it a small opaque pill instead and dim the real card while it's in flight.
let dragGhost: HTMLElement | null = null;

function setDragGhost(e: DragEvent, src: HTMLElement): void {
  const rect = src.getBoundingClientRect();
  const g = src.cloneNode(true) as HTMLElement;
  g.classList.add("drag-ghost");
  g.classList.remove("open"); // ghost of a provider card shows just its header bar
  g.style.width = `${rect.width}px`;
  document.body.appendChild(g);
  e.dataTransfer?.setDragImage(g, e.clientX - rect.left, e.clientY - rect.top);
  dragGhost = g;
  requestAnimationFrame(() => src.classList.add("drag-src"));
}

function setupCustomizeDnD(providersEl: HTMLElement): void {
  providersEl.addEventListener("dragstart", (e) => {
    const row = (e.target as HTMLElement).closest<HTMLElement>("[data-cust-row]");
    if (row) {
      const [id, key] = row.dataset.custRow!.split("|");
      dragPayload = { t: "row", id, key };
      setDragGhost(e as DragEvent, row);
      e.stopPropagation();
      return;
    }
    const block = (e.target as HTMLElement).closest<HTMLElement>("[data-cust-provider]");
    if (block) {
      dragPayload = { t: "provider", id: block.dataset.custProvider! };
      setDragGhost(e as DragEvent, block);
    }
  });

  providersEl.addEventListener("dragend", () => {
    dragGhost?.remove();
    dragGhost = null;
    providersEl.querySelectorAll(".drag-src").forEach((el) => el.classList.remove("drag-src"));
  });

  providersEl.addEventListener("dragover", (e) => {
    if (dragPayload) e.preventDefault();
  });

  providersEl.addEventListener("drop", (e) => {
    if (!dragPayload) return;
    e.preventDefault();
    const target = e.target as HTMLElement;

    if (dragPayload.t === "row") {
      const L = providerLayout(dragPayload.id);
      const divider = target.closest<HTMLElement>("[data-divider]");
      const row = target.closest<HTMLElement>("[data-cust-row]");
      if (divider && divider.dataset.divider === dragPayload.id) {
        moveRow(L, dragPayload.key!, DIVIDER);
      } else if (row) {
        const [tid, tkey] = row.dataset.custRow!.split("|");
        if (tid === dragPayload.id && tkey !== dragPayload.key) moveRow(L, dragPayload.key!, tkey);
      }
      saveLayout();
      renderAll();
    } else if (config.layout) {
      const block = target.closest<HTMLElement>("[data-cust-provider]");
      if (block && block.dataset.custProvider !== dragPayload.id) {
        const order = config.layout.providerOrder.filter((p) => p !== dragPayload!.id);
        const at = order.indexOf(block.dataset.custProvider!);
        order.splice(at < 0 ? order.length : at, 0, dragPayload.id);
        config.layout.providerOrder = order;
        saveLayout();
        renderAll();
      }
    }
    dragPayload = null;
    // renderAll() replaces the dragged node, so dragend may never bubble
    // back up — clean the ghost here too.
    dragGhost?.remove();
    dragGhost = null;
  });
}

// ---------------------------------------------------------------------------
// Settings pane
// ---------------------------------------------------------------------------

interface OneNewApiKeyDto {
  id: string;
  label: string;
  has_api_key: boolean;
}

interface OneNewApiSiteDto {
  id: string;
  name: string;
  base_url: string;
  keys: OneNewApiKeyDto[];
}

interface OneNewApiCreatedKeyDto {
  site: OneNewApiSiteDto;
  key_id: string;
  first_key: boolean;
}

type OneNewApiCreateSiteResult =
  | { status: "created"; site: OneNewApiSiteDto }
  | { status: "duplicate"; site_id: string };

// The two manual-key families share settings and lifecycle UX, while each
// backend keeps its own credential store and protocol.
function createSiteKeyManager(ONA_FAMILY: "onenewapi" | "sub2api") {
const prefix = ONA_FAMILY === "onenewapi" ? "ona" : "sub2api";
function query<E extends Element = Element>(selector: string): E | null {
  const scoped = selector.replace(/^#ona-/, `#${prefix}-`).replace(/^#onenewapi-/, `#${ONA_FAMILY}-`);
  const root = scoped.startsWith("[data-ona-")
    ? document.querySelector(`#${ONA_FAMILY}-sites`) : document;
  return root?.querySelector<E>(scoped) ?? null;
}

let onaSites: OneNewApiSiteDto[] = [];
let onaSitesLoaded = false;
const onaExpanded = new Set<string>();
let onaEditingId: string | null = null;
let onaEditingKeyId: string | null = null;
let onaBusy = false;

function isOnaKeyCardId(id: string): boolean {
  return providerFamily(id) === ONA_FAMILY && id !== ONA_FAMILY;
}

function onaSnapshotId(keyId: string): string {
  return `${ONA_FAMILY}@${keyId}`;
}

function onaFindConfiguredKey(
  snapshotId: string,
): { site: OneNewApiSiteDto; key: OneNewApiKeyDto } | undefined {
  if (providerFamily(snapshotId) !== ONA_FAMILY) return undefined;
  const keyId = snapshotId.slice(ONA_FAMILY.length + 1);
  if (!keyId) return undefined;
  for (const site of onaSites) {
    const key = site.keys.find((k) => k.id === keyId);
    if (key) return { site, key };
  }
  return undefined;
}

function onaCardName(snapshotId: string): string | undefined {
  const found = onaFindConfiguredKey(snapshotId);
  return found ? `${found.site.name} · ${found.key.label}` : undefined;
}

function syncOneNewApiFamilyToggle(): void {
  const el = query<HTMLInputElement>("#ona-family-enabled");
  if (el) el.checked = !config.disabled.includes(ONA_FAMILY);
}

function foldOnaKeysIntoLayout(layout: Layout | null = config.layout): boolean {
  if (!layout) return false;
  let changed = false;
  for (const site of onaSites) {
    for (const key of site.keys) {
      const id = onaSnapshotId(key.id);
      if (!layout.providerOrder.includes(id)) {
        layout.providerOrder.push(id);
        changed = true;
      }
    }
  }
  return changed;
}

function configuredOnaSnapshotIds(): Set<string> {
  const keep = new Set<string>();
  for (const site of onaSites) {
    for (const key of site.keys) keep.add(onaSnapshotId(key.id));
  }
  return keep;
}

/// Drop layout/disabled/pin/cache for keys that are no longer in onaSites.
/// Only call after a successful list — an empty failed load would wipe live cards.
function pruneGoneOnaKeys(): boolean {
  const keep = configuredOnaSnapshotIds();
  let changed = false;
  const beforeSnaps = lastSnapshots.length;
  lastSnapshots = lastSnapshots.filter((s) => !isOnaKeyCardId(s.id) || keep.has(s.id));
  if (lastSnapshots.length !== beforeSnaps) changed = true;

  const layout = config.layout;
  if (layout) {
    const nextOrder = layout.providerOrder.filter((id) => !isOnaKeyCardId(id) || keep.has(id));
    if (nextOrder.length !== layout.providerOrder.length) {
      layout.providerOrder = nextOrder;
      changed = true;
    }
    for (const id of Object.keys(layout.providers)) {
      if (isOnaKeyCardId(id) && !keep.has(id)) {
        delete layout.providers[id];
        changed = true;
      }
    }
  }

  const nextDisabled = config.disabled.filter((id) => !isOnaKeyCardId(id) || keep.has(id));
  if (nextDisabled.length !== config.disabled.length) {
    config.disabled = nextDisabled;
    changed = true;
  }

  if (config.pinned && isOnaKeyCardId(config.pinned.provider) && !keep.has(config.pinned.provider)) {
    config.pinned = null;
    changed = true;
  }
  return changed;
}

function onaTotalKeys(sites: OneNewApiSiteDto[] = onaSites): number {
  return sites.reduce((n, site) => n + site.keys.length, 0);
}

function applyOneNewApiSite(site: OneNewApiSiteDto): void {
  const i = onaSites.findIndex((s) => s.id === site.id);
  if (i >= 0) onaSites[i] = site;
  else onaSites.push(site);
}

function paintOneNewApiCardNames(site: OneNewApiSiteDto): void {
  for (const key of site.keys) {
    const id = onaSnapshotId(key.id);
    const name = `${site.name} · ${key.label}`;
    const snap = lastSnapshots.find((s) => s.id === id);
    if (snap) snap.name = name;
  }
  renderIfVisible();
  requestTraySync();
}

function invalidateSub2ApiContext(keyIds: string[], clearUsage: boolean): void {
  if (ONA_FAMILY !== "sub2api") return;
  const ids = keyIds.map(onaSnapshotId);
  sub2ApiSnapshotContexts.invalidate(ids);
  if (clearUsage) {
    const removed = new Set(ids);
    lastSnapshots = lastSnapshots.filter((snapshot) => !removed.has(snapshot.id));
    renderIfVisible();
    requestTraySync();
  }
}

/// Match Pane's origin canonicalization enough to skip a fake migrate
/// confirm when the user only added `/` or `/v1`.
function oneNewApiOriginKey(raw: string): string | null {
  try {
    const url = new URL(raw.trim());
    if (
      !["http:", "https:"].includes(url.protocol) ||
      url.username ||
      url.password ||
      url.search ||
      url.hash ||
      !["/", "/v1", "/v1/"].includes(url.pathname)
    ) {
      return null;
    }
    return url.origin.toLowerCase();
  } catch {
    return null;
  }
}

function setOneNewApiStatus(key: string, vars?: Record<string, string | number>): void {
  const el = query("#status");
  if (el) el.textContent = t(ONA_FAMILY === "sub2api" && key === "footer.onenewapiFailed" ? "footer.sub2apiFailed" : key, vars);
}

function isOnaFingerprintMismatch(err: unknown): boolean {
  const raw = String(err);
  return raw.includes("status fingerprint mismatch") || /status endpoint:\s*HTTP 404\b/i.test(raw);
}

function setOneNewApiCaughtError(err: unknown, probe = false): void {
  if (ONA_FAMILY === "onenewapi" && isOnaFingerprintMismatch(err)) {
    setOneNewApiStatus("footer.onenewapiNotCompatible");
    return;
  }
  setOneNewApiStatus(probe ? "footer.onenewapiProbeFailed" : "footer.onenewapiFailed", {
    err: String(err),
  });
}

function renderOneNewApiKey(site: OneNewApiSiteDto, key: OneNewApiKeyDto): string {
  if (onaEditingKeyId === key.id) {
    return `<li class="ona-key">
      <form class="ona-key-edit" data-ona-edit-key-form="${escapeHtml(site.id)}" data-ona-key="${escapeHtml(key.id)}" autocomplete="off">
        <input type="text" spellcheck="false" data-ona-key-label value="${escapeHtml(key.label)}" placeholder="${escapeHtml(t("settings.onenewapiKeyLabelPh"))}" />
        <input type="password" data-ona-key-secret value="" placeholder="${escapeHtml(t("settings.onenewapiKeySecretPh"))}" autocomplete="new-password" />
        <p class="settings-note ona-key-hint">${escapeHtml(t("settings.onenewapiKeyKeepHint"))}</p>
        <div class="ona-edit-actions">
          <button type="submit">${escapeHtml(t("settings.onenewapiSaveKey"))}</button>
          <button type="button" data-ona-cancel-key>${escapeHtml(t("dialog.cancel"))}</button>
        </div>
      </form>
    </li>`;
  }
  const present = key.has_api_key
    ? `<span class="ona-key-has" title="${escapeHtml(t("footer.onenewapiKeySaved"))}">✓</span>`
    : "";
  return `<li class="ona-key">
    <div class="ona-key-row">
      <span class="ona-key-label">${escapeHtml(key.label)}</span>
      ${present}
      <button type="button" class="mini-btn" data-ona-edit-key="${escapeHtml(key.id)}">${escapeHtml(t("settings.onenewapiEdit"))}</button>
      <button type="button" class="mini-btn danger" data-ona-delete-key="${escapeHtml(key.id)}">${escapeHtml(t("settings.onenewapiDeleteKey"))}</button>
    </div>
  </li>`;
}

function renderOneNewApiSite(site: OneNewApiSiteDto): string {
  const open = onaExpanded.has(site.id) || site.keys.length === 0;
  const editing = onaEditingId === site.id;
  const keysHtml = site.keys.length
    ? `<ul class="ona-keys">${site.keys.map((k) => renderOneNewApiKey(site, k)).join("")}</ul>`
    : `<p class="ona-keys-empty">${escapeHtml(t("settings.onenewapiNoKeys"))}</p>`;
  const head = editing
    ? `<form class="ona-edit" data-ona-edit-form="${escapeHtml(site.id)}">
        <input type="text" spellcheck="false" data-ona-edit-name value="${escapeHtml(site.name)}" placeholder="${escapeHtml(t("settings.onenewapiNamePh"))}" />
        <input type="text" spellcheck="false" data-ona-edit-url value="${escapeHtml(site.base_url)}" placeholder="${escapeHtml(t("settings.onenewapiUrlPh"))}" />
        <div class="ona-edit-actions">
          <button type="submit">${escapeHtml(t("settings.save"))}</button>
          <button type="button" data-ona-cancel>${escapeHtml(t("dialog.cancel"))}</button>
        </div>
      </form>`
    : `<p class="ona-site-url">${escapeHtml(site.base_url)}</p>`;
  const addKey = `<form class="ona-key-add" data-ona-add-key="${escapeHtml(site.id)}" autocomplete="off">
        <input type="text" spellcheck="false" data-ona-add-label placeholder="${escapeHtml(t("settings.onenewapiKeyLabelPh"))}" />
        <div class="ona-add-row">
          <input type="password" data-ona-add-secret placeholder="${escapeHtml(t("settings.onenewapiKeySecretPh"))}" autocomplete="new-password" />
          <button type="submit">${escapeHtml(t("settings.onenewapiAddKey"))}</button>
        </div>
      </form>`;
  return `
    <article class="ona-site${open ? " open" : ""}" data-ona-site="${escapeHtml(site.id)}">
      <div class="ona-site-head">
        <button type="button" class="ona-site-toggle" data-ona-toggle="${escapeHtml(site.id)}">
          <span class="ona-site-name">${escapeHtml(site.name)}</span>
          <span class="chev">⌄</span>
        </button>
        <button type="button" class="mini-btn" data-ona-edit="${escapeHtml(site.id)}">${escapeHtml(t("settings.onenewapiEdit"))}</button>
        <button type="button" class="mini-btn danger" data-ona-delete="${escapeHtml(site.id)}">${escapeHtml(t("settings.onenewapiDelete"))}</button>
      </div>
      <div class="acc-body"><div class="acc-inner">${head}${keysHtml}${addKey}</div></div>
    </article>`;
}

function renderOneNewApiSettings(): void {
  const host = query("#onenewapi-sites");
  if (!host) return;
  host.innerHTML = onaSites.map(renderOneNewApiSite).join("");
  syncOneNewApiFamilyToggle();
}

function focusOneNewApiSite(id: string): void {
  onaExpanded.add(id);
  query("#onenewapi-sites")?.closest(".acc-group")?.classList.add("open");
  renderOneNewApiSettings();
  requestAnimationFrame(() => {
    query(`[data-ona-site="${CSS.escape(id)}"]`)?.scrollIntoView({
      block: "nearest",
      behavior: "smooth",
    });
  });
}

async function loadOneNewApiSites(opts?: { focusId?: string }): Promise<void> {
  try {
    onaSites = await invoke<OneNewApiSiteDto[]>(`${ONA_FAMILY}_list_sites`);
    onaSitesLoaded = true;
  } catch (err) {
    setOneNewApiStatus("footer.onenewapiFailed", { err: String(err) });
    if (opts?.focusId) {
      focusOneNewApiSite(opts.focusId);
    } else {
      renderOneNewApiSettings();
    }
    if (customizeOpen) renderDrawerBody();
    return;
  }
  const folded = foldOnaKeysIntoLayout();
  const pruned = pruneGoneOnaKeys();
  if ((folded || pruned) && config.layout) {
    void patchConfig({
      layout: config.layout,
      disabled: config.disabled,
      pinned: config.pinned,
    }).catch(() => {});
  }
  for (const site of onaSites) {
    if (site.keys.length === 0) onaExpanded.add(site.id);
  }
  if (opts?.focusId) {
    focusOneNewApiSite(opts.focusId);
  } else {
    renderOneNewApiSettings();
  }
  if (customizeOpen) renderDrawerBody();
}

async function createOneNewApiSite(): Promise<void> {
  if (onaBusy) return;
  const nameInput = query<HTMLInputElement>("#ona-add-name");
  const urlInput = query<HTMLInputElement>("#ona-add-url");
  const secretInput = query<HTMLInputElement>("#ona-add-secret");
  const name = nameInput?.value.trim() ?? "";
  const baseUrl = urlInput?.value.trim() ?? "";
  const apiKey = secretInput?.value ?? "";
  if (!baseUrl) {
    setOneNewApiStatus("settings.onenewapiUrlRequired");
    urlInput?.focus();
    return;
  }
  onaBusy = true;
  try {
    const result = await invoke<OneNewApiCreateSiteResult>(`${ONA_FAMILY}_create_site`, {
      name,
      baseUrl,
    });
    const siteId = result.status === "duplicate" ? result.site_id : result.site.id;
    if (nameInput) nameInput.value = "";
    if (urlInput) urlInput.value = "";
    if (result.status === "duplicate" && !apiKey.trim()) {
      if (secretInput) secretInput.value = "";
      setOneNewApiStatus("footer.onenewapiDuplicate");
      await loadOneNewApiSites(siteId ? { focusId: siteId } : undefined);
      return;
    }
    if (apiKey.trim() && siteId) {
      const keyResult = await invoke<OneNewApiCreatedKeyDto>(`${ONA_FAMILY}_create_key`, {
        siteId,
        label: "",
        apiKey,
      });
      if (secretInput) secretInput.value = "";
      applyOneNewApiSite(keyResult.site);
      setOneNewApiStatus("footer.onenewapiKeySaved");
      await enableNewOneNewApiKey(keyResult.key_id, keyResult.first_key);
      await loadOneNewApiSites(siteId ? { focusId: siteId } : undefined);
      return;
    }
    if (secretInput) secretInput.value = "";
    setOneNewApiStatus("footer.onenewapiSaved");
    await loadOneNewApiSites(siteId ? { focusId: siteId } : undefined);
  } catch (err) {
    setOneNewApiCaughtError(err);
  } finally {
    onaBusy = false;
  }
}

async function saveOneNewApiSite(id: string): Promise<void> {
  if (onaBusy) return;
  const block = query(`[data-ona-site="${CSS.escape(id)}"]`);
  const name = block?.querySelector<HTMLInputElement>("[data-ona-edit-name]")?.value.trim() ?? "";
  const baseUrl = block?.querySelector<HTMLInputElement>("[data-ona-edit-url]")?.value.trim() ?? "";
  const current = onaSites.find((s) => s.id === id);
  if (!current) return;
  if (!baseUrl) {
    setOneNewApiStatus("settings.onenewapiUrlRequired");
    return;
  }
  const candidateOrigin = oneNewApiOriginKey(baseUrl);
  if (!candidateOrigin) {
    setOneNewApiStatus("footer.onenewapiFailed", { err: t("settings.siteInvalidUrl") });
    return;
  }
  const urlChanged = candidateOrigin !== oneNewApiOriginKey(current.base_url);
  onaBusy = true;
  try {
    if (urlChanged) {
      try {
        if (ONA_FAMILY === "onenewapi") await invoke("onenewapi_probe_site", { baseUrl });
      } catch (err) {
        setOneNewApiCaughtError(err, true);
        return;
      }
      const ok = await appConfirm({
        title: t("settings.onenewapiMigrateTitle"),
        message: t("settings.onenewapiMigrateBody", { n: current.keys.length }),
        confirmLabel: t("settings.onenewapiMigrateConfirm"),
        danger: true,
      });
      if (!ok) return;
    }
    const patch = { id, name, baseUrl };
    const saved = await invoke<OneNewApiSiteDto>(`${ONA_FAMILY}_update_site`, patch);
    if (ONA_FAMILY === "sub2api") {
      applyOneNewApiSite(saved);
      if (urlChanged || saved.name !== current.name) {
        invalidateSub2ApiContext(current.keys.map((key) => key.id), urlChanged);
      }
      if (!urlChanged) paintOneNewApiCardNames(saved);
    }
    onaEditingId = null;
    onaExpanded.add(id);
    setOneNewApiStatus("footer.onenewapiSaved");
    await loadOneNewApiSites();
    if (urlChanged) await forceUsageRefreshAttempt();
    else {
      const site = onaSites.find((s) => s.id === id);
      if (site) paintOneNewApiCardNames(site);
    }
  } catch (err) {
    setOneNewApiCaughtError(err);
  } finally {
    onaBusy = false;
  }
}

async function deleteOneNewApiSite(id: string): Promise<void> {
  if (onaBusy) return;
  const site = onaSites.find((s) => s.id === id);
  if (!site) return;
  const ok = await appConfirm({
    title: t("settings.onenewapiDeleteTitle"),
    message: t("settings.onenewapiDeleteBody", { n: site.keys.length }),
    confirmLabel: t("settings.onenewapiDeleteConfirm"),
    danger: true,
  });
  if (!ok) return;
  onaBusy = true;
  try {
    await invoke(`${ONA_FAMILY}_delete_site`, { id });
    invalidateSub2ApiContext(site.keys.map((key) => key.id), true);
    onaSites = onaSites.filter((candidate) => candidate.id !== id);
    onaExpanded.delete(id);
    if (onaEditingId === id) onaEditingId = null;
    if (site.keys.some((k) => k.id === onaEditingKeyId)) onaEditingKeyId = null;
    setOneNewApiStatus("footer.onenewapiDeleted");
    await loadOneNewApiSites();
    await forceUsageRefreshAttempt();
    requestTraySync();
  } catch (err) {
    setOneNewApiStatus("footer.onenewapiFailed", { err: String(err) });
  } finally {
    onaBusy = false;
  }
}

async function enableNewOneNewApiKey(keyId: string, wasZeroKeys: boolean): Promise<void> {
  const snapshotId = keyId ? onaSnapshotId(keyId) : "";
  // Mark before patch/refresh so first-run auto-disable cannot park them.
  if (snapshotId) recentlyKeyed.set(snapshotId, refreshGeneration);
  if (wasZeroKeys) recentlyKeyed.set(ONA_FAMILY, refreshGeneration);

  const pending: Array<{ id: string; gen: number }> = [];
  if (wasZeroKeys) {
    if (snapshotId) pending.push({ id: snapshotId, gen: markProviderEnablePending(snapshotId) });
    pending.push({ id: ONA_FAMILY, gen: markProviderEnablePending(ONA_FAMILY) });
  } else if (snapshotId && config.disabled.includes(snapshotId)) {
    pending.push({ id: snapshotId, gen: markProviderEnablePending(snapshotId) });
  }

  const remove = new Set<string>();
  if (snapshotId) remove.add(snapshotId);
  if (wasZeroKeys) remove.add(ONA_FAMILY);
  if (remove.size && config.disabled.some((id) => remove.has(id))) {
    await patchConfig({
      disabled: config.disabled.filter((id) => !remove.has(id)),
    }).catch((err) => {
      if (ONA_FAMILY !== "sub2api") return;
      for (const id of remove) recentlyKeyed.delete(id);
      for (const p of pending) finishProviderEnable(p.id, p.gen);
      throw err;
    });
  }
  await forceUsageRefreshAttempt();
  if (pending.length) {
    for (const p of pending) finishProviderEnable(p.id, p.gen);
  } else {
    requestTraySync();
  }
}

async function createOneNewApiKey(siteId: string): Promise<void> {
  if (onaBusy) return;
  const block = query(`[data-ona-site="${CSS.escape(siteId)}"]`);
  const labelInput = block?.querySelector<HTMLInputElement>("[data-ona-add-label]");
  const secretInput = block?.querySelector<HTMLInputElement>("[data-ona-add-secret]");
  const label = labelInput?.value.trim() ?? "";
  const apiKey = secretInput?.value ?? "";
  if (!apiKey.trim()) {
    secretInput?.focus();
    return;
  }
  onaBusy = true;
  try {
    const created = await invoke<OneNewApiCreatedKeyDto>(`${ONA_FAMILY}_create_key`, {
      siteId,
      label,
      apiKey,
    });
    if (secretInput) secretInput.value = "";
    if (labelInput) labelInput.value = "";
    applyOneNewApiSite(created.site);
    onaEditingKeyId = null;
    onaExpanded.add(siteId);
    setOneNewApiStatus("footer.onenewapiKeySaved");
    await enableNewOneNewApiKey(created.key_id, created.first_key);
    await loadOneNewApiSites();
  } catch (err) {
    setOneNewApiStatus("footer.onenewapiFailed", { err: String(err) });
  } finally {
    onaBusy = false;
  }
}

async function saveOneNewApiKey(siteId: string, keyId: string): Promise<void> {
  if (onaBusy) return;
  const form = query(
    `[data-ona-edit-key-form="${CSS.escape(siteId)}"][data-ona-key="${CSS.escape(keyId)}"]`,
  );
  const label = form?.querySelector<HTMLInputElement>("[data-ona-key-label]")?.value.trim() ?? "";
  const apiKey = form?.querySelector<HTMLInputElement>("[data-ona-key-secret]")?.value ?? "";
  onaBusy = true;
  try {
    const patch: { siteId: string; keyId: string; label: string; apiKey?: string } = {
      siteId,
      keyId,
      label,
    };
    if (apiKey.trim()) patch.apiKey = apiKey;
    const site = await invoke<OneNewApiSiteDto>(`${ONA_FAMILY}_update_key`, patch);
    const secret = form?.querySelector<HTMLInputElement>("[data-ona-key-secret]");
    if (secret) secret.value = "";
    applyOneNewApiSite(site);
    invalidateSub2ApiContext([keyId], Boolean(patch.apiKey));
    if (!patch.apiKey || ONA_FAMILY !== "sub2api") {
      paintOneNewApiCardNames(site);
    }
    onaEditingKeyId = null;
    onaExpanded.add(siteId);
    setOneNewApiStatus("footer.onenewapiKeySaved");
    await loadOneNewApiSites();
    await forceUsageRefreshAttempt();
    requestTraySync();
  } catch (err) {
    setOneNewApiStatus("footer.onenewapiFailed", { err: String(err) });
  } finally {
    onaBusy = false;
  }
}

async function deleteOneNewApiKey(siteId: string, keyId: string): Promise<void> {
  if (onaBusy) return;
  onaBusy = true;
  try {
    const site = await invoke<OneNewApiSiteDto>(`${ONA_FAMILY}_delete_key`, { siteId, keyId });
    invalidateSub2ApiContext([keyId], true);
    applyOneNewApiSite(site);
    if (onaEditingKeyId === keyId) onaEditingKeyId = null;
    onaExpanded.add(siteId);
    await loadOneNewApiSites();
    await forceUsageRefreshAttempt();
    requestTraySync();
  } catch (err) {
    setOneNewApiStatus("footer.onenewapiFailed", { err: String(err) });
  } finally {
    onaBusy = false;
  }
}

function handleOneNewApiClick(target: HTMLElement): void {
  const toggle = target.closest<HTMLElement>("[data-ona-toggle]");
  if (toggle) {
    const id = toggle.dataset.onaToggle!;
    if (onaExpanded.has(id)) {
      onaExpanded.delete(id);
      if (onaEditingId === id) onaEditingId = null;
      const site = onaSites.find((s) => s.id === id);
      if (site?.keys.some((k) => k.id === onaEditingKeyId)) onaEditingKeyId = null;
    } else {
      onaExpanded.add(id);
    }
    renderOneNewApiSettings();
    return;
  }
  const editKey = target.closest<HTMLElement>("[data-ona-edit-key]");
  if (editKey) {
    const keyId = editKey.dataset.onaEditKey!;
    if (onaEditingKeyId === keyId) return;
    onaEditingKeyId = keyId;
    const siteId = editKey.closest<HTMLElement>("[data-ona-site]")?.dataset.onaSite;
    if (siteId) onaExpanded.add(siteId);
    renderOneNewApiSettings();
    requestAnimationFrame(() => {
      query<HTMLInputElement>(`[data-ona-key="${CSS.escape(keyId)}"] [data-ona-key-label]`)
        ?.focus();
    });
    return;
  }
  const edit = target.closest<HTMLElement>("[data-ona-edit]");
  if (edit) {
    const id = edit.dataset.onaEdit!;
    if (onaEditingId === id) return;
    onaEditingId = id;
    onaExpanded.add(id);
    renderOneNewApiSettings();
    requestAnimationFrame(() => {
      query<HTMLInputElement>(`[data-ona-site="${CSS.escape(id)}"] [data-ona-edit-name]`)
        ?.focus();
    });
    return;
  }
  const cancelKey = target.closest<HTMLElement>("[data-ona-cancel-key]");
  if (cancelKey) {
    onaEditingKeyId = null;
    renderOneNewApiSettings();
    return;
  }
  const cancel = target.closest<HTMLElement>("[data-ona-cancel]");
  if (cancel) {
    onaEditingId = null;
    renderOneNewApiSettings();
  }
}

function initOneNewApiSettings(): void {
  const addForm = query<HTMLFormElement>("#onenewapi-add");
  addForm?.addEventListener("submit", (e) => {
    e.preventDefault();
    void createOneNewApiSite();
  });
  query<HTMLInputElement>("#ona-family-enabled")?.addEventListener("change", (e) => {
    const input = e.currentTarget as HTMLInputElement;
    input.dataset.enable = ONA_FAMILY;
    handleCustomizeChange(input);
  });
  const host = query("#onenewapi-sites");
  host?.addEventListener("click", (e) => {
    const target = e.target as HTMLElement;
    const delKey = target.closest<HTMLElement>("[data-ona-delete-key]");
    if (delKey) {
      e.preventDefault();
      const siteId = delKey.closest<HTMLElement>("[data-ona-site]")?.dataset.onaSite;
      if (siteId) void deleteOneNewApiKey(siteId, delKey.dataset.onaDeleteKey!);
      return;
    }
    const del = target.closest<HTMLElement>("[data-ona-delete]");
    if (del) {
      e.preventDefault();
      void deleteOneNewApiSite(del.dataset.onaDelete!);
      return;
    }
    handleOneNewApiClick(target);
  });
  host?.addEventListener("submit", (e) => {
    const target = e.target as HTMLElement;
    const addKey = target.closest<HTMLElement>("[data-ona-add-key]");
    if (addKey) {
      e.preventDefault();
      void createOneNewApiKey(addKey.dataset.onaAddKey!);
      return;
    }
    const editKey = target.closest<HTMLElement>("[data-ona-edit-key-form]");
    if (editKey) {
      e.preventDefault();
      void saveOneNewApiKey(editKey.dataset.onaEditKeyForm!, editKey.dataset.onaKey!);
      return;
    }
    const form = target.closest<HTMLElement>("[data-ona-edit-form]");
    if (!form) return;
    e.preventDefault();
    void saveOneNewApiSite(form.dataset.onaEditForm!);
  });
}

return {
  family: ONA_FAMILY,
  get loaded() { return onaSitesLoaded; },
  findKey: onaFindConfiguredKey,
  cardName: onaCardName,
  totalKeys: onaTotalKeys,
  isKeyCard: isOnaKeyCardId,
  foldLayout: foldOnaKeysIntoLayout,
  load: loadOneNewApiSites,
  render: renderOneNewApiSettings,
  init: initOneNewApiSettings,
  syncToggle: syncOneNewApiFamilyToggle,
};
}

const siteKeyManagers = [createSiteKeyManager("onenewapi"), createSiteKeyManager("sub2api")];
function siteKeyManager(id: string) {
  return siteKeyManagers.find((manager) => manager.family === providerFamily(id));
}

// ---------------------------------------------------------------------
// Extra MiniMax plans: every key saved in the MiniMax key field beyond
// the main one is another plan on the same MiniMax card — its bars show
// as "5 Hours · <name>" / "Weekly · <name>". They are listed under the
// field for renaming and removing; the mcode login is not listed.
// ---------------------------------------------------------------------
interface MinimaxAccount {
  id: string;
  name: string;
  cardId: string;
}
let minimaxAccounts: MinimaxAccount[] = [];
let minimaxBusy = false;

/// The MiniMax card's saved row settings name a plan's rows by label
/// ("5 Hours · Work"). Renaming a plan carries its order, Show more,
/// hidden and star choices (and the tray pin) to the new labels;
/// removing one (`to` undefined) drops them.
function retargetMinimaxRows(from: string, to: string | undefined): void {
  const suffix = ` · ${from}`;
  const next = (label: string): string | undefined =>
    label.endsWith(suffix) ? (to === undefined ? undefined : `${label.slice(0, -suffix.length)} · ${to}`) : label;
  const remap = (labels: string[]): string[] =>
    labels.map(next).filter((label): label is string => label !== undefined);
  const L = config.layout?.providers.minimax;
  if (L) {
    L.metricOrder = remap(L.metricOrder);
    L.onDemand = remap(L.onDemand);
    L.hidden = remap(L.hidden);
    L.starred = remap(L.starred);
    void patchConfig({ layout: config.layout }).catch(() => {});
  }
  if (config.pinned?.provider === "minimax" && config.pinned.label.endsWith(suffix)) {
    const label = next(config.pinned.label);
    config.pinned = label ? { provider: "minimax", label } : null;
    void patchConfig({ pinned: config.pinned }).catch(() => {});
  }
}

function setMinimaxStatus(key: string, vars: Record<string, string | number>): void {
  const el = document.querySelector("#status");
  if (el) el.textContent = t(key, vars);
}

function renderMinimaxAccounts(): void {
  const list = document.querySelector<HTMLElement>("#minimax-accounts");
  if (!list) return;
  list.innerHTML = minimaxAccounts
    .map(
      (a) => `
      <li class="ona-key"><div class="ona-key-row">
        <input class="minimax-account-name" type="text" spellcheck="false" maxlength="40"
          data-minimax-rename="${escapeHtml(a.id)}" value="${escapeHtml(a.name)}"
          title="${escapeHtml(t("settings.minimaxAccountNameTip"))}" />
        <button type="button" class="mini-btn" data-minimax-remove="${escapeHtml(a.id)}">${escapeHtml(
          t("settings.minimaxAccountRemove"),
        )}</button>
      </div></li>`,
    )
    .join("");
}

async function loadMinimaxAccounts(): Promise<void> {
  try {
    minimaxAccounts = await invoke<MinimaxAccount[]>("minimax_accounts_list");
  } catch (err) {
    setMinimaxStatus("footer.minimaxAccountFailed", { err: String(err) });
  }
  renderMinimaxAccounts();
}

/// Save from the MiniMax key field. Every key saved there is another
/// plan on the MiniMax card; only the first key on a PC with no MiniMax Code sign-in
/// (and an empty field, which clears) is the card's main key. Returns
/// false when the generic key path should handle the save.
async function saveMinimaxKey(): Promise<boolean> {
  const keyEl = document.querySelector<HTMLInputElement>("#key-minimax")!;
  const key = keyEl.value;
  if (!key.trim()) return false;
  if (minimaxBusy) return true;
  minimaxBusy = true;
  try {
    const saved = await invoke<{ kind: "main" } | { kind: "account"; account: MinimaxAccount }>(
      "minimax_key_save",
      { key },
    );
    if (saved.kind === "main") return false;
    const account = saved.account;
    // Same as any pasted key: saving one says "show me MiniMax".
    recentlyKeyed.set("minimax", refreshGeneration);
    if (config.disabled.includes("minimax")) {
      await patchConfig({ disabled: config.disabled.filter((id) => id !== "minimax") }).catch(() => {});
    }
    keyEl.value = "";
    await loadMinimaxAccounts();
    setMinimaxStatus("footer.minimaxAccountAdded", { name: `MiniMax · ${account.name}` });
    await forceUsageRefreshAttempt();
    requestTraySync();
  } catch (err) {
    setMinimaxStatus("footer.minimaxAccountFailed", { err: String(err) });
  } finally {
    minimaxBusy = false;
  }
  return true;
}

async function renameMinimaxAccount(id: string, name: string): Promise<void> {
  const current = minimaxAccounts.find((a) => a.id === id);
  if (!current || minimaxBusy || name.trim() === current.name) {
    renderMinimaxAccounts();
    return;
  }
  minimaxBusy = true;
  try {
    const account = await invoke<MinimaxAccount>("minimax_account_rename", { id, name });
    retargetMinimaxRows(current.name, account.name);
    await loadMinimaxAccounts();
    await forceUsageRefreshAttempt();
    requestTraySync();
  } catch (err) {
    setMinimaxStatus("footer.minimaxAccountFailed", { err: String(err) });
    renderMinimaxAccounts();
  } finally {
    minimaxBusy = false;
  }
}

async function removeMinimaxAccount(id: string): Promise<void> {
  const account = minimaxAccounts.find((a) => a.id === id);
  if (!account || minimaxBusy) return;
  minimaxBusy = true;
  try {
    await invoke("minimax_account_remove", { id });
    retargetMinimaxRows(account.name, undefined);
    await loadMinimaxAccounts();
    setMinimaxStatus("footer.minimaxAccountRemoved", { name: `MiniMax · ${account.name}` });
    renderAll();
    populatePinnedOptions();
    await forceUsageRefreshAttempt();
    requestTraySync();
  } catch (err) {
    setMinimaxStatus("footer.minimaxAccountFailed", { err: String(err) });
  } finally {
    minimaxBusy = false;
  }
}

function initMinimaxAccounts(): void {
  const list = document.querySelector<HTMLElement>("#minimax-accounts");
  list?.addEventListener("click", (e) => {
    const id = (e.target as HTMLElement).closest<HTMLElement>("[data-minimax-remove]")?.dataset.minimaxRemove;
    if (id) void removeMinimaxAccount(id);
  });
  list?.addEventListener("change", (e) => {
    const input = (e.target as HTMLElement).closest<HTMLInputElement>("[data-minimax-rename]");
    if (input) void renameMinimaxAccount(input.dataset.minimaxRename!, input.value);
  });
  list?.addEventListener("keydown", (e) => {
    const input = (e.target as HTMLElement).closest<HTMLInputElement>("[data-minimax-rename]");
    if (input && e.key === "Enter") input.blur();
  });
  void loadMinimaxAccounts();
}

async function unparkRecentlyKeyed(): Promise<void> {
  if (!config.disabled.some((id) => recentlyKeyed.has(id))) return;
  await patchConfig({
    disabled: config.disabled.filter((id) => !recentlyKeyed.has(id)),
  }).catch(() => {});
}

async function saveApiKey(provider: string): Promise<void> {
  if (provider === "minimax" && (await saveMinimaxKey())) return;
  const input = document.querySelector<HTMLInputElement>(`#key-${provider}`)!;
  const status = document.querySelector("#status")!;
  let enableGeneration: number | undefined;
  try {
    const key = input.value;
    if (!key.trim()) {
      recentlyKeyed.delete(provider);
    } else {
      // Mark before any await so an in-flight first-run pass cannot park
      // this provider after our save returns.
      recentlyKeyed.set(provider, refreshGeneration);
      if (config.disabled.includes(provider)) {
        enableGeneration = markProviderEnablePending(provider);
      }
    }
    await invoke("set_api_key", { provider, key });
    input.value = "";
    // Pasting a key says "show me this provider" — pull it out of Disabled.
    // First-run auto-disable parks keyless providers there, and a key saved
    // against a still-disabled toggle would otherwise never produce a bar
    // no matter how often Refresh is clicked.
    if (key.trim() && config.disabled.includes(provider)) {
      await patchConfig({
        disabled: config.disabled.filter((id) => id !== provider),
      }).catch(() => {});
    }
    const name = providerDisplayName(provider);
    status.textContent = t("footer.keySaved", { name });
    await forceUsageRefreshAttempt();
    if (enableGeneration !== undefined) finishProviderEnable(provider, enableGeneration);
    else requestTraySync();
  } catch (err) {
    recentlyKeyed.delete(provider);
    if (enableGeneration !== undefined) finishProviderEnable(provider, enableGeneration);
    else requestTraySync();
    status.textContent = t("footer.keySaveFailed", { err: String(err) });
  }
}

function populatePinnedOptions(): void {
  const select = document.querySelector<HTMLSelectElement>("#pinned")!;
  const current = config.pinned ? `${config.pinned.provider}::${config.pinned.label}` : "";
  select.replaceChildren(new Option(t("settings.pinAuto"), ""));
  for (const s of lastSnapshots) {
    if (isCardDisabled(s.id) || s.status !== "ok") continue;
    if (providerFamily(s.id) === "sub2api") {
      const value = `${s.id}::Primary quota`;
      select.add(new Option(t("settings.pinOption", { name: s.name, label: t("metric.primaryQuota") }), value, false, value === current));
      continue;
    }
    for (const m of s.metrics) {
      if (m.kind !== "progress") continue;
      const value = `${s.id}::${m.label}`;
      select.add(
        new Option(
          t("settings.pinOption", { name: s.name, label: displayMetricLabel(m.label) }),
          value,
          false,
          value === current,
        ),
      );
    }
  }
}

function applyLocale(): void {
  config.locale = normalizeLocalePref(config.locale);
  setActiveLocale(resolveLocale(config.locale));
  applyStaticI18n();
  syncSeasonBtn();
  void applyWidgetState(); // its button hints are stateful, not data-i18n
  for (const manager of siteKeyManagers) manager.render();
  renderMinimaxAccounts();
  applyAppearance();
  const status = document.querySelector("#status");
  if (status) {
    if (lastSnapshots.length) {
      const time = new Date().toLocaleTimeString(localeTag(), {
        hour: "2-digit",
        minute: "2-digit",
      });
      status.textContent = t("footer.updated", { time });
    } else {
      status.textContent = t("footer.starting");
    }
  }
  if (lastSnapshots.length) renderIfVisible();
  populatePinnedOptions();
  renderCodexDirs(); // × buttons re-translate with the rest of the list
  renderBuildInfo();
}

function renderCodexDirs(): void {
  const host = document.querySelector("#codex-dirs");
  if (!host) return;
  host.innerHTML = (config.codexExtraDirs ?? [])
    .map(
      (dir) =>
        `<div class="codex-dir-row"><span class="path" title="${escapeHtml(dir)}">${escapeHtml(dir)}</span>` +
        `<button type="button" class="mini-btn danger" data-codex-dir-remove="${escapeHtml(dir)}" ` +
        `data-i18n-aria="settings.codexDirRemove" data-i18n-title="settings.codexDirRemove" ` +
        `aria-label="${escapeHtml(t("settings.codexDirRemove"))}" title="${escapeHtml(t("settings.codexDirRemove"))}">×</button></div>`,
    )
    .join("");
}

// Folder edits serialize through one chain so a rapid add+remove can't
// interleave awaits and drop each other's write; each op reads the list
// fresh from `config` when it actually runs.
let codexDirsQueue: Promise<void> = Promise.resolve();

function queueCodexDirsEdit(op: () => Promise<void>): void {
  codexDirsQueue = codexDirsQueue.then(op).catch(() => {});
}

function addCodexDir(rawPath: string): void {
  queueCodexDirsEdit(async () => {
    const status = document.querySelector("#status")!;
    // Trailing separators are spelling, not a different folder.
    let path = rawPath.trim().replace(/[\\/]+$/, "");
    if (/^[A-Za-z]:$/.test(path)) path += "\\"; // C: -> C:\
    if (!path) return;
    try {
      await invoke("check_dir", { path });
    } catch (err) {
      status.textContent = `${err}`;
      return;
    }
    const dirs = config.codexExtraDirs ?? [];
    if (
      dirs.some(
        (d) => d.trim().replace(/[\\/]+$/, "").toLowerCase() === path.toLowerCase(),
      )
    ) {
      status.textContent = t("settings.codexDirsDup");
      return;
    }
    if (dirs.length >= 10) {
      status.textContent = t("settings.codexDirsMax");
      return;
    }
    try {
      await patchConfig({ codexExtraDirs: [...dirs, path] });
    } catch {
      return;
    }
    const input = document.querySelector<HTMLInputElement>("#codex-dirs-input");
    if (input) input.value = "";
    renderCodexDirs();
    status.textContent = t("settings.codexDirsAdded");
    void forceUsageRefreshAttempt(false).then(requestTraySync);
  });
}

function removeCodexDir(dir: string): void {
  queueCodexDirsEdit(async () => {
    const dirs = (config.codexExtraDirs ?? []).filter((d) => d !== dir);
    try {
      await patchConfig({ codexExtraDirs: dirs });
    } catch {
      return;
    }
    renderCodexDirs();
    document.querySelector("#status")!.textContent = t("settings.codexDirsRemoved");
    void forceUsageRefreshAttempt(false).then(requestTraySync);
  });
}

async function initSettings(): Promise<void> {
  config = await invoke<Config>("get_config");
  // Config migration rev 1 = v0.5.0: Minimal-view users go back to the
  // normal view once. configRev stays set so later revs can append steps.
  const CONFIG_REV = 1;
  if ((config.configRev ?? 0) < CONFIG_REV) {
    // Minimal-view users go back to the normal view once, in the compact
    // layout; everyone else keeps their density.
    if (config.minimal === true) {
      config.minimal = false;
      config.density = "compact";
      void patchConfig({ minimal: false, density: "compact", configRev: CONFIG_REV }).catch(() => {});
    } else {
      void patchConfig({ configRev: CONFIG_REV }).catch(() => {});
    }
  }
  // First launch timestamp — backs the star prompt's "a few days old"
  // eligibility. Recorded once, on the first config load that finds it 0.
  if (!config.firstSeenMs) {
    void patchConfig({ firstSeenMs: Date.now() }).catch(() => {});
  }
  config.locale = normalizeLocalePref(config.locale);
  try {
    const sys = await invoke<string>("system_ui_locale");
    setSystemLocale(sys === "zh" || sys === "ru" ? sys : "en");
  } catch {
    // Dev / missing command — fall back to navigator.language.
  }
  applyLocale();
  if (["today", "yesterday", "last30"].includes(config.spendTab)) {
    spendTab = config.spendTab;
  }

  const interval = document.querySelector<HTMLInputElement>("#interval")!;
  interval.value = String(config.refreshMinutes);
  interval.addEventListener("change", () => {
    const minutes = Math.max(1, Math.min(120, Number(interval.value) || 5));
    interval.value = String(minutes);
    void patchConfig({ refreshMinutes: minutes }).then(scheduleAutoRefresh);
  });

  const autostart = document.querySelector<HTMLInputElement>("#autostart")!;
  autostart.checked = await invoke<boolean>("get_autostart");
  autostart.addEventListener("change", () => {
    void invoke("set_autostart", { enabled: autostart.checked }).catch((err) => {
      document.querySelector("#status")!.textContent = t("footer.autostartFailed", { err: String(err) });
      autostart.checked = !autostart.checked;
    });
  });

  const pacing = document.querySelector<HTMLInputElement>("#pacing")!;
  pacing.checked = config.pacingAlways;
  pacing.addEventListener("change", () => {
    void patchConfig({ pacingAlways: pacing.checked }).then(renderAll);
  });

  const timeFormat = document.querySelector<HTMLSelectElement>("#timeformat")!;
  timeFormat.value = config.timeFormat;
  timeFormat.addEventListener("change", () => {
    void patchConfig({ timeFormat: timeFormat.value as Config["timeFormat"] }).then(renderAll);
  });

  const localeSel = document.querySelector<HTMLSelectElement>("#locale")!;
  localeSel.value = config.locale;
  localeSel.addEventListener("change", () => {
    const next = normalizeLocalePref(localeSel.value);
    void patchConfig({ locale: next }).catch(() => {});
    applyLocale();
    requestTraySync();
  });

  const notifyToggles: [string, keyof Config][] = [
    ["#notify-reset", "notifyReset"],
    ["#notify-almost", "notifyAlmostOut"],
    ["#notify-close", "notifyCuttingClose"],
    ["#notify-runout", "notifyWillRunOut"],
  ];
  for (const [selector, key] of notifyToggles) {
    const box = document.querySelector<HTMLInputElement>(selector)!;
    box.checked = Boolean(config[key]);
    box.addEventListener("change", () => {
      void patchConfig({ [key]: box.checked } as Partial<Config>);
      // notifyReset also arms/clears the reset-moment refresh timer.
      if (key === "notifyReset") scheduleResetRefresh();
    });
  }

  const pinned = document.querySelector<HTMLSelectElement>("#pinned")!;
  pinned.addEventListener("change", () => {
    const [provider, label] = pinned.value.split("::");
    const value = provider && label ? { provider, label } : null;
    void patchConfig({ pinned: value }).catch(() => {});
    requestTraySync();
  });

  const showSpend = document.querySelector<HTMLInputElement>("#show-total-spend")!;
  showSpend.checked = config.showTotalSpend;
  showSpend.addEventListener("change", () => {
    void patchConfig({ showTotalSpend: showSpend.checked }).then(renderAll);
  });

  applyAppearance();
  const appearance = document.querySelector<HTMLSelectElement>("#appearance")!;
  appearance.value = config.appearance;
  appearance.addEventListener("change", () => {
    void patchConfig({ appearance: appearance.value as Config["appearance"] }).then(applyAppearance);
  });

  const density = document.querySelector<HTMLInputElement>("#density")!;
  density.checked = config.density === "compact";
  density.addEventListener("change", () => {
    void patchConfig({ density: density.checked ? "compact" : "regular" }).then(applyAppearance);
  });

  const minimal = document.querySelector<HTMLInputElement>("#minimal")!;
  minimal.checked = config.minimal === true;
  minimal.addEventListener("change", () => {
    void patchConfig({ minimal: minimal.checked }).then(() => {
      applyAppearance();
      renderAll();
    });
  });

  const glass = document.querySelector<HTMLInputElement>("#glass")!;
  glass.checked = config.glassEffects !== false;
  glass.addEventListener("change", () => {
    // Widget see-through is applied Rust-side, so the widget state must
    // be re-synced after the glass flag flips too.
    void patchConfig({ glassEffects: glass.checked }).then(applyGlass).then(applyWidgetState);
  });
  applyGlass();

  const reduceAnim = document.querySelector<HTMLInputElement>("#reduce-anim")!;
  reduceAnim.checked = config.reduceAnimations === true;
  reduceAnim.addEventListener("change", () => {
    void patchConfig({ reduceAnimations: reduceAnim.checked }).then(applyReduceMotion);
  });
  applyReduceMotion();

  const snowfall = document.querySelector<HTMLInputElement>("#snowfall")!;
  snowfall.checked = config.snowfall !== false;
  snowfall.addEventListener("change", () => {
    void patchConfig({ snowfall: snowfall.checked }).catch(() => {});
    syncSeasonalFx();
  });

  const seasonal = document.querySelector<HTMLInputElement>("#seasonal")!;
  seasonal.checked = config.seasonalThemes !== false;
  seasonal.addEventListener("change", () => {
    // The tray icon recolors Rust-side, so it must re-sync too.
    void patchConfig({ seasonalThemes: seasonal.checked }).then(() => {
      void applySeason({ animate: true, origin: seasonal });
      requestTraySync();
    });
  });
  void applySeason({ animate: false });

  const shortcut = document.querySelector<HTMLInputElement>("#shortcut")!;
  shortcut.value = config.shortcut;
  shortcut.addEventListener("change", async () => {
    const status = document.querySelector("#status")!;
    try {
      await invoke("set_shortcut", { shortcut: shortcut.value });
      await patchConfig({ shortcut: shortcut.value });
      status.textContent = shortcut.value.trim() ? t("footer.shortcutSaved") : t("footer.shortcutCleared");
    } catch (err) {
      status.textContent = `${err}`;
    }
  });

  const proxyEnabled = document.querySelector<HTMLInputElement>("#proxy-enabled")!;
  const proxyUrl = document.querySelector<HTMLInputElement>("#proxy-url")!;
  proxyEnabled.checked = config.proxy?.enabled ?? false;
  proxyUrl.value = config.proxy?.url ?? "";
  const saveProxy = () => {
    void patchConfig({ proxy: { enabled: proxyEnabled.checked, url: proxyUrl.value.trim() } }).then(
      () => {
        document.querySelector("#status")!.textContent = t("footer.proxySaved");
      },
    );
  };
  proxyEnabled.addEventListener("change", saveProxy);
  proxyUrl.addEventListener("change", saveProxy);

  const codexDirsForm = document.querySelector<HTMLFormElement>("#codex-dirs-add")!;
  codexDirsForm.addEventListener("submit", (e) => {
    e.preventDefault();
    const input = document.querySelector<HTMLInputElement>("#codex-dirs-input")!;
    void addCodexDir(input.value);
  });
  document.querySelector("#codex-dirs")!.addEventListener("click", (e) => {
    const btn = (e.target as HTMLElement).closest<HTMLElement>("[data-codex-dir-remove]");
    if (btn?.dataset.codexDirRemove) void removeCodexDir(btn.dataset.codexDirRemove);
  });
  renderCodexDirs();

  populatePinnedOptions();

  document.querySelector("#reset-all-settings")!.addEventListener("click", () => {
    void resetAllSettings();
  });

  for (const manager of siteKeyManagers) manager.init();
  initMinimaxAccounts();

  initWidget({ getConfig: () => config, patchConfig, brandColor: spendColor, syncSeasonalFx });
}

/// Restore every preference to the same defaults a fresh install gets.
/// API keys, lastSeenVersion, and welcomeDismissed stay (keys are not
/// "settings"; What's-new shouldn't pop again).
async function resetAllSettings(): Promise<void> {
  const ok = await appConfirm({
    title: t("settings.resetTitle"),
    message: t("settings.resetBody"),
    confirmLabel: t("settings.resetConfirm"),
    danger: true,
  });
  if (!ok) return;
  try {
    await invoke("set_autostart", { enabled: true });
  } catch {
    // Dev builds skip autostart; the preference is still saved below.
  }
  try {
    await invoke("set_shortcut", { shortcut: "" });
  } catch {
    // Invalid leftover shortcut shouldn't block the rest of the reset.
  }
  await patchConfig({
    refreshMinutes: 1,
    disabled: [],
    pinned: null,
    trayProviders: [],
    pacingAlways: true,
    notifyAlmostOut: true,
    notifyCuttingClose: true,
    notifyWillRunOut: true,
    notifyReset: true,
    spendTab: "today",
    spendMetric: "cost",
    showUsed: false,
    resetExact: false,
    timeFormat: "auto",
    layout: null,
    appearance: "dark",
    density: "compact",
    minimal: false,
    glassEffects: true,
    shortcut: "",
    proxy: { enabled: false, url: "" },
    showTotalSpend: true,
    reduceAnimations: false,
    seasonalThemes: true,
    snowfall: true,
    seasonShown: "",
    appearanceBeforeSeason: "",
    locale: "auto",
    widgetMode: false,
    widgetCollapsed: false,
    widgetLocked: false,
    codexExtraDirs: [],
  }).catch(() => {});
  spendTab = "today";
  applyLocale();
  syncSettingsControls();
  scheduleAutoRefresh();
  applyAppearance();
  applyGlass();
  applyReduceMotion();
  void applyWidgetState();
  document.body.classList.remove("settings-open");
  document.querySelector("#settings-btn")?.classList.remove("active");
  void forceUsageRefreshAttempt(false).then(requestTraySync);
}

function syncSettingsControls(): void {
  const setNum = (sel: string, v: string) => {
    const el = document.querySelector<HTMLInputElement>(sel);
    if (el) el.value = v;
  };
  const setCheck = (sel: string, v: boolean) => {
    const el = document.querySelector<HTMLInputElement>(sel);
    if (el) el.checked = v;
  };
  const setSelect = (sel: string, v: string) => {
    const el = document.querySelector<HTMLSelectElement>(sel);
    if (el) el.value = v;
  };
  setNum("#interval", String(config.refreshMinutes));
  setCheck("#pacing", config.pacingAlways);
  setSelect("#timeformat", config.timeFormat);
  setSelect("#locale", config.locale);
  setCheck("#notify-reset", config.notifyReset);
  setCheck("#notify-almost", config.notifyAlmostOut);
  setCheck("#notify-close", config.notifyCuttingClose);
  setCheck("#notify-runout", config.notifyWillRunOut);
  setCheck("#show-total-spend", config.showTotalSpend);
  setSelect("#appearance", config.appearance);
  setCheck("#density", config.density === "compact");
  setCheck("#minimal", config.minimal === true);
  setCheck("#glass", config.glassEffects !== false);
  setCheck("#reduce-anim", config.reduceAnimations === true);
  setCheck("#seasonal", config.seasonalThemes !== false);
  setCheck("#snowfall", config.snowfall !== false);
  setNum("#shortcut", config.shortcut);
  setCheck("#proxy-enabled", config.proxy?.enabled ?? false);
  setNum("#proxy-url", config.proxy?.url ?? "");
  const autostart = document.querySelector<HTMLInputElement>("#autostart");
  if (autostart) autostart.checked = true;
  renderCodexDirs();
  populatePinnedOptions();
  // Resetting toggles programmatically fires no change events — re-arm
  // (or clear) the reset-moment timer against the restored values.
  scheduleResetRefresh();
}

// ---------------------------------------------------------------------------
// Boot
// ---------------------------------------------------------------------------

window.addEventListener("DOMContentLoaded", () => {
  const onPopoverHidden = () => {
    popoverOpen = false;
    batsRoundDone = false;
    syncSeasonalFx();
  };
  window.addEventListener("blur", onPopoverHidden);
  void listen("popover-hidden", onPopoverHidden);
  document.addEventListener("visibilitychange", syncSeasonalFx);
  window.matchMedia("(prefers-reduced-motion: reduce)").addEventListener("change", syncSeasonalFx);
  const appLogo = document.querySelector<HTMLElement>("#app-logo")!;
  appLogo.innerHTML = `<img src="${paneLogo}" alt="Pane" />`;
  // Party mode, the easy way: triple-click the logo. (The Konami code
  // still works, for the culture.)
  let logoClicks = 0;
  let logoClickReset: number | undefined;
  appLogo.addEventListener("click", () => {
    logoClicks += 1;
    window.clearTimeout(logoClickReset);
    logoClickReset = window.setTimeout(() => (logoClicks = 0), 1200);
    if (logoClicks >= 3) {
      logoClicks = 0;
      toggleParty();
    }
  });
  document.querySelector("#theme-btn")!.addEventListener("click", toggleTheme);
  document.querySelector("#season-btn")!.addEventListener("click", toggleSeason);
  setupTrailFisheye();
  setupTooltips();
  // No lens init here: applyGlass() (via initSettings, after the saved
  // config arrives) owns it — a fixed timer raced the config load and
  // built the maps even for users who turned glass off.
  window.addEventListener("keydown", (e) => {
    konamiListen(e);
    if (e.ctrlKey && e.key.toLowerCase() === "z" && customizeOpen) {
      e.preventDefault();
      undoLayout();
    }
    // Esc backs out of Customize/Settings; on the dashboard it hides the
    // popover (Mac parity). IME candidate cancel must not close anything.
    if (e.key === "Escape" && !e.isComposing && e.keyCode !== 229) {
      if (customizeOpen || document.body.classList.contains("settings-open")) {
        setDrawer(false);
        setSettings(false);
      } else {
        void invoke("hide_popover");
      }
    }
    // Ctrl+R refreshes data — and must NOT reload the webview.
    if (e.ctrlKey && e.key.toLowerCase() === "r") {
      e.preventDefault();
      void refresh(true);
    }
  });
  void getVersion().then((v) => {
    appVersion = v;
    buildText = `v${v} · build ${__BUILD_STAMP__}`;
    renderBuildInfo();
    void checkForUpdate();
  });
  document.querySelector("#refresh")!.addEventListener("click", () => void refresh(true));

  const setSettings = (open: boolean) => {
    document.body.classList.toggle("settings-open", open);
    document.querySelector("#settings-btn")?.classList.toggle("active", open);
    if (open) for (const manager of siteKeyManagers) void manager.load();
    if (open) void loadMinimaxAccounts();
  };
  document.querySelector("#settings-btn")!.addEventListener("click", () => {
    setDrawer(false);
    setSettings(!document.body.classList.contains("settings-open"));
  });
  document.querySelector("#settings-close")!.addEventListener("click", () => setSettings(false));
  document.querySelector("#changelog-btn")!.addEventListener("click", () => {
    setSettings(false);
    showChangelogDialog(t("dialog.changelog"), parseChangelog());
  });
  document.querySelector("#site-links")!.addEventListener("click", (e) => {
    const link = (e.target as HTMLElement).closest<HTMLElement>("[data-link]");
    if (!link) return;
    void invoke("open_link", { url: link.dataset.link }).catch((err) => {
      document.querySelector("#status")!.textContent = t("footer.openLinkFailed", { err: String(err) });
    });
  });
  document.querySelectorAll<HTMLElement>(".acc-head").forEach((head) => {
    head.addEventListener("click", () => head.parentElement!.classList.toggle("open"));
  });
  document.querySelector("#customize-btn")!.addEventListener("click", () => {
    setSettings(false);
    setDrawer(!customizeOpen);
  });
  const drawerBody = document.querySelector<HTMLElement>("#drawer-body")!;
  drawerBody.addEventListener("click", (e) => {
    handleCustomizeClick(e.target as HTMLElement);
  });
  drawerBody.addEventListener("change", (e) => {
    handleCustomizeChange(e.target as HTMLInputElement);
  });
  setupCustomizeDnD(drawerBody);
  document.querySelectorAll<HTMLButtonElement>("[data-save]").forEach((btn) => {
    btn.addEventListener("click", () => void saveApiKey(btn.dataset.save!));
  });

  const providersEl = document.querySelector<HTMLElement>("#providers")!;
  // The donut center toggles what the card meters: dollars ⇄ raw tokens.
  // Left or right click both work; the choice persists.
  const toggleSpendMetric = (back = false) => {
    config.spendMetric = nextSpendMetric(back);
    void patchConfig({ spendMetric: config.spendMetric });
    renderAll();
  };
  providersEl.addEventListener("contextmenu", (e) => {
    if ((e.target as Element).closest?.(".donut-wrap")) {
      e.preventDefault();
      toggleSpendMetric(true); // right-click cycles backward
    }
  });

  // Donut hover: pointing at a segment or its legend row swells the arc
  // and dims the others, Mac-style. [data-pid] links the two.
  const setDonutHot = (id: string | null) => {
    document.querySelectorAll<HTMLElement>(".total-spend [data-pid]").forEach((el) => {
      el.classList.toggle("hot", id !== null && el.dataset.pid === id);
    });
  };
  providersEl.addEventListener("mouseover", (e) => {
    const t = (e.target as Element).closest?.<HTMLElement>(".total-spend [data-pid]");
    if (t) setDonutHot(t.dataset.pid ?? null);
  });
  providersEl.addEventListener("mouseout", (e) => {
    if ((e.target as Element).closest?.(".total-spend [data-pid]")) setDonutHot(null);
  });

  // In-popover reordering: drag a card by the grip in its header. The new
  // order saves to the same layout Customize edits, so both stay in sync.
  let dragCard: HTMLElement | null = null;
  let armedCard: HTMLElement | null = null;
  providersEl.addEventListener("mousedown", (e) => {
    const grip = (e.target as HTMLElement).closest(".drag-grip, .drag-handle");
    const card = grip?.closest<HTMLElement>("article[data-provider]");
    if (card) {
      card.draggable = true;
      armedCard = card;
    }
  });
  // A grip press that never turns into a drag would otherwise leave the
  // card grab-anywhere; disarm on release when no drag started.
  document.addEventListener("mouseup", () => {
    if (armedCard && !dragCard) armedCard.draggable = false;
    armedCard = null;
  });
  providersEl.addEventListener("dragstart", (e) => {
    dragCard = (e.target as HTMLElement).closest?.("article[data-provider]") ?? null;
    dragCard?.classList.add("dragging");
  });
  providersEl.addEventListener("dragover", (e) => {
    if (!dragCard) return;
    e.preventDefault();
    const over = (e.target as HTMLElement).closest?.<HTMLElement>("article[data-provider]");
    if (!over || over === dragCard) return;
    const r = over.getBoundingClientRect();
    const before = e.clientY < r.top + r.height / 2;
    over.parentElement!.insertBefore(dragCard, before ? over : over.nextElementSibling);
  });
  const endCardDrag = () => {
    if (!dragCard) return;
    dragCard.classList.remove("dragging");
    dragCard.draggable = false;
    dragCard = null;
    ensureLayout();
    const domIds = Array.from(
      providersEl.querySelectorAll<HTMLElement>("article[data-provider]")
    ).map((a) => a.dataset.provider!);
    const L = config.layout!;
    L.providerOrder = [...domIds, ...L.providerOrder.filter((id) => !domIds.includes(id))];
    void patchConfig({ layout: L });
    requestTraySync();
    updateTrailActive();
  };
  providersEl.addEventListener("drop", (e) => {
    e.preventDefault();
    endCardDrag();
  });
  providersEl.addEventListener("dragend", endCardDrag);

  // In-card row reordering: press a row and pull it 5 px vertically to
  // lift it. Pointer Events — not HTML5 drag — so the gesture never
  // collides with the card-grip drag above, and until the lift every
  // click/hover target inside the row keeps working normally.
  providersEl.addEventListener("pointerdown", (e) => {
    if (e.button !== 0 || config.minimal) return;
    const target = e.target as HTMLElement;
    if (
      target.closest(
        "button, a, input, select, textarea, .quick-links, .card-caret, .provider-head",
      )
    )
      return;
    const row = target.closest<HTMLElement>(".card-panel [data-row]");
    const card = row?.closest<HTMLElement>("article[data-provider]");
    if (!row || !card) return;
    if (rowDrag) finishRowDrag(rowDrag, false); // a press that never released
    rowDrag = {
      id: card.dataset.provider!,
      card,
      row,
      pointerId: e.pointerId,
      startY: e.clientY,
      offsetY: e.clientY - row.getBoundingClientRect().top,
      lifted: false,
      fromDemand: !!row.parentElement?.classList.contains("on-demand"),
      placeholder: null,
      originParent: null,
      originNext: null,
    };
  });
  document.addEventListener("pointermove", (e) => {
    const d = rowDrag;
    if (!d || e.pointerId !== d.pointerId) return;
    if (!d.lifted) {
      if (Math.abs(e.clientY - d.startY) < 5) return;
      liftRowDrag(d);
    }
    moveRowDrag(d, e.clientY);
    e.preventDefault();
  });
  document.addEventListener("pointerup", (e) => {
    const d = rowDrag;
    if (!d || e.pointerId !== d.pointerId) return;
    finishRowDrag(d, true);
  });
  document.addEventListener("pointercancel", (e) => {
    const d = rowDrag;
    if (!d || e.pointerId !== d.pointerId) return;
    finishRowDrag(d, false);
  });
  document.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || !rowDrag) return;
    const lifted = rowDrag.lifted;
    finishRowDrag(rowDrag, false);
    // Only a real drag swallows Esc — otherwise it still closes the
    // popover via the window-level Escape handler.
    if (lifted) e.stopPropagation();
  });

  providersEl.addEventListener("click", (e) => {
    const target = e.target as HTMLElement;

    const link = target.closest<HTMLElement>("[data-link]");
    if (link) {
      void invoke("open_link", { url: link.dataset.link }).catch((err) => {
        document.querySelector("#status")!.textContent = t("footer.openLinkFailed", { err: String(err) });
      });
      return;
    }
    const shareBtn = target.closest<HTMLElement>("[data-share]");
    if (shareBtn) {
      void shareCard(shareBtn.dataset.share!);
      return;
    }
    if (target.closest(".donut-wrap")) {
      toggleSpendMetric();
      return;
    }
    if (target.closest("[data-welcome-close]")) {
      config.welcomeDismissed = true;
      void patchConfig({ welcomeDismissed: true });
      renderAll();
      return;
    }
    if (target.closest("[data-welcome-customize]")) {
      config.welcomeDismissed = true;
      void patchConfig({ welcomeDismissed: true });
      renderAll();
      setDrawer(true);
      return;
    }
    const tab = target.closest("[data-tab]");
    if (tab) {
      switchSpendTab(tab.getAttribute("data-tab") as SpendTab);
      return;
    }
    const caret = target.closest<HTMLElement>("[data-caret]");
    if (caret) {
      const id = caret.dataset.caret!;
      const L = providerLayout(id);
      L.expanded = !L.expanded;
      saveLayout(false);
      animateExpandId = L.expanded ? id : null;
      renderAll();
      animateExpandId = null;
      return;
    }
    const flip = target.closest<HTMLElement>("[data-flip]");
    if (flip) {
      if (flip.dataset.flip === "usage") {
        config.showUsed = !config.showUsed;
        void patchConfig({ showUsed: config.showUsed });
      } else {
        config.resetExact = !config.resetExact;
        void patchConfig({ resetExact: config.resetExact });
      }
      renderAll();
    }
  });


  const tip = document.querySelector<HTMLElement>("#model-tip")!;
  providersEl.addEventListener("mouseover", (e) => {
    if (customizeOpen) return;
    const target = e.target as HTMLElement;
    const resets = target.closest<HTMLElement>("[data-resets]");
    if (resets) {
      resetsPopover.inlineEnter(resets);
      return;
    }
    const bar = target.closest<HTMLElement>("[data-trend]");
    if (bar) {
      showTrendTip(bar);
      return;
    }
    const cap = target.closest<HTMLElement>("[data-cap]");
    if (cap) {
      showCapacityTip(cap);
      return;
    }
    const row = target.closest<HTMLElement>("[data-spend]");
    if (row) showModelTip(row);
  });
  providersEl.addEventListener("mouseout", (e) => {
    const target = e.target as HTMLElement;
    const to = e.relatedTarget as HTMLElement | null;
    const resets = target.closest<HTMLElement>("[data-resets]");
    if (resets && (!to || !resets.contains(to))) resetsPopover.inlineLeave();
    const hovered = target.closest<HTMLElement>("[data-spend], [data-trend], [data-cap]");
    if (hovered && (!to || !hovered.contains(to))) tip.hidden = true;
  });
  // A tall breakdown can't take pointer events, so wheel over the spend
  // row scrolls the tip itself — otherwise the wheel would scroll the
  // provider list, whose scroll handler hides the tip.
  providersEl.addEventListener(
    "wheel",
    (e) => {
      if (tip.hidden) return;
      const row = (e.target as HTMLElement).closest<HTMLElement>("[data-spend]");
      if (!row || tip.scrollHeight <= tip.clientHeight) return;
      e.preventDefault();
      tip.scrollTop += e.deltaY * (e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? tip.clientHeight : 1);
    },
    { passive: false },
  );
  let scrollRaf = 0;
  providersEl.addEventListener("scroll", () => {
    tip.hidden = true;
    resetsPopover.onScroll();
    cancelAnimationFrame(scrollRaf);
    scrollRaf = requestAnimationFrame(updateTrailActive);
  });

  const rsPop = document.querySelector<HTMLElement>("#resets-pop")!;
  rsPop.addEventListener("mouseenter", () => resetsPopover.detailEnter());
  rsPop.addEventListener("mouseleave", () => resetsPopover.detailLeave());
  rsPop.addEventListener("mouseover", (e) => {
    const node = (e.target as HTMLElement).closest<HTMLElement>(".rs-node");
    resetsPopover.nodeHover(node?.dataset.rsCredit ?? null);
  });
  rsPop.addEventListener("mouseout", (e) => {
    const node = (e.target as HTMLElement).closest<HTMLElement>(".rs-node");
    const to = e.relatedTarget as HTMLElement | null;
    if (node && (!to || !node.contains(to))) resetsPopover.nodeHover(null);
  });
  rsPop.addEventListener("click", (e) => resetsPopover.click(e.target as HTMLElement));

  document.querySelector("#trail")!.addEventListener("click", (e) => {
    const tick = (e.target as HTMLElement).closest<HTMLElement>("[data-trail]");
    if (!tick) return;
    const card = trailCards()[Number(tick.dataset.trail)];
    card?.scrollIntoView({ behavior: reduceMotion() ? "auto" : "smooth", block: "start" });
  });

  // The 4-hourly background checker feeds the same footer button.
  void listen<string>("update-available", (e) => {
    clearUpdateCheckError();
    updateVersion = e.payload;
    renderBuildInfo();
  });

  // A pending star roll must not present into a hidden window.
  document.addEventListener("visibilitychange", () => {
    if (document.hidden && starPromptTimer !== undefined) {
      window.clearTimeout(starPromptTimer);
      starPromptTimer = undefined;
    }
  });

  void listen("popover-shown", () => {
    popoverOpen = true;
    syncSeasonalFx();
    void checkForUpdate(true);
    // popover-shown can fire a frame before paint; the wipe needs the old
    // frame on screen first.
    requestAnimationFrame(() => void applySeason({ animate: true }));
    // Always reopen on the main page, at the top — leftover Customize/
    // Settings panels, a stale confirm dialog, or a stale scroll position
    // from the previous visit feel like the app is stuck mid-page.
    setDrawer(false);
    setSettings(false);
    dismissConfirm?.();
    dismissWhatsNew?.();
    dismissStarPrompt?.();
    if (starPromptTimer !== undefined) {
      window.clearTimeout(starPromptTimer);
      starPromptTimer = undefined;
    }
    resetsPopover.dismiss();
    playPendingBursts();
    // A fresh update's notes present on the first open after launch.
    if (pendingWhatsNew) {
      showChangelogDialog(t("dialog.whatsNew", { version: appVersion }), pendingWhatsNew);
      pendingWhatsNew = null;
    }
    // The star prompt only rolls when nothing else is presenting and the
    // welcome card is gone.
    if (
      config.welcomeDismissed &&
      !pendingWhatsNew &&
      !dismissWhatsNew &&
      !dismissConfirm
    ) {
      maybeShowStarPrompt();
    }
    // Replay any renders skipped while hidden, before the reveal plays.
    if (pendingRender) {
      pendingRender = false;
      renderAll();
      populatePinnedOptions();
    }
    providersEl.scrollTop = 0;
    updateTrailActive();
    if (lastSnapshots.length && !customizeOpen) playReveal();
    requestTraySync();
    void refresh();
  });
  void initSettings().then(() => {
    scheduleAutoRefresh();
    void paintCachedSnapshots();
    void refresh(true);
    // Queued, not shown: the window is usually still hidden in the tray at
    // startup — the first popover-shown presents it. Runs after the config
    // load so lastSeenVersion is the real stored value, not the default.
    void getVersion().then((v) => {
      pendingWhatsNew = computeWhatsNew(v);
    });
  });

  // Countdown texts ("Resets in 3h 41m") tick every 30 s — but only for
  // eyes that can see them; hidden ticks fold into the deferred render.
  setInterval(() => {
    if (lastSnapshots.length && !customizeOpen) renderIfVisible();
  }, 30_000);
});
