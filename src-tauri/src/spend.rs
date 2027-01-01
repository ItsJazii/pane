//! Local spend computation — the "Total Spend" dashboard, per-provider
//! Today / Yesterday / Last 30 Days rows, per-model breakdowns, and the
//! 30-day Usage Trend series. Mirrors the macOS app: costs are derived
//! from the session logs each CLI already writes on this machine, so
//! nothing is sent anywhere.
//!
//! Large logs are handled with a per-file cache keyed by (mtime, size):
//! only files that changed since the last refresh are re-parsed.

use chrono::{DateTime, Datelike, Local, Utc};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use crate::pricing;
use crate::providers;

pub const TREND_DAYS: usize = 30;

/// Month-to-date USD of rows on an identified Step Plan route (provider
/// `stepfun-step-plan` / `stepfun-ai-step-plan` on a pi/Step Code or
/// OpenCode ledger row) from the last completed scan. `None` until the
/// first scan finishes so the card can tell "not computed yet" from a
/// genuinely quiet month. Deliberately narrower than the StepFun card's
/// own `month_cost`: Step Code is the StepFun host app, so its card
/// counts every route it drove, while the estimate only trusts rows
/// whose logged provider names the plan route — `step`/`stepfun*`
/// (vendor and PAYG routes), inferred `step-*` model names and other
/// gateways are kept out rather than guessed.
static STEP_PLAN_MONTH: OnceLock<Mutex<Option<f64>>> = OnceLock::new();

/// Month-to-date USD the scan could attribute to Step Plan billing.
/// `None` before the first scan; `Some(usd)` after — an estimate for
/// the plan card's Credits row, never billed quota and never added to
/// the Total Spend donut.
pub fn step_plan_month_cost() -> Option<f64> {
    *STEP_PLAN_MONTH
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()?
}

#[derive(Serialize, Clone)]
pub struct ModelSpend {
    pub model: String,
    pub cost: f64,
    pub tokens: f64,
}

#[derive(Serialize, Clone, Default)]
pub struct Window {
    pub cost: f64,
    pub tokens: f64,
    pub models: Vec<ModelSpend>,
}

#[derive(Serialize, Clone)]
pub struct ProviderSpend {
    pub id: String,
    pub name: String,
    pub today: Window,
    pub yesterday: Window,
    pub last30: Window,
    /// Tokens per day, oldest first — trend[29] is today.
    pub trend: Vec<f64>,
    /// Events whose model no catalog prices. Their measured tokens still
    /// count in token totals/trend, but no dollars are guessed for them
    /// (a deliberate softening of the Mac's exclude-everything semantics:
    /// tokens are facts, only prices are unknown), so dollar figures
    /// under-report and the ⚠ says so.
    pub unpriced: u64,
    pub unpriced_models: Vec<String>,
    /// USD this source logged since the 1st of the current local calendar
    /// month — the app's own spend regardless of which vendor billed it.
    /// StepFun's Step Plan Credits estimate reads the narrower
    /// `step_plan_month_cost` instead: the card's month total includes
    /// Step Code traffic billed by other providers.
    pub month_cost: f64,
    /// True when part of these dollars comes from an aggregated export
    /// (the Grok Build desktop usage CSV) rather than per-request logs —
    /// the card marks the figures as estimates.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub estimated: bool,
    /// Per-model (cost, tokens) of today / yesterday / last 30 days
    /// BEFORE small models are grouped into "Other" — kept so two sources
    /// can be merged by model name and grouped once (merge_provider_spend).
    /// Never serialized.
    #[serde(skip)]
    raw_models: [HashMap<String, (f64, f64)>; 3],
}

impl ProviderSpend {
    fn has_data(&self) -> bool {
        self.last30.cost > 0.004 || self.last30.tokens > 0.0 || self.unpriced > 0
    }
}

/// Fold `other` into `into` — one card fed by two sources (the Grok card:
/// CLI session logs plus the Grok Build desktop usage export). Windows,
/// trend, month total and unpriced counts add up. Model rows merge from
/// each source's UNGROUPED per-model totals and are grouped into "Other"
/// once, on the combined window — merging the already-grouped lists would
/// lose a model one source had folded into its own "Other".
pub fn merge_provider_spend(into: &mut ProviderSpend, other: ProviderSpend) {
    let ProviderSpend { today, yesterday, last30, trend, unpriced, unpriced_models, month_cost, estimated, raw_models, .. } = other;
    for ((window, add), (raw, add_raw)) in [&mut into.today, &mut into.yesterday, &mut into.last30]
        .into_iter()
        .zip([today, yesterday, last30])
        .zip(into.raw_models.iter_mut().zip(raw_models))
    {
        window.cost += add.cost;
        window.tokens += add.tokens;
        for (model, (cost, tokens)) in add_raw {
            let e = raw.entry(model).or_insert((0.0, 0.0));
            e.0 += cost;
            e.1 += tokens;
        }
        window.models = finalize_models(raw.clone(), window.cost);
    }
    for (day, tokens) in into.trend.iter_mut().zip(trend) {
        *day += tokens;
    }
    into.unpriced += unpriced;
    for model in unpriced_models {
        if !into.unpriced_models.contains(&model) {
            into.unpriced_models.push(model);
        }
    }
    into.unpriced_models.sort();
    into.unpriced_models.truncate(5);
    into.month_cost += month_cost;
    into.estimated |= estimated;
}

pub fn provider_spend_has_data(sp: &ProviderSpend) -> bool {
    sp.has_data()
}

/// (local calendar day, model) → (cost, tokens). Day = days since CE.
type DayMap = HashMap<(i32, String), (f64, f64)>;

/// Longest model string admitted as a days/unpriced key. Same bound as
/// catalog canonicals (MAX_PROBE_KEY), which every real model fits;
/// longer names fold into OVERFLOW_MODEL_KEY.
const MAX_MODEL_KEY: usize = MAX_PROBE_KEY;

/// Distinct model keys one file may admit before extras fold into
/// OVERFLOW_MODEL_KEY. Real session logs name a handful of models — the
/// cap stops a hostile log from inflating the maps (and spend_cache.json).
const MAX_MODELS_PER_FILE: usize = 4096;

/// Fixed bucket for model names refused by the two caps above. Spend and
/// token totals stay exact — only the per-model attribution merges.
const OVERFLOW_MODEL_KEY: &str = "[over-limit model name]";

/// Everything one file contributes: priced per-day totals plus the tally of
/// unpriced (excluded) events per model name. Cached as a unit so exclusion
/// counts survive the per-file cache.
#[derive(Default, Clone)]
struct FileData {
    days: DayMap,
    /// (UTC hour index, bounded model key) → (cost, tokens) for events in
    /// the last HOURS_WINDOW days. The model half of the key is what lets
    /// take_tagged move Pi's hourly rows to their card together with the
    /// day rows, and lets build_spend keep foreign models out of the
    /// quota-capacity estimate (capacity_model). Consumers
    /// (window_totals) collapse the model dimension back out.
    hours: HashMap<(i64, String), (f64, f64)>,
    unpriced: HashMap<String, u64>,
    /// Distinct model keys admitted by `model_key` during this file's
    /// parse — the state behind MAX_MODELS_PER_FILE. Consulted only while
    /// parsing; split helpers don't keep it in step.
    models: HashSet<String>,
}

/// Hourly buckets exist to price an arbitrary weekly-quota window: nine
/// days covers a 7-day window plus boundary slack, nothing older is asked
/// for, and persisting any more would just grow spend_cache.json.
/// Shared with capacity.rs — a cycle is only reconstructible from the
/// buckets while its start hour is still inside this retention window.
pub const HOURS_WINDOW_MS: i64 = 9 * 86_400_000;
const HOURS_WINDOW_SECS: i64 = HOURS_WINDOW_MS / 1_000;

/// Distinct (hour, model) keys one file may admit before extras fold into
/// OVERFLOW_MODEL_KEY — the hours analogue of MAX_MODELS_PER_FILE, so a
/// hostile log can't inflate the map (or spend_cache.json) without bound.
const MAX_HOURS_PER_FILE: usize = 8192;

impl FileData {
    /// Bounded key for a log-supplied model string: within both caps the
    /// name passes through, otherwise OVERFLOW_MODEL_KEY. Model strings
    /// come straight from the logs, so without this a hostile line could
    /// key these maps (and spend_cache.json) with unbounded names.
    fn model_key(&mut self, model: &str) -> String {
        if model.len() <= MAX_MODEL_KEY
            && (self.models.contains(model) || self.models.len() < MAX_MODELS_PER_FILE)
        {
            self.models.insert(model.to_string());
            return model.to_string();
        }
        overflow_key(model)
    }
}

/// The overflow bucket keeps Pi's routing prefix: take_tagged can only
/// claim keys that still start with `{tag}\u{1}`, so folding a tagged
/// name into the bare overflow key would strand that usage between cards.
/// The tag set is fixed (PI_TAGS — see pi_line), so this adds at most
/// one bounded key per tag.
fn overflow_key(model: &str) -> String {
    for tag in PI_TAGS {
        let prefix = format!("{tag}{PI_SEP}");
        if model.starts_with(&prefix) {
            return format!("{prefix}{OVERFLOW_MODEL_KEY}");
        }
    }
    OVERFLOW_MODEL_KEY.to_string()
}

struct FileEntry {
    mtime: SystemTime,
    /// Length observed alongside `mtime`, including any unread suffix.
    size: u64,
    /// End of the validated prefix; only equal to size after a full scan.
    offset: u64,
    /// Pricing-catalog generation the file was priced under. A catalog
    /// refresh bumps the generation; the entry is then kept only if its
    /// recorded price probes still replay identically (see `PriceProbe`).
    gen: u64,
    probes: Vec<PriceProbe>,
    data: FileData,
    /// First / last bytes of the cached prefix — a larger rewrite that
    /// is not an append fails this check and full-parses. Empty means
    /// an older cache entry; those still tail so a busy machine does
    /// not regress. The tail alone is often a stable JSON suffix.
    prefix_head: Vec<u8>,
    prefix_tail: Vec<u8>,
    grok: Option<GrokFileState>,
    /// Compact Codex totals/model/gate. Same idea — no 200 MB re-read.
    codex: Option<CodexFileState>,
    /// Claude `{mid}:{rid}` / sidechain checkpoints. A replay older
    /// than the 1 MB warmup still dedups.
    claude: Option<ClaudeFileState>,
    /// Pi message-id checkpoint. Same replay problem as Claude.
    pi_seen: HashSet<String>,
}

impl FileEntry {
    fn complete_for(&self, meta: &fs::Metadata) -> bool {
        self.offset == self.size && self.size == meta.len() && meta.modified().ok() == Some(self.mtime)
    }

    /// A sync can replace the entire file without changing the bytes at
    /// the ends of the parsed region. Only trust an unchanged partial file
    /// or a real increase over its original length, never just the offset.
    fn can_resume(&self, meta: &fs::Metadata) -> bool {
        let len = meta.len();
        self.offset <= self.size
            && self.offset < len
            && (len > self.size || (len == self.size && meta.modified().ok() == Some(self.mtime)))
    }
}

/// One pricing question a file's parse asked, together with the answer it
/// got. Replaying the questions under a newer catalog proves whether the
/// file's cached dollars are still exact — if every probe answers the same,
/// re-parsing the file would reproduce the same numbers, so the cached
/// summary stays valid without re-reading a byte. This is what keeps the
/// daily catalog refresh from discarding the whole cache and re-reading
/// hundreds of MB of session logs whose prices didn't actually change.
/// Unique pricing questions stored per file. A log that named thousands
/// of distinct models must not grow the persist file without bound —
/// overflowing this cap forces a re-parse on the next catalog change.
const MAX_PROBES_PER_FILE: usize = 64;
/// Same bound as catalog canonicals. A log with a huge model string must
/// not inflate spend_cache.json; overflow forces a re-parse instead.
const MAX_PROBE_KEY: usize = 128;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
enum PriceProbe {
    /// `pricing::lookup(key)` returned `price`.
    Lookup { key: String, price: Option<pricing::Price> },
    /// `pricing::fast_multiplier(key)` returned `mult`.
    FastMult { key: String, mult: f64 },
    /// `pricing::dated_feed_fingerprint(key)` returned `fingerprint` —
    /// dated feed cards apply after lookup, so lookup probes alone
    /// can't see a `dated_pricing` edit.
    Dated { key: String, fingerprint: String },
    /// The file asked more unique questions than `MAX_PROBES_PER_FILE`,
    /// or a model string longer than `MAX_PROBE_KEY`. A truncated list
    /// cannot vouch for prices we didn't record.
    Overflow,
}

impl PriceProbe {
    fn still_valid(&self) -> bool {
        match self {
            PriceProbe::Lookup { key, price } => pricing::lookup(key) == *price,
            PriceProbe::FastMult { key, mult } => pricing::fast_multiplier(key) == *mult,
            PriceProbe::Dated { key, fingerprint } => {
                pricing::dated_feed_fingerprint(key) == *fingerprint
            }
            PriceProbe::Overflow => false,
        }
    }
}

/// Whether a cached file's dollars are still exact under the live catalog.
/// An empty probe list means the parse never asked the catalog (carried
/// costUSD) — keep it only if it actually produced events. Empty probes
/// plus empty data is the failed-open artifact, which must not survive
/// a catalog refresh or it hides that session forever.
fn probes_still_vouch(probes: &[PriceProbe], data: &FileData) -> bool {
    if probes.is_empty() {
        return !data.days.is_empty() || !data.unpriced.is_empty();
    }
    probes.iter().all(PriceProbe::still_valid)
}

thread_local! {
    /// Probe recorder, active only while `file_days` runs a parse. Parsers
    /// route pricing calls through `probe_lookup`/`probe_fast_multiplier`
    /// so each file's entry remembers exactly which prices it depended on.
    static PROBES: std::cell::RefCell<Option<Vec<PriceProbe>>> =
        const { std::cell::RefCell::new(None) };
}

fn record_probe(probe: PriceProbe) {
    PROBES.with(|p| {
        if let Some(list) = p.borrow_mut().as_mut() {
            if list.iter().any(|q| matches!(q, PriceProbe::Overflow) || q == &probe) {
                return;
            }
            if list.len() >= MAX_PROBES_PER_FILE {
                list.push(PriceProbe::Overflow);
                return;
            }
            list.push(probe);
        }
    });
}

/// `pricing::lookup` with the question/answer recorded for cache
/// revalidation. Every parser that runs under `file_days` must use this
/// (and `probe_fast_multiplier`) instead of calling pricing directly —
/// an unrecorded call would make the cached entry look valid after that
/// price changed.
fn probe_lookup(model: &str) -> Option<pricing::Price> {
    let price = pricing::lookup(model);
    record_model_probe(model, |key| PriceProbe::Lookup { key, price });
    price
}

/// Last resort for a row AIHubMix billed: the gateway's own published
/// card for the model, when nothing else can price it. Returns the
/// `aihubmix/<id>` slug it priced under. Recorded like any lookup, so the
/// row re-prices once the catalog arrives or another source learns it.
fn probe_aihubmix_catalog(model: &str) -> Option<(String, pricing::Price)> {
    let slug = pricing::aihubmix_catalog_slug(model);
    probe_lookup(&slug).map(|p| (slug, p))
}

/// `pricing::fast_multiplier`, recorded — see `probe_lookup`.
fn probe_fast_multiplier(model: &str) -> f64 {
    let mult = pricing::fast_multiplier(model);
    record_model_probe(model, |key| PriceProbe::FastMult { key, mult });
    mult
}

/// `pricing::dated_card`, recorded — see `probe_lookup`. The probe holds
/// the feed's dated fingerprint for the model, so editing a
/// `dated_pricing` window re-prices the files it touched.
fn probe_dated_card(model: &str, ts_ms: i64) -> Option<pricing::Price> {
    let card = pricing::dated_card(model, ts_ms);
    record_model_probe(model, |key| PriceProbe::Dated {
        fingerprint: pricing::dated_feed_fingerprint(&key),
        key,
    });
    card
}

fn record_model_probe(model: &str, make: impl FnOnce(String) -> PriceProbe) {
    if model.len() > MAX_PROBE_KEY {
        record_probe(PriceProbe::Overflow);
    } else {
        record_probe(make(model.to_string()));
    }
}

fn cache() -> &'static Mutex<HashMap<PathBuf, FileEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, FileEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

// ---------------------------------------------------------------------------
// Persistent parse cache. The per-file summaries above are tiny (a few
// day/model totals per file) but rebuilding them means re-reading every
// session log ever written — thousands of files, growing forever. Saving
// the summaries to disk makes a fresh launch re-parse only files that
// changed since the last run.
//
// Trust rules: a PERSIST_VERSION mismatch (cache format *or* a parser
// change — `claude_line` / `codex_line` / `pi_line` / …) or a
// corrections-revision mismatch (the pricing *code* changed) discards
// the cache wholesale. A catalog *file* change (pricing::catalog_stamp
// moved — this happens on every daily/hourly refresh) instead replays
// each entry's recorded price probes: entries whose prices still answer
// the same stay, only files whose prices actually moved re-parse. A
// stale-price cache is worse than a slow first scan — but re-reading
// gigabytes because a catalog mtime ticked is what froze the app on
// "Scanning session logs…" every day.
// ---------------------------------------------------------------------------

const PERSIST_VERSION: u32 = 13; // Grok checkpoints use a compact PID-to-model index.

/// Set when any file was (re)parsed this run — nothing changed, nothing saved.
static CACHE_DIRTY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Paths seen by file_days() this collect() run. Entries for paths nobody
/// scanned anymore (deleted logs, disabled providers) are dropped on save,
/// so the cache can't grow without bound.
fn touched() -> &'static Mutex<HashSet<PathBuf>> {
    static TOUCHED: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    TOUCHED.get_or_init(|| Mutex::new(HashSet::new()))
}

#[derive(serde::Serialize, serde::Deserialize)]
struct PersistEntry {
    path: PathBuf,
    /// mtime at full filesystem precision (NTFS is 100ns) — millisecond
    /// rounding would break the equality check and re-parse everything.
    mtime_secs: u64,
    mtime_nanos: u32,
    size: u64,
    offset: u64,
    days: Vec<(i32, String, f64, f64)>,
    /// Hourly buckets — (hour index, model key, cost, tokens).
    #[serde(default)]
    hours: Vec<(i64, String, f64, f64)>,
    unpriced: Vec<(String, u64)>,
    /// Pricing questions this file's parse asked (see `PriceProbe`).
    /// Older caches without the field deserialize as empty — safe, because
    /// they can only load through the exact-stamp fast path.
    #[serde(default)]
    probes: Vec<PriceProbe>,
    #[serde(default)]
    prefix_head: Vec<u8>,
    #[serde(default)]
    prefix_tail: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grok: Option<GrokFileState>,
    #[serde(default)]
    codex: Option<CodexFileState>,
    #[serde(default)]
    claude: Option<ClaudeFileState>,
    #[serde(default)]
    pi_seen: Vec<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct PersistFile {
    version: u32,
    pricing_stamp: String,
    /// Baked-pricing revision the entries were priced under. Probes only
    /// witness catalog lookups — a changed corrections revision means the
    /// pricing *code* changed, which probes can't vouch for.
    #[serde(default)]
    corrections: u32,
    entries: Vec<PersistEntry>,
}

fn persist_path() -> PathBuf {
    providers::config_dir().join("spend_cache.json")
}

/// Loads the persisted cache into the in-memory map, once per app run.
/// Runs after pricing::ensure_fresh() so the stamp reflects any catalog
/// download that just happened. An exact stamp match loads everything; a
/// stamp mismatch (a catalog file changed) replays each entry's price
/// probes and keeps the entries whose prices didn't move — only a version
/// or corrections-revision change discards the cache wholesale.
fn load_persisted_cache() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let Ok(raw) = fs::read_to_string(persist_path()) else { return };
        let Ok(doc) = serde_json::from_str::<PersistFile>(&raw) else { return };
        if doc.version != PERSIST_VERSION || doc.corrections != pricing::corrections_rev() {
            return;
        }
        let stamp_matches = doc.pricing_stamp == pricing::catalog_stamp();
        if !stamp_matches {
            // Kept entries get re-persisted under the fresh stamp even if
            // no file re-parses this run.
            CACHE_DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let gen = pricing::generation();
        let Ok(mut map) = cache().lock() else { return };
        for e in doc.entries {
            let mtime = SystemTime::UNIX_EPOCH
                + std::time::Duration::new(e.mtime_secs, e.mtime_nanos);
            let mut data = FileData::default();
            for (day, model, cost, tokens) in e.days {
                data.days.insert((day, model), (cost, tokens));
            }
            for (hour, model, cost, tokens) in e.hours {
                data.hours.insert((hour, model), (cost, tokens));
            }
            data.unpriced = e.unpriced.into_iter().collect();
            if !stamp_matches && !probes_still_vouch(&e.probes, &data) {
                continue; // a price this file used changed — re-parse it
            }
            map.insert(
                e.path,
                FileEntry {
                    mtime,
                    size: e.size,
                    offset: e.offset,
                    gen,
                    probes: e.probes,
                    data,
                    prefix_head: clip_fingerprint(e.prefix_head, PREFIX_HEAD),
                    prefix_tail: clip_fingerprint(e.prefix_tail, PREFIX_TAIL),
                    grok: e.grok,
                    codex: e.codex,
                    claude: clip_claude_ckpt(e.claude),
                    pi_seen: clip_pi_seen(e.pi_seen.into_iter().collect()),
                },
            );
        }
    });
}

/// Writes the cache back to disk (atomically, via temp + rename) when this
/// run parsed anything new. Only entries that are current — touched this
/// run and priced under the live catalog generation — are persisted.
fn save_persisted_cache() {
    let dirty = CACHE_DIRTY.swap(false, std::sync::atomic::Ordering::Relaxed);
    let path = persist_path();
    if !dirty && path.exists() {
        return;
    }
    let gen = pricing::generation();
    let cutoff_hour = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64 - HOURS_WINDOW_SECS)
        .unwrap_or(0)
        .div_euclid(3600);
    let Ok(touched_set) = touched().lock() else { return };
    let Ok(map) = cache().lock() else { return };
    let entries: Vec<PersistEntry> = map
        .iter()
        .filter(|(p, e)| e.gen == gen && touched_set.contains(*p))
        .map(|(p, e)| {
            let d = e
                .mtime
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default();
            PersistEntry {
                path: p.clone(),
                mtime_secs: d.as_secs(),
                mtime_nanos: d.subsec_nanos(),
                size: e.size,
                offset: e.offset,
                days: e
                    .data
                    .days
                    .iter()
                    .map(|((day, model), (cost, tokens))| (*day, model.clone(), *cost, *tokens))
                    .collect(),
                // Drop buckets the window has already rolled past.
                hours: e.data
                    .hours
                    .iter()
                    .filter(|((hour, _), _)| *hour >= cutoff_hour)
                    .map(|((hour, model), (cost, tokens))| {
                        (*hour, model.clone(), *cost, *tokens)
                    })
                    .collect(),
                unpriced: e.data.unpriced.iter().map(|(m, c)| (m.clone(), *c)).collect(),
                probes: e.probes.clone(),
                prefix_head: e.prefix_head.clone(),
                prefix_tail: e.prefix_tail.clone(),
                grok: e.grok.clone(),
                codex: e.codex.clone(),
                claude: e.claude.clone(),
                pi_seen: e.pi_seen.iter().cloned().collect(),
            }
        })
        .collect();
    let doc = PersistFile {
        version: PERSIST_VERSION,
        pricing_stamp: pricing::catalog_stamp(),
        corrections: pricing::corrections_rev(),
        entries,
    };
    let Ok(json) = serde_json::to_string(&doc) else { return };
    let tmp = path.with_extension("json.tmp");
    if fs::write(&tmp, json).is_ok() {
        let _ = fs::rename(&tmp, &path);
    }
}

fn day_of_utc(ts: DateTime<Utc>) -> i32 {
    ts.with_timezone(&Local).date_naive().num_days_from_ce()
}

fn add_event(data: &mut FileData, ts: DateTime<Utc>, model: &str, cost: f64, tokens: f64) {
    let key = data.model_key(model);
    let entry = data
        .days
        .entry((day_of_utc(ts), key.clone()))
        .or_insert((0.0, 0.0));
    entry.0 += cost;
    entry.1 += tokens;
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    if ts.timestamp() >= now - HOURS_WINDOW_SECS {
        let hour = ts.timestamp().div_euclid(3600);
        // Over the cap, collapse this hour into the overflow bucket — the
        // totals stay exact, only the per-model attribution merges.
        let hkey = if data.hours.len() < MAX_HOURS_PER_FILE
            || data.hours.contains_key(&(hour, key.clone()))
        {
            (hour, key)
        } else {
            (hour, overflow_key(model))
        };
        let hentry = data.hours.entry(hkey).or_insert((0.0, 0.0));
        hentry.0 += cost;
        hentry.1 += tokens;
    }
}

/// Tally an event no catalog can price: its tokens still count (they're
/// measured, not guessed) at zero cost, so only the dollars under-report.
fn note_unpriced(data: &mut FileData, ts: DateTime<Utc>, model: &str, tokens: f64) {
    let key = data.model_key(model);
    *data.unpriced.entry(key).or_insert(0) += 1;
    if tokens > 0.0 {
        // add_event re-derives the same bounded key.
        add_event(data, ts, model, 0.0, tokens);
    }
}

/// MiniMax's own API spells its models `MiniMax-…` (capital M's).
/// Gateways that resell them use their own lowercase slugs
/// (`minimax-m4` on AIHubMix, `minimax/minimax-m4` on OpenRouter), so
/// the vendor spelling is what marks a row as billed by MiniMax itself
/// when a log records no provider (Claude Code).
fn minimax_api_model(model: &str) -> bool {
    model.rsplit('/').next().unwrap_or(model).starts_with("MiniMax-")
}

/// A recorded provider that is MiniMax's own API (`minimax`,
/// `minimax-cn`, `minimax-oauth`, …). Where a log names the provider, the
/// name decides — a `MiniMax-…` model on any other provider is that
/// gateway's billing, not MiniMax's.
fn minimax_provider(provider: &str) -> bool {
    provider.to_ascii_lowercase().starts_with("minimax")
}

/// Hermes records the base URL next to the provider. A row is MiniMax's
/// own API when the URL's host is MiniMax's, or — with no URL — when the
/// provider is `minimax*`. A URL at any other host is that gateway's
/// billing whatever the provider or model is called (a pasted AihubMix
/// URL is labelled `custom`).
fn hermes_minimax_route(provider: &str, base_url: &str) -> bool {
    if providers::hermes::is_aihubmix_route(provider, base_url) {
        return false;
    }
    let base_url = base_url.trim();
    if base_url.is_empty() {
        return minimax_provider(provider);
    }
    reqwest::Url::parse(base_url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .is_some_and(|host| {
            ["minimax.io", "minimaxi.com"]
                .iter()
                .any(|d| host == *d || host.ends_with(&format!(".{d}")))
        })
}

/// Move every row whose model matches `pred` out of `data` — day rows,
/// hourly rows and unpriced counts together, so nothing is counted on
/// two cards.
fn split_models_by(data: &mut FileData, pred: impl Fn(&str) -> bool) -> FileData {
    let mut out = FileData::default();
    let day_keys: Vec<_> = data.days.keys().filter(|(_, m)| pred(m)).cloned().collect();
    for key in day_keys {
        if let Some(v) = data.days.remove(&key) {
            out.days.insert(key, v);
        }
    }
    let hour_keys: Vec<_> = data.hours.keys().filter(|(_, m)| pred(m)).cloned().collect();
    for key in hour_keys {
        if let Some(v) = data.hours.remove(&key) {
            out.hours.insert(key, v);
        }
    }
    let unpriced: Vec<String> = data.unpriced.keys().filter(|m| pred(m)).cloned().collect();
    for m in unpriced {
        if let Some(c) = data.unpriced.remove(&m) {
            out.unpriced.insert(m, c);
        }
    }
    out
}

fn merge_data(target: &mut FileData, source: FileData) {
    for (key, (cost, tokens)) in source.days {
        let entry = target.days.entry(key).or_insert((0.0, 0.0));
        entry.0 += cost;
        entry.1 += tokens;
    }
    for (key, (cost, tokens)) in source.hours {
        let entry = target.hours.entry(key).or_insert((0.0, 0.0));
        entry.0 += cost;
        entry.1 += tokens;
    }
    for (model, count) in source.unpriced {
        *target.unpriced.entry(model).or_insert(0) += count;
    }
    target.models.extend(source.models);
}

/// Models under this per-window cost fold into "Other" unless another rule
/// names them — big spenders are always listed by name.
const MODEL_NAME_MIN_USD: f64 = 100.0;

/// Ranked model list for one window: the top model is always named, and so
/// is every model at $100+ or a 5% cost share — a $0 model instead survives
/// on a 5% token share. Only the small tail folds into "Other".
fn finalize_models(raw: HashMap<String, (f64, f64)>, window_cost: f64) -> Vec<ModelSpend> {
    let window_tokens: f64 = raw.values().map(|(_, t)| *t).sum();
    let mut list: Vec<ModelSpend> = raw
        .into_iter()
        .map(|(model, (cost, tokens))| ModelSpend { model, cost, tokens })
        .collect();
    list.sort_by(|a, b| b.cost.partial_cmp(&a.cost).unwrap_or(std::cmp::Ordering::Equal));

    let mut named = Vec::new();
    let mut other = ModelSpend { model: "Other".into(), cost: 0.0, tokens: 0.0 };
    for (i, m) in list.into_iter().enumerate() {
        let share = if window_cost > 0.0 { m.cost / window_cost } else { 0.0 };
        let token_share = if window_tokens > 0.0 { m.tokens / window_tokens } else { 0.0 };
        if i == 0
            || m.cost >= MODEL_NAME_MIN_USD
            || share >= 0.05
            || (m.cost <= 0.0 && token_share >= 0.05)
        {
            named.push(m);
        } else {
            other.cost += m.cost;
            other.tokens += m.tokens;
        }
    }
    if other.cost > 0.001 || other.tokens > 0.0 {
        named.push(other);
    }
    named
}

/// Hourly (cost, tokens) staged per spend id by build_spend during a
/// collect(), swapped into RECENT_HOURS when the scan completes. Staging
/// keeps a crashed/aborted scan from publishing a half-built map.
fn staged_hours() -> &'static Mutex<HashMap<String, HashMap<i64, (f64, f64)>>> {
    static STAGED: OnceLock<Mutex<HashMap<String, HashMap<i64, (f64, f64)>>>> =
        OnceLock::new();
    STAGED.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Per-spend-id hourly totals from the last completed scan, plus when
/// that scan STARTED — a window that hit 100% may only be sealed by
/// totals every file of which was read after the hit, and scan-start is
/// the bound that proves it (capacity.rs compares the stamp). `None`
/// until collect() finishes once: callers asking earlier must see None,
/// not a partial map.
fn recent_hours() -> &'static Mutex<Option<(HashMap<String, HashMap<i64, (f64, f64)>>, i64, bool)>> {
    static RECENT: OnceLock<
        Mutex<Option<(HashMap<String, HashMap<i64, (f64, f64)>>, i64, bool)>>,
    > = OnceLock::new();
    RECENT.get_or_init(|| Mutex::new(None))
}

/// `id`'s totals inside a bounded window plus the scan they came from.
/// `complete` is false when the scan swallowed a transient read failure
/// — the numbers are fine for a live estimate but must not seal a
/// permanent sample. The flag is global per scan, deliberately
/// conservative: one unrelated provider's bad file delays sealing by a
/// refresh rather than freezing an under-count forever.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowTotals {
    pub cost: f64,
    pub tokens: f64,
    pub scan_started_ms: i64,
    pub complete: bool,
}

/// A read the scan expected to succeed failed transiently — the file
/// exists but its bytes didn't make it into this pass's totals.
fn note_scan_gap() {
    SCAN_INCOMPLETE.store(true, Ordering::Relaxed);
    #[cfg(test)]
    THREAD_SCAN_GAPS.with(|n| n.set(n.get() + 1));
}

#[cfg(test)]
thread_local! {
    // Other scanner tests may set the process-wide flag in parallel.
    static THREAD_SCAN_GAPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Set when any provider's file/dir was listed but couldn't be opened
/// or read mid-scan; reset at the start of every collect(). Published
/// as `WindowTotals.complete` so permanent samples (quota cycles) only
/// seal on scans that saw every file.
static SCAN_INCOMPLETE: AtomicBool = AtomicBool::new(false);

/// A listing/stat failure that isn't a file vanishing mid-scan (normal
/// rotation churn) means entries may be silently skipped this pass.
fn gap_unless_notfound(err: &std::io::Error) {
    if err.kind() != std::io::ErrorKind::NotFound {
        note_scan_gap();
    }
}

/// (cost, tokens, scan-started-ms, complete) `id` logged in hours whose
/// hour-start is at or after `since_ms` floored to the hour and before
/// `until_ms` ceiled to the hour — hourly bucketing can pull in up to
/// one hour of spend at EACH end of the window, which the
/// quota-capacity estimate tolerates. `None` before the first
/// completed scan; after that, an id nobody logged into sums to zero.
pub fn window_totals(id: &str, since_ms: i64, until_ms: i64) -> Option<WindowTotals> {
    let since_hour = since_ms.div_euclid(3_600_000);
    let until_hour =
        until_ms.div_euclid(3_600_000) + i64::from(until_ms.rem_euclid(3_600_000) != 0);
    let guard = recent_hours().lock().ok()?;
    let (map, started_ms, complete) = guard.as_ref()?;
    let mut out = (0.0, 0.0);
    if let Some(hours) = map.get(id) {
        for (hour, (cost, tokens)) in hours {
            if *hour >= since_hour && *hour < until_hour {
                out.0 += cost;
                out.1 += tokens;
            }
        }
    }
    Some(WindowTotals {
        cost: out.0,
        tokens: out.1,
        scan_started_ms: *started_ms,
        complete: *complete,
    })
}

#[cfg(test)]
fn reset_recent_hours() {
    if let Ok(mut g) = recent_hours().lock() {
        *g = None;
    }
}

#[cfg(test)]
fn publish_test_hours(map: HashMap<String, HashMap<i64, (f64, f64)>>, started_ms: i64, complete: bool) {
    if let Ok(mut g) = recent_hours().lock() {
        *g = Some((map, started_ms, complete));
    }
}

/// The local-calendar month build_spend's month_cost and the Step Plan
/// estimate both count: [first of this month, today] as day numbers since
/// CE. Day numbers are days since CE, so the first of the month is the
/// month-to-date floor.
fn current_month_days() -> (i32, i32) {
    let date = Local::now().date_naive();
    (
        date.with_day(1).unwrap().num_days_from_ce(),
        date.num_days_from_ce(),
    )
}

/// Month-bounded USD a FileData holds, on the same day bounds
/// build_spend uses for `month_cost`.
fn month_cost_of(data: &FileData) -> f64 {
    let (start, today) = current_month_days();
    data.days
        .iter()
        .filter(|((day, _), _)| *day >= start && *day <= today)
        .map(|(_, (cost, _))| *cost)
        .sum()
}

/// Whether this card's model belongs in the quota-capacity estimate that
/// window_totals feeds (capacity.rs — only Claude and Codex have such a
/// quota). For those two families a model has to look first-party —
/// clearly foreign models are excluded, though model names alone cannot
/// distinguish same-model BYOK, so this stays a conservative estimate
/// of the account's own traffic, never proof of billing. Days, the
/// persisted file caches and the trend keep every model; only these
/// staged hourly totals are filtered. Other card families have no
/// quota estimate and always pass.
fn capacity_model(id: &str, model: &str) -> bool {
    let m = model.to_ascii_lowercase();
    match id.split('@').next().unwrap_or(id) {
        // Anthropic's own API spellings only — Bedrock's
        // `anthropic.claude-*` names are a different vendor's account.
        "claude" => m.starts_with("claude-") || m.starts_with("anthropic/claude-"),
        "codex" => {
            let m = m.strip_prefix("openai/").unwrap_or(m.as_str());
            m.starts_with("gpt-")
                || m.starts_with("codex-")
                || m == "o1" || m == "o3" || m == "o4"
                || m.starts_with("o1-") || m.starts_with("o3-") || m.starts_with("o4-")
        }
        _ => true,
    }
}

fn build_spend(id: impl Into<String>, name: impl Into<String>, data: FileData) -> ProviderSpend {
    let id = id.into();
    let (month_start, today) = current_month_days();
    let mut unpriced_models: Vec<String> = data.unpriced.keys().cloned().collect();
    unpriced_models.sort();
    unpriced_models.truncate(5);
    // Hand this card's hourly buckets to the pending-scan map, collapsed
    // by hour. An all-empty FileData is the take_join/panic fallback —
    // skipping it keeps the real build's staging from being overwritten
    // by a fallback evaluated alongside it on the collect thread.
    if !data.days.is_empty() || !data.hours.is_empty() || !data.unpriced.is_empty() {
        let mut by_hour: HashMap<i64, (f64, f64)> = HashMap::new();
        for ((hour, model), (cost, tokens)) in &data.hours {
            if !capacity_model(&id, model) {
                continue;
            }
            let e = by_hour.entry(*hour).or_insert((0.0, 0.0));
            e.0 += cost;
            e.1 += tokens;
        }
        if let Ok(mut staged) = staged_hours().lock() {
            staged.insert(id.clone(), by_hour);
        }
    }
    let days = data.days;
    let mut sp = ProviderSpend {
        id,
        name: name.into(),
        today: Window::default(),
        yesterday: Window::default(),
        last30: Window::default(),
        trend: vec![0.0; TREND_DAYS],
        unpriced: data.unpriced.values().sum(),
        unpriced_models,
        month_cost: 0.0,
        estimated: false,
        raw_models: Default::default(),
    };
    let mut models: [HashMap<String, (f64, f64)>; 3] =
        [HashMap::new(), HashMap::new(), HashMap::new()];

    for ((day, model), (cost, tokens)) in days {
        let mut bump = |idx: usize, w: &mut Window| {
            w.cost += cost;
            w.tokens += tokens;
            let entry = models[idx].entry(model.clone()).or_insert((0.0, 0.0));
            entry.0 += cost;
            entry.1 += tokens;
        };
        if day == today {
            bump(0, &mut sp.today);
        }
        if day == today - 1 {
            bump(1, &mut sp.yesterday);
        }
        // Month-to-date means up to today — a clock-skewed or synthetic
        // row dated in the future must not inflate the month total.
        if day >= month_start && day <= today {
            sp.month_cost += cost;
        }
        if day > today - TREND_DAYS as i32 {
            bump(2, &mut sp.last30);
            let idx = (day - (today - TREND_DAYS as i32 + 1)) as usize;
            if idx < TREND_DAYS {
                sp.trend[idx] += tokens;
            }
        }
    }

    sp.raw_models = models.clone();
    let [m0, m1, m2] = models;
    sp.today.models = finalize_models(m0, sp.today.cost);
    sp.yesterday.models = finalize_models(m1, sp.yesterday.cost);
    sp.last30.models = finalize_models(m2, sp.last30.cost);
    sp
}

/// How deep below a scan root directories are visited. Session logs nest a
/// handful of levels at most; the cap keeps a pathological tree from turning
/// the walk into an unbounded crawl. Deterministic — the same files are
/// skipped on every scan, so it never flags SCAN_INCOMPLETE: a quota cycle
/// may seal on a bounded scan.
const MAX_SCAN_DEPTH: usize = 16;

/// Upper bound on directories inspected per scan root, so a link into a huge
/// tree (or `/`) can't stall the refresh thread. Deterministic like the
/// depth cap — not a transient gap, sealing is allowed.
const MAX_SCAN_DIRS: usize = 20_000;

/// Long-lived Codex rollouts and Grok unified logs use separate bounded
/// backfill budgets per refresh. Other providers skip larger logs.
const MAX_LOG_FILE_BYTES: u64 = 512 * 1024 * 1024;
const CODEX_BACKFILL_BYTES: u64 = 2 * MAX_LOG_FILE_BYTES;
const GROK_BACKFILL_BYTES: u64 = 128 * 1024 * 1024;

fn is_codex_rollout(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("rollout-") && n.ends_with(".jsonl"))
}

/// Stored bytes per JSONL line: a longer physical line is skipped and its
/// remainder read-and-discarded, never kept. Codex compactions can be
/// enormous, but the metering events are separate, small records.
const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
/// First / last bytes of a cached prefix — a larger rewrite that is
/// not an append fails this check. Empty (older cache) still tails.
/// The tail alone is often a stable JSON suffix (`"usageScope":…`);
/// 64 bytes at the start usually includes the timestamp.
const PREFIX_HEAD: usize = 64;
const PREFIX_TAIL: usize = 32;
/// Re-parse this much of the cached prefix into a discard `FileData`
/// so Codex/Claude/Grok/Pi closures keep their per-file state. 1 MB
/// is tiny next to a 200 MB session.
const TAIL_WARMUP: u64 = 1024 * 1024;

/// Report a log skipped for exceeding MAX_LOG_FILE_BYTES.
fn oversized_log(path: &Path, size: u64) {
    eprintln!(
        "[pane] spend: skipping {} — {} MiB exceeds the {} MiB log-file cap",
        path.display(),
        size / (1024 * 1024),
        MAX_LOG_FILE_BYTES / (1024 * 1024),
    );
}

/// All .jsonl files under `root` modified in the last 31 days.
/// Symlinks and junctions are followed throughout: directories are resolved
/// through links when recursing, and the recency check below reads the
/// *target* file's mtime — a link's own (usually ancient) timestamp must not
/// hide logs a user relocated to another drive.
///
/// Because links are followed, the walk is iterative and bounded: it stops at
/// `MAX_SCAN_DEPTH` levels, visits at most `MAX_SCAN_DIRS` directories, and
/// skips canonical paths already seen, so a link cycle can't spin forever.
/// The file-scan cutoff: `now − 31 days`, widened back to the start of
/// the current local month (minus a day of margin) when that reaches
/// further. A 31-day month containing a DST fall-back is 31d+1h long,
/// so late in such a month the rolling cutoff would drop files touched
/// in the month's first hour — which `month_cost` still needs. Never
/// narrows the window, only widens it by at most a day.
fn scan_cutoff(now: DateTime<Local>) -> SystemTime {
    let rolling = SystemTime::from(now) - Duration::from_secs(31 * 86_400);
    let month_floor = now
        .date_naive()
        .with_day(1)
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .and_then(|t| t.and_local_timezone(Local).single())
        .map(|ms| SystemTime::from(ms) - Duration::from_secs(86_400));
    match month_floor {
        Some(floor) => rolling.min(floor),
        None => rolling,
    }
}

/// `scan_cutoff` as epoch milliseconds — the one source of truth for
/// "how far back spend reads" for callers whose timestamps are ms/s
/// ints (OpenCode's SQLite `time_created`) instead of file mtimes.
pub(crate) fn spend_cutoff_ms(now: DateTime<Local>) -> i64 {
    scan_cutoff(now)
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn recent_jsonl_files(root: &Path, out: &mut Vec<PathBuf>) {
    walk_jsonl(root, out, false);
}

fn walk_jsonl(root: &Path, out: &mut Vec<PathBuf>, codex: bool) {
    let cutoff = scan_cutoff(Local::now());
    // Canonical paths of link targets already entered. Cycles and aliases can
    // only form through links, so plain directories skip the canonicalize —
    // on Windows it opens a real handle per directory (plus an antivirus
    // round-trip), which made every refresh crawl on big log trees.
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut stack: Vec<(PathBuf, usize)> = Vec::new();
    let mut dirs_visited = 0usize;
    // Set when any link is traversed: a link can alias a subtree that is
    // also reached directly, so only then do the collected files need a
    // canonical-identity dedup (below). Link-free trees pay nothing.
    let mut followed_link = false;
    let first_new = out.len();

    seen.insert(fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()));
    stack.push((root.to_path_buf(), 0));

    while let Some((dir, depth)) = stack.pop() {
        dirs_visited += 1;
        if dirs_visited > MAX_SCAN_DIRS {
            eprintln!(
                "[pane] spend: scan of {} stopped after {MAX_SCAN_DIRS} directories — results may be partial",
                root.display()
            );
            return;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(e) => e,
            Err(err) => {
                // A configured root that's absent is normal (provider not
                // installed); one that exists but can't be listed is a gap.
                gap_unless_notfound(&err);
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(e) => e,
                Err(err) => {
                    gap_unless_notfound(&err);
                    continue;
                }
            };
            let path = entry.path();
            // The listing itself carries the entry type (free on Windows —
            // no extra stat). Symlinks/junctions report as symlink here, not
            // as their target type.
            let ftype = match entry.file_type() {
                Ok(t) => t,
                Err(err) => {
                    gap_unless_notfound(&err);
                    continue;
                }
            };
            if ftype.is_dir() {
                if depth + 1 > MAX_SCAN_DEPTH {
                    continue;
                }
                stack.push((path, depth + 1));
            } else if ftype.is_symlink() {
                // Links still resolve (relocated logs must be found), but
                // only they pay for canonicalize and the seen-set gate.
                let meta = match fs::metadata(&path) {
                    Ok(m) => m,
                    Err(err) => {
                        gap_unless_notfound(&err);
                        continue;
                    }
                };
                if meta.is_dir() {
                    if depth + 1 > MAX_SCAN_DEPTH {
                        continue;
                    }
                    let canonical = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                    if seen.insert(canonical) {
                        followed_link = true;
                        stack.push((path, depth + 1));
                    }
                } else if path.extension().is_some_and(|e| e == "jsonl")
                    && meta.modified().map(|m| m >= cutoff).unwrap_or(true)
                {
                    // Target metadata, so a link's own ancient mtime can't
                    // hide a recently written log.
                    if meta.len() > MAX_LOG_FILE_BYTES && !(codex && is_codex_rollout(&path)) {
                        oversized_log(&path, meta.len());
                        continue;
                    }
                    followed_link = true;
                    out.push(path);
                }
            } else if path.extension().is_some_and(|e| e == "jsonl") {
                let meta = match entry.metadata() {
                    Ok(m) => m,
                    Err(err) => {
                        gap_unless_notfound(&err);
                        continue;
                    }
                };
                if meta.len() > MAX_LOG_FILE_BYTES && !(codex && is_codex_rollout(&path)) {
                    oversized_log(&path, meta.len());
                    continue;
                }
                if meta.modified().map(|m| m >= cutoff).unwrap_or(true) {
                    out.push(path);
                }
            }
        }
    }

    // A traversed link may alias a subtree that was also walked directly
    // (either order), which would list — and count — the same log twice
    // under two spellings. Dedup by canonical identity, keeping the first
    // spelling so codex's sessions/-relative dedup keeps working.
    if followed_link {
        let tail: Vec<PathBuf> = out.split_off(first_new);
        let mut identities: HashSet<PathBuf> = HashSet::new();
        for path in tail {
            let id = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if identities.insert(id) {
                out.push(path);
            }
        }
    }
}

/// Keep the validated checkpoint and its totals together. Callers only
/// checking whether to warm a parser don't need to clone the whole entry.
fn cached_prefix<'a>(
    map: &'a HashMap<PathBuf, FileEntry>,
    path: &Path,
    meta: &fs::Metadata,
    gen: u64,
) -> Option<&'a FileEntry> {
    let entry = map.get(path)?;
    if !entry.can_resume(meta) {
        return None;
    }
    if !(entry.gen == gen || probes_still_vouch(&entry.probes, &entry.data)) {
        return None;
    }
    if !prefix_still_matches(path, entry.offset, &entry.prefix_head, &entry.prefix_tail) {
        return None;
    }
    Some(entry)
}

/// A PID can resume long after its last model event. Intern model names
/// rather than evicting idle PIDs: each Windows PID needs just a small index.
#[derive(Clone, Default, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct GrokFileState {
    stamp: u64,
    models: Vec<String>,
    by_pid: HashMap<u32, u16>,
    discard_to_newline: bool,
}

impl GrokFileState {
    fn select(&mut self, pid: u32, model: &str) {
        let index = if model.len() > MAX_MODEL_KEY {
            u16::MAX
        } else if let Some(i) = self.models.iter().position(|m| m == model) {
            i as u16
        } else if self.models.len() < MAX_MODELS_PER_FILE {
            self.models.push(model.to_owned());
            (self.models.len() - 1) as u16
        } else {
            u16::MAX
        };
        self.by_pid.insert(pid, index);
    }
}

/// Hostile/corrupt persist blobs must not sit in RAM. A 20 MB Claude
/// session is hundreds of ids, not tens of thousands — over the cap
/// we drop the checkpoint so the next tail warms 1 MB instead.
const MAX_DEDUP_IDS: usize = 8192;

fn clip_claude_ckpt(st: Option<ClaudeFileState>) -> Option<ClaudeFileState> {
    let st = st?;
    if st.seen.len() > MAX_DEDUP_IDS || st.seen_mids.len() > MAX_DEDUP_IDS {
        None
    } else {
        Some(st)
    }
}

fn clip_pi_seen(seen: HashSet<String>) -> HashSet<String> {
    if seen.len() <= MAX_DEDUP_IDS {
        seen
    } else {
        HashSet::new()
    }
}

fn cache_unchanged(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    let gen = pricing::generation();
    cache()
        .lock()
        .ok()
        .and_then(|map| {
            map.get(path).map(|e| {
                e.complete_for(&meta)
                    && (e.gen == gen || probes_still_vouch(&e.probes, &e.data))
            })
        })
        .unwrap_or(false)
}

fn will_resume_tail(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    let gen = pricing::generation();
    cache()
        .lock()
        .ok()
        .is_some_and(|map| cached_prefix(&map, path, &meta, gen).is_some())
}

fn load_claude_ckpt(path: &Path) -> Option<ClaudeFileState> {
    cache()
        .lock()
        .ok()
        .and_then(|map| map.get(path).and_then(|e| e.claude.clone()))
}

fn store_claude_ckpt(path: &Path, st: ClaudeFileState) {
    if let Ok(mut map) = cache().lock() {
        if let Some(e) = map.get_mut(path) {
            e.claude = clip_claude_ckpt(Some(st));
        }
    }
}

fn load_pi_seen(path: &Path) -> HashSet<String> {
    cache()
        .lock()
        .ok()
        .and_then(|map| map.get(path).map(|e| e.pi_seen.clone()))
        .unwrap_or_default()
}

fn store_pi_seen(path: &Path, seen: HashSet<String>) {
    if let Ok(mut map) = cache().lock() {
        if let Some(e) = map.get_mut(path) {
            e.pi_seen = clip_pi_seen(seen);
        }
    }
}

fn clip_fingerprint(bytes: Vec<u8>, cap: usize) -> Vec<u8> {
    if bytes.len() <= cap {
        bytes
    } else {
        Vec::new()
    }
}

/// One open, two tiny reads. Four opens on a grown log would add up
/// across hundreds of Codex files.
fn read_prefix_marks(path: &Path, end: u64) -> (Vec<u8>, Vec<u8>) {
    if end == 0 {
        return (Vec::new(), Vec::new());
    }
    let Ok(mut f) = fs::File::open(path) else {
        return (Vec::new(), Vec::new());
    };
    let head_n = PREFIX_HEAD.min(end as usize);
    let mut head = vec![0u8; head_n];
    if f.read_exact(&mut head).is_err() {
        return (Vec::new(), Vec::new());
    }
    let tail_n = PREFIX_TAIL.min(end as usize);
    if f.seek(SeekFrom::Start(end - tail_n as u64)).is_err() {
        return (Vec::new(), Vec::new());
    }
    let mut tail = vec![0u8; tail_n];
    if f.read_exact(&mut tail).is_err() {
        return (Vec::new(), Vec::new());
    }
    (head, tail)
}

fn prefix_still_matches(path: &Path, end: u64, head: &[u8], tail: &[u8]) -> bool {
    // Older cache: both empty — still tail so a busy machine does not
    // regress to a full re-read. Unreadable marks also tail: the later
    // File::open will fail the same way, and a full re-read would be worse.
    if head.is_empty() && tail.is_empty() {
        return true;
    }
    let (got_head, got_tail) = read_prefix_marks(path, end);
    if !head.is_empty() && got_head != head {
        return false;
    }
    if !tail.is_empty() && got_tail != tail {
        return false;
    }
    true
}

fn remember_file(
    path: &Path,
    meta: &fs::Metadata,
    offset: u64,
    gen: u64,
    probes: Vec<PriceProbe>,
    data: FileData,
    codex: Option<CodexFileState>,
    grok: Option<GrokFileState>,
) {
    let (prefix_head, prefix_tail) = read_prefix_marks(path, offset);
    if let Ok(mut map) = cache().lock() {
        let (claude, pi_seen) = map
            .get(path)
            .map(|e| (e.claude.clone(), e.pi_seen.clone()))
            .unwrap_or_default();
        map.insert(
            path.to_path_buf(),
            FileEntry {
                mtime: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                size: meta.len(),
                offset,
                gen,
                probes,
                data,
                prefix_head,
                prefix_tail,
                grok,
                codex,
                claude,
                pi_seen,
            },
        );
    }
    CACHE_DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Parses one file into per-day totals, via the cache when unchanged.
/// Growing logs only read the new tail. Stateless parsers (Kimi/Qwen)
/// skip the 1 MB warmup used by Claude/Pi.
fn file_days(path: &Path, parse: &mut dyn FnMut(&str, &mut FileData)) -> FileData {
    file_days_inner(path, LogParser::Jsonl { parse, warm: false })
}

/// Same as `file_days`, but replays the last 1 MB of the cached prefix
/// into a discard `FileData` so the caller's closure keeps its state.
fn file_days_stateful(path: &Path, parse: &mut dyn FnMut(&str, &mut FileData)) -> FileData {
    file_days_inner(path, LogParser::Jsonl { parse, warm: true })
}

enum LogParser<'a> {
    Jsonl { parse: &'a mut dyn FnMut(&str, &mut FileData), warm: bool },
    Codex { budget: &'a mut u64 },
    Grok { aliases: &'a GrokAliases, stamp: u64, budget: &'a mut u64 },
}

fn file_days_inner(path: &Path, mut parser: LogParser<'_>) -> FileData {
    let Ok(meta) = fs::metadata(path) else { return FileData::default() };
    let large = meta.len() > MAX_LOG_FILE_BYTES;
    let is_codex = matches!(parser, LogParser::Codex { .. });
    let is_grok = matches!(parser, LogParser::Grok { .. });
    if large && !(is_grok || (is_codex && is_codex_rollout(path))) {
        oversized_log(path, meta.len());
        return FileData::default();
    }
    let size = meta.len();

    if let Ok(mut t) = touched().lock() {
        t.insert(path.to_path_buf());
    }
    let gen = pricing::generation();
    if let Ok(mut map) = cache().lock() {
        if let LogParser::Grok { stamp, .. } = &parser {
            // The user can change an alias without touching the log.
            if map.get(path).is_some_and(|e| e.grok.as_ref().map(|s| s.stamp) != Some(*stamp)) {
                map.remove(path);
            }
        }
        if let Some(entry) = map.get_mut(path) {
            if entry.complete_for(&meta) {
                if entry.gen == gen {
                    return entry.data.clone();
                }
                // A catalog refreshed mid-run (generation bump). The file
                // itself is unchanged — keep its summary if every price it
                // used still answers the same, instead of re-reading it.
                if probes_still_vouch(&entry.probes, &entry.data) {
                    entry.gen = gen;
                    CACHE_DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
                    return entry.data.clone();
                }
            }
        }
    }

    // Restore the checkpoint only for the exact prefix we accepted. A
    // rewrite or a price change must also reset the model and replay gate.
    let (mut data, start_probes, mut from, mut codex, mut grok) = cache()
        .lock()
        .ok()
        .and_then(|map| {
            let entry = cached_prefix(&map, path, &meta, gen)?;
            let state = if is_codex { Some(entry.codex.clone()?) } else { None };
            Some((entry.data.clone(), entry.probes.clone(), entry.offset, state, entry.grok.clone()))
        })
        .unwrap_or_default();
    if large {
        match &parser {
            // Planned Grok backfill is unrelated to Claude/Codex quota
            // samples. Actual read failures still mark a gap below.
            LogParser::Grok { budget, .. } if **budget == 0 => return data,
            LogParser::Codex { budget } if **budget == 0 => {
                note_scan_gap();
                return data;
            }
            _ => {}
        }
    }
    PROBES.with(|p| *p.borrow_mut() = Some(start_probes));
    let file = match fs::File::open(path) {
        Ok(f) => f,
        Err(_) => {
            // Exists (metadata succeeded) but unreadable this pass — antivirus
            // lock, permissions blip. Do not cache an empty result: empty
            // probes would vouch on the next catalog refresh and the session
            // would vanish for good.
            PROBES.with(|p| {
                p.borrow_mut().take();
            });
            note_scan_gap();
            return FileData::default();
        }
    };
    let mut reader = BufReader::new(file);
    // Legacy v4 entries cached the raw EOF, which can sit inside a
    // half-written line. Back up to the previous newline (64 KB) instead
    // of discarding the whole persist file. Already-aligned offsets
    // cost one byte on this open handle.
    if from > 0 && !is_codex && !is_grok {
        from = align_to_line_start(&mut reader, from);
    }
    let warmup = match &mut parser {
        LogParser::Jsonl { parse, warm: true } if from > 0 => Some(&mut **parse),
        _ => None,
    };
    if let Some(parse) = warmup {
        // Replay a bounded window of the cached prefix into a discard
        // FileData so the caller's closure is warm before the real tail.
        // A failed warmup mutates that closure — do not full-rescan
        // with it or prefix events look like duplicates and vanish.
        match seek_warmup(&mut reader, from) {
            Some(warm_pos) if warm_pos < from => {
                let mut discard = FileData::default();
                let (warm_ok, _) =
                    parse_jsonl_reader(&mut reader, parse, &mut discard, warm_pos, Some(from));
                if !warm_ok || reader.seek(SeekFrom::Start(from)).is_err() {
                    if reader.seek(SeekFrom::Start(from)).is_err() {
                        PROBES.with(|p| {
                            p.borrow_mut().take();
                        });
                        note_scan_gap();
                        return data;
                    }
                }
            }
            Some(_) => {}
            None => {
                if reader.seek(SeekFrom::Start(from)).is_err() {
                    PROBES.with(|p| {
                        p.borrow_mut().take();
                    });
                    note_scan_gap();
                    return data;
                }
            }
        }
    } else if from > 0 && reader.seek(SeekFrom::Start(from)).is_err() {
        // No warmup ran, but the closure may still hold a restored
        // checkpoint (Codex/Grok/Claude/Pi). Keep the prefix.
        PROBES.with(|p| {
            p.borrow_mut().take();
        });
        note_scan_gap();
        return data;
    }
    let (read_ok, last_complete) = match parser {
        LogParser::Jsonl { parse, .. } => parse_jsonl_reader(&mut reader, parse, &mut data, from, None),
        LogParser::Grok { aliases, stamp, budget } => {
            let state = grok.get_or_insert_with(|| GrokFileState { stamp, ..Default::default() });
            let mut ordinary = size;
            let bytes = if large { budget } else { &mut ordinary };
            let mut discard = state.discard_to_newline;
            let result = parse_log_chunk(
                &mut reader,
                &mut |line, data| grok_line(state, aliases, line, data),
                &mut discard, &mut data, from, size, bytes,
            );
            state.discard_to_newline = discard;
            result
        }
        LogParser::Codex { budget } => {
            let state = codex.get_or_insert_with(Default::default);
            let mut ordinary = size;
            let bytes = if large { budget } else { &mut ordinary };
            parse_codex_chunk(&mut reader, state, &mut data, from, size, bytes)
        }
    };
    let probes = PROBES.with(|p| p.borrow_mut().take()).unwrap_or_default();
    if !read_ok {
        // Prefix `data` is already correct. A full retry would reuse
        // warmed/restored parser state and drop those events. The tail
        // this pass never saw stays uncached — flag the gap.
        note_scan_gap();
        return data;
    }

    remember_file(path, &meta, last_complete, gen, probes, data.clone(), codex, grok);
    data
}

/// If `from` is mid-line, walk back at most 64 KB to the previous
/// newline. Already-aligned offsets cost one byte. A cache that ended
/// on a complete no-newline JSON value stays put when growth starts
/// with `\n` — backing up would re-parse that record and double it.
/// No newline in the window keeps `from` so we do not re-parse cached
/// complete lines.
fn align_to_line_start(reader: &mut BufReader<fs::File>, from: u64) -> u64 {
    if from == 0 {
        return 0;
    }
    if reader.seek(SeekFrom::Start(from - 1)).is_ok() {
        let mut b = [0u8; 1];
        if reader.read_exact(&mut b).is_ok() && b[0] == b'\n' {
            return from;
        }
    }
    // Cached through a complete record that had no trailing newline.
    // The next scan's new bytes start here; a leading `\n` is a new
    // line, not a resume inside the old object.
    if reader.seek(SeekFrom::Start(from)).is_ok() {
        let mut b = [0u8; 1];
        if reader.read_exact(&mut b).is_ok() && b[0] == b'\n' {
            return from;
        }
    }
    const ALIGN_BACK: u64 = 64 * 1024;
    let start = from.saturating_sub(ALIGN_BACK);
    if reader.seek(SeekFrom::Start(start)).is_err() {
        return from;
    }
    let mut buf = vec![0u8; (from - start) as usize];
    let n = match reader.read(&mut buf) {
        Ok(n) => n,
        Err(_) => return from,
    };
    match buf[..n].iter().rposition(|&c| c == b'\n') {
        Some(i) => start + i as u64 + 1,
        None => from,
    }
}

/// Seek to the 1 MB warmup window just before `from` and skip a
/// partial first line. Returns the byte position the next parse starts
/// at, or `from` if a giant line overshot the cached boundary.
fn seek_warmup(reader: &mut BufReader<fs::File>, from: u64) -> Option<u64> {
    let warm_at = from.saturating_sub(TAIL_WARMUP);
    reader.seek(SeekFrom::Start(warm_at)).ok()?;
    if warm_at == 0 {
        return Some(0);
    }
    let (skipped, _) = skip_line_rest(reader).ok()?;
    let pos = warm_at + skipped;
    if pos > from {
        reader.seek(SeekFrom::Start(from)).ok()?;
        return Some(from);
    }
    Some(pos)
}

/// Returns `(ok, last_complete_pos)`. `last_complete_pos` is the offset
/// after the last record we consumed. A finished last line, or a
/// leftover that is already valid JSON (closed file, no trailing
/// newline), advances the cache. A partial write does not.
fn parse_jsonl_reader(
    reader: &mut impl BufRead,
    parse: &mut dyn FnMut(&str, &mut FileData),
    data: &mut FileData,
    mut pos: u64,
    stop_before: Option<u64>,
) -> (bool, u64) {
    let mut last_complete = pos;
    loop {
        if let Some(limit) = stop_before {
            if pos >= limit {
                return (true, last_complete.min(limit));
            }
        }
        // One physical line, storing at most MAX_LINE_BYTES (+1 byte to
        // detect overflow) — a hostile log must not make a single line
        // allocate without bound.
        let mut buf: Vec<u8> = Vec::new();
        let read = reader
            .by_ref()
            .take(MAX_LINE_BYTES as u64 + 1)
            .read_until(b'\n', &mut buf);
        match read {
            Ok(0) => return (true, last_complete),
            Ok(n) if buf.len() > MAX_LINE_BYTES && !buf.ends_with(b"\n") => {
                pos += n as u64;
                // Overlong line: discard the rest of it without storing.
                match skip_line_rest(reader) {
                    Ok((skipped, found_nl)) => {
                        pos += skipped;
                        if found_nl {
                            last_complete = pos;
                        }
                    }
                    Err(_) => return (false, last_complete),
                }
            }
            Ok(n) => {
                pos += n as u64;
                let had_nl = buf.ends_with(b"\n");
                if had_nl {
                    buf.pop();
                    if buf.ends_with(b"\r") {
                        buf.pop();
                    }
                } else if stop_before.is_some() {
                    // The byte budget, not EOF, may have split a record.
                    return (true, last_complete);
                } else {
                    // No newline. A closed log may still end on a
                    // complete JSON value — count it and cache through
                    // EOF. A partial write fails serde and stays
                    // uncached so the next scan retries.
                    match String::from_utf8(buf) {
                        Ok(line)
                            if !line.is_empty()
                                && serde_json::from_str::<Value>(&line).is_ok() =>
                        {
                            parse(&line, data);
                            return (true, pos);
                        }
                        Ok(_) => return (true, last_complete),
                        Err(_) => return (true, last_complete),
                    }
                }
                match String::from_utf8(buf) {
                    Ok(line) => {
                        parse(&line, data);
                        last_complete = pos;
                    }
                    Err(_) => {
                        // lines() treated invalid UTF-8 as a read error;
                        // keep the file out of the cache the same way.
                        return (false, last_complete);
                    }
                }
            }
            Err(_) => return (false, last_complete),
        }
    }
}

/// Consume through the next '\n' (or EOF) using only the reader's own
/// buffer. Returns `(bytes_skipped, found_newline)`.
fn skip_line_rest(reader: &mut impl BufRead) -> std::io::Result<(u64, bool)> {
    let mut n = 0u64;
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return Ok((n, false));
        }
        match buf.iter().position(|&b| b == b'\n') {
            Some(i) => {
                reader.consume(i + 1);
                return Ok((n + i as u64 + 1, true));
            }
            None => {
                let k = buf.len();
                reader.consume(k);
                n += k as u64;
            }
        }
    }
}

fn parse_ts(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let value = value?;
    if let Some(s) = value.as_str() {
        return DateTime::parse_from_rfc3339(s).ok().map(|d| d.with_timezone(&Utc));
    }
    if let Some(n) = value.as_i64() {
        // Heuristic: values past ~2001-09 in ms are millisecond stamps.
        let ms = if n > 1_000_000_000_000 { n } else { n * 1000 };
        return DateTime::from_timestamp_millis(ms);
    }
    None
}

// ---------------------------------------------------------------------------
// Pricing (dollars per million tokens: input, output, cache read, cache write)
// ---------------------------------------------------------------------------

fn claude_price(model: &str) -> Option<(f64, f64, f64, f64)> {
    let m = model.to_lowercase();
    if m.contains("opus") {
        Some((15.0, 75.0, 1.5, 18.75))
    } else if m.contains("sonnet") {
        Some((3.0, 15.0, 0.3, 3.75))
    } else if m.contains("haiku") {
        Some((1.0, 5.0, 0.1, 1.25))
    } else {
        // Unknown model (or a new family): rely on the log's own costUSD;
        // counting tokens at a guessed price would fabricate dollars.
        None
    }
}

fn codex_price(model: &str) -> (f64, f64, f64) {
    let m = model.to_lowercase();
    match m.as_str() {
        "gpt-6.1-sol" | "gpt-6.2-sol" => (2.0, 10.0, 0.1),
        "gpt-6.2-astra" | "gpt-6.3-astra" => (8.0, 40.0, 0.4),
        _ if m.contains("mini") || m.contains("spark") => (0.25, 2.0, 0.025),
        _ => (1.25, 10.0, 0.125),
    }
}

fn grok_price(model: &str) -> (f64, f64) {
    let m = model.to_lowercase();
    // Grok 4.6's "fast" is a 2x PREMIUM speed tier (launch post: "twice
    // the price"), the opposite of the older grok-4-fast/grok-code-fast
    // line where "fast" meant a smaller, cheaper model — 4.6 slugs must
    // never fall into that cheap branch. (Normally unreachable: the
    // baked-in catalog entry resolves 4.6 before this backstop.)
    if m.contains("4.6") || m.contains("4-6") {
        if m.contains("fast") {
            (4.0, 12.0)
        } else {
            (2.0, 6.0)
        }
    } else if m.contains("code") || m.contains("fast") {
        (0.2, 1.5)
    } else {
        (3.0, 15.0)
    }
}

// ---------------------------------------------------------------------------
// Providers
// ---------------------------------------------------------------------------

/// Token buckets of one Claude usage object — a message's `usage` or one
/// advisor iteration inside `usage.iterations` (same field names). `None`
/// when the required input/output counts are missing, or when `speed`
/// carries a value outside the known set (an unrecognized log shape — the
/// Mac skips those lines too).
struct ClaudeTokens {
    input: f64,
    output: f64,
    cache_read: f64,
    w5m: f64,
    w1h: f64,
    fast: bool,
}

impl ClaudeTokens {
    fn total(&self) -> f64 {
        self.input + self.output + self.cache_read + self.w5m + self.w1h
    }
}

fn claude_tokens(u: &Value) -> Option<ClaudeTokens> {
    let input = u.get("input_tokens").and_then(Value::as_f64)?;
    let output = u.get("output_tokens").and_then(Value::as_f64)?;
    let speed = u.get("speed").and_then(Value::as_str);
    if let Some(s) = speed {
        if s != "fast" && s != "standard" {
            return None;
        }
    }
    let num = |k: &str| u.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let cache_write = num("cache_creation_input_tokens");
    // Cache writes split by lifetime when the breakdown is present —
    // 1-hour writes bill at twice the input rate.
    let (w5m, w1h) = match u.get("cache_creation") {
        Some(cc) => {
            let g = |k: &str| cc.get(k).and_then(Value::as_f64).unwrap_or(0.0);
            let (a, b) = (g("ephemeral_5m_input_tokens"), g("ephemeral_1h_input_tokens"));
            if a + b > 0.0 { (a, b) } else { (cache_write, 0.0) }
        }
        None => (cache_write, 0.0),
    };
    Some(ClaudeTokens {
        input,
        output,
        cache_read: num("cache_read_input_tokens"),
        w5m,
        w1h,
        fast: speed == Some("fast"),
    })
}

/// Every computed-cost path funnels here: effective-dated cards (DeepSeek
/// V4.1 Flash's 2026-09-10 changeover bills earlier events at the flat
/// launch card) and the weekday peak windows. Carried costs — dollars the
/// vendor already billed, recorded in the logs — never pass through here,
/// so they're never re-multiplied.
fn cost_for(
    model: &str,
    p: &pricing::Price,
    u: &pricing::Usage,
    long_context_threshold: f64,
    ts: DateTime<Utc>,
) -> f64 {
    let legacy = probe_dated_card(model, ts.timestamp_millis());
    let p = legacy.as_ref().unwrap_or(p);
    pricing::request_cost_at(p, u, long_context_threshold)
        * pricing::peak_multiplier(model, ts.timestamp_millis())
}

/// Price one Claude entry: live catalog → static family fallback → None
/// (excluded, never a guessed $0). Fast-flagged requests scale by the
/// supplement's multiplier.
fn claude_cost(model: &str, t: &ClaudeTokens, ts: DateTime<Utc>) -> Option<f64> {
    // Claude Code speaks the Anthropic Messages API — Gemini slugs in
    // these logs crossed a gateway (AIHubMix, like the Qwen rows),
    // `deepseek-flash` is AIHubMix's own alias, and bare `hy4` is
    // Tencent's model on the same endpoint, so price them on the
    // gateway card (a V4.1 Flash spelling via DeepSeek's own endpoint
    // reads ~3% high). The row itself stays on the Claude card — the
    // route only picks the price.
    let price_key = pricing::aihubmix_scoped(model).unwrap_or_else(|| model.to_string());
    let price = probe_lookup(&price_key).or_else(|| {
        claude_price(model).map(|(i, o, cr, cw)| pricing::Price::flat(i, o, cr, cw))
    })?;
    Some(claude_priced(model, &price_key, &price, t, ts))
}

/// Dollars for one Claude entry on an already-resolved card.
fn claude_priced(
    model: &str,
    price_key: &str,
    price: &pricing::Price,
    t: &ClaudeTokens,
    ts: DateTime<Utc>,
) -> f64 {
    let u = pricing::Usage {
        input: t.input,
        output: t.output,
        cache_read: t.cache_read,
        cache_write_5m: t.w5m,
        cache_write_1h: t.w1h,
    };
    let mult = if t.fast { probe_fast_multiplier(model) } else { 1.0 };
    cost_for(price_key, price, &u, 200_000.0, ts) * mult
}

/// A Claude Code row no source can price, whose model AIHubMix lists:
/// the gateway's own card, named `aihubmix/<id>` so the breakdown shows
/// where the price came from — the row still lands on the Claude card.
/// Claude Code logs don't record
/// the endpoint, so this only covers ids Anthropic's own API can't
/// serve: anything naming Claude may be a native session and stays
/// unpriced until an authoritative price arrives.
fn claude_aihubmix_cost(model: &str, t: &ClaudeTokens, ts: DateTime<Utc>) -> Option<(String, f64)> {
    let lower = model.to_ascii_lowercase();
    if lower.contains("claude") || lower.contains("anthropic") {
        return None;
    }
    let (slug, price) = probe_aihubmix_catalog(model)?;
    let cost = claude_priced(model, &slug, &price, t, ts);
    Some((slug, cost))
}

/// Per-file dedup state for the Claude scanner. Persisted so a tail
/// can drop a replay whose original sits older than the 1 MB warmup.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct ClaudeFileState {
    /// (message id, request id) pairs already counted.
    seen: HashSet<String>,
    /// message id → whether its first occurrence was a sidechain line.
    seen_mids: HashMap<String, bool>,
}

/// Parse one Claude Code session-log line into spend events. Persisted
/// `claude -p` runs write the same assistant records (entrypoint "sdk-cli"),
/// so they count like interactive usage; `--no-session-persistence` runs
/// write no log at all.
fn claude_line(st: &mut ClaudeFileState, line: &str, data: &mut FileData) {
    if !line.contains("\"type\":\"assistant\"") {
        return;
    }
    let Ok(v) = serde_json::from_str::<Value>(line) else { return };
    if v.get("type").and_then(Value::as_str) != Some("assistant") {
        return;
    }
    let Some(ts) = parse_ts(v.get("timestamp")) else { return };
    let usage = v.pointer("/message/usage").cloned().unwrap_or(Value::Null);
    let Some(t) = claude_tokens(&usage) else { return };

    // Resumed sessions repeat messages under the same request id, and
    // sidechain logs replay the parent's message under a *fresh* request id
    // — dedupe on both. Keep-first: the parent line precedes its sidechain
    // replay in the log. (The Mac also re-prefers a parent that arrives
    // after its sidechain copy; a streaming pass can't retract an event, so
    // that rarer order keeps the sidechain copy — still counted once.)
    let sidechain = v.get("isSidechain").and_then(Value::as_bool).unwrap_or(false);
    if let Some(mid) = v.pointer("/message/id").and_then(Value::as_str) {
        let rid = v.get("requestId").and_then(Value::as_str).unwrap_or("");
        if !st.seen.insert(format!("{mid}:{rid}")) {
            return;
        }
        if let Some(&first_was_sidechain) = st.seen_mids.get(mid) {
            if sidechain || first_was_sidechain {
                return;
            }
            // Same message id under distinct request ids with no sidechain
            // involved is a genuine retry — both count (Mac parity).
        }
        st.seen_mids.entry(mid.to_string()).or_insert(sidechain);
    }

    // `<synthetic>` is Claude Code's placeholder for tool-generated turns:
    // there is no real model to price or warn about, so only a carried
    // costUSD makes the line count (as unattributed usage).
    let model_raw = v.pointer("/message/model").and_then(Value::as_str);
    let synthetic = model_raw == Some("<synthetic>");
    let model = model_raw.unwrap_or("unknown").to_string();

    // Cost preference: the log's own costUSD → live catalog price
    // → static family fallback → excluded (never a guessed $0).
    match v.get("costUSD").and_then(Value::as_f64) {
        Some(c) => {
            let name = if synthetic { "unattributed" } else { model.as_str() };
            if t.total() > 0.0 || c > 0.0 {
                add_event(data, ts, name, c, t.total());
            }
        }
        None if synthetic => {}
        None => {
            // Gateways can answer under a different name than the one
            // requested: AIHubMix serves `coding-qwen4-max-preview` and
            // logs `qwen4-max-preview`, which has no card. When the logged
            // name can't be priced, the requested SKU (what was billed)
            // prices the row and names it.
            let requested = v
                .get("requestedModel")
                .and_then(Value::as_str)
                .filter(|r| !r.is_empty() && *r != model);
            // Still nothing: if AIHubMix lists the model, its own card
            // prices the row (logged name first, then the requested one).
            let priced = claude_cost(&model, &t, ts)
                .map(|c| (model.clone(), c))
                .or_else(|| {
                    requested.and_then(|r| claude_cost(r, &t, ts).map(|c| (r.to_string(), c)))
                })
                .or_else(|| claude_aihubmix_cost(&model, &t, ts))
                .or_else(|| requested.and_then(|r| claude_aihubmix_cost(r, &t, ts)));
            match priced {
                Some((name, c)) => {
                    if t.total() > 0.0 || c > 0.0 {
                        add_event(data, ts, &name, c, t.total());
                    }
                }
                None => {
                    if t.total() > 0.0 {
                        note_unpriced(data, ts, &model, t.total());
                    }
                }
            }
        }
    }

    // Fable-era logs nest advisor work in `usage.iterations`. Only
    // advisor-message iterations become extra entries, under the advisor's
    // own model — ordinary message iterations are already inside the
    // parent's usage totals, and counting them again would double-count.
    let Some(iters) = usage.get("iterations").and_then(Value::as_array) else { return };
    for it in iters {
        if it.get("type").and_then(Value::as_str) != Some("advisor_message") {
            continue;
        }
        let Some(advisor) = it
            .get("model")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty() && *m != "<synthetic>")
        else {
            continue;
        };
        let Some(at) = claude_tokens(it) else { continue };
        if at.total() <= 0.0 {
            continue;
        }
        match claude_cost(advisor, &at, ts) {
            Some(c) => add_event(data, ts, advisor, c, at.total()),
            None => note_unpriced(data, ts, advisor, at.total()),
        }
    }
}

/// A StepFun model slug, bare or `stepfun/` gateway-prefixed: the
/// `step-…` flagship/vision/audio family and the token-billed
/// `stepaudio-…` chat family. Explicit prefixes only — a slug that
/// merely starts with "step" (`stepwise-…`) is not StepFun. Used for
/// price policy and as a weak hint for generic pi rows (pi_line's
/// `step-model` tag — a guess, never identified plan billing).
fn is_stepfun_model(m: &str) -> bool {
    let m = m.to_ascii_lowercase();
    let m = m.strip_prefix("stepfun/").unwrap_or(&m);
    m.starts_with("step-") || m.starts_with("stepaudio-")
}

/// A logged provider that names the Step Plan subscription route
/// itself — `stepfun-step-plan` / `stepfun-ai-step-plan`. Plain
/// `stepfun`/`stepfun-ai` are pay-as-you-go routes and `step`/
/// `stepfun-cn` are only vendor names: none of them says which plan
/// paid, so only these two ids feed the Plan Credits estimate.
fn explicit_step_plan(provider: &str) -> bool {
    provider.eq_ignore_ascii_case("stepfun-step-plan")
        || provider.eq_ignore_ascii_case("stepfun-ai-step-plan")
}

/// Claude Code writes one JSONL per session under <CLAUDE_CONFIG_DIR>/
/// projects (~/.claude by default). Each assistant line carries usage
/// token counts and usually a precomputed costUSD, which we prefer over
/// our own pricing table.
///
/// Claude Code can also run against MiniMax's or AIHubMix's
/// Anthropic-compatible endpoints (ANTHROPIC_BASE_URL); those sessions
/// log MiniMax and qwen/deepseek/gemini/hy4 models into the same files.
/// Models used in the app stay on the app's own card — which vendor
/// billed a row only changes how it's priced — except rows billed by
/// MiniMax's own API (`MiniMax-…` models), which are returned separately
/// for the MiniMax card when `route_minimax` is set (the MiniMax card is
/// switched on; with it off they stay here, so no spend goes missing).
fn claude(extra: FileData, route_minimax: bool) -> (ProviderSpend, FileData) {
    let root = std::env::var("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| dirs::home_dir().unwrap_or_default().join(".claude"))
        .join("projects");

    let mut files = Vec::new();
    recent_jsonl_files(&root, &mut files);
    let mut all = FileData::default();
    for file in files {
        merge_data(&mut all, claude_file(&file));
    }
    // Keyless config dirs (API-key sessions against StepFun/MiniMax/…
    // endpoints, e.g. CLAUDE_CONFIG_DIR=~/.claude-step) log the third-party
    // model slug; they count on this card the same as native rows.
    for dir in providers::claude::discover_keyless_dirs() {
        let mut files2 = Vec::new();
        recent_jsonl_files(&dir.join("projects"), &mut files2);
        for file in files2 {
            merge_data(&mut all, claude_file(&file));
        }
    }
    // Usage from other scanners that belongs on this card (pi sessions
    // driving a Claude account) joins here — per-account Claude totals
    // stay per account, never pooled.
    merge_data(&mut all, extra);
    let minimax = if route_minimax {
        split_models_by(&mut all, minimax_api_model)
    } else {
        FileData::default()
    };
    (build_spend("claude", "Claude", all), minimax)
}

/// Spend for each discovered extra Claude account, scanned from that
/// account's own config dir (each dir keeps its own projects/ logs, so the
/// scopes never mix). Models in those logs stay on that account's card,
/// except MiniMax-API rows, returned for the MiniMax card.
fn claude_extra_accounts(route_minimax: bool) -> (Vec<ProviderSpend>, FileData) {
    let mut spends = Vec::new();
    let mut minimax = FileData::default();
    for acct in providers::claude::discover_extra_accounts() {
        let root = acct.dir.join("projects");
        let mut files = Vec::new();
        recent_jsonl_files(&root, &mut files);
        let mut all = FileData::default();
        for file in files {
            merge_data(&mut all, claude_file(&file));
        }
        if route_minimax {
            merge_data(&mut minimax, split_models_by(&mut all, minimax_api_model));
        }
        spends.push(build_spend(acct.id, acct.name, all));
    }
    (spends, minimax)
}

/// One Claude session file. A restored checkpoint skips the 1 MB
/// warmup; an older cache without one still warms. Exact hits must
/// not `store_*` a Default and wipe a good checkpoint.
fn claude_file(file: &Path) -> FileData {
    if cache_unchanged(file) {
        return file_days(file, &mut |_, _| {});
    }
    let tail = will_resume_tail(file);
    let ckpt = if tail { load_claude_ckpt(file) } else { None };
    let mut state = ckpt.clone().unwrap_or_default();
    let data = if tail && ckpt.as_ref().is_some_and(|s| !s.seen.is_empty()) {
        file_days(file, &mut |line, data| claude_line(&mut state, line, data))
    } else if tail {
        file_days_stateful(file, &mut |line, data| claude_line(&mut state, line, data))
    } else {
        file_days(file, &mut |line, data| claude_line(&mut state, line, data))
    };
    store_claude_ckpt(file, state);
    data
}

/// MiniMax spend: the local Agent CLI and mcode ledgers (recorded cost
/// preferred, catalog-priced otherwise) plus `extra` — rows other apps
/// (Claude Code, pi / oh-my-pi / Step Code, the DeepSeek app, Hermes)
/// logged against MiniMax's own API.
fn minimax(extra: FileData) -> ProviderSpend {
    let mut data = extra;
    for ev in providers::minimax::collect_usage_events() {
        let Some(ts) = DateTime::from_timestamp_millis(ev.ts_ms) else { continue };
        let tokens = ev.input + ev.output + ev.reasoning + ev.cache_read + ev.cache_write;
        if tokens <= 0.0 && ev.cost_usd <= 0.0 {
            continue;
        }
        // Rows carry provider-prefixed slugs ("minimax/MiniMax-M3") — the
        // bare model is what the card, catalogs, and the Claude-side split
        // all use.
        let model = ev.model.strip_prefix("minimax/").unwrap_or(&ev.model).to_string();
        if ev.cost_usd > 0.0 {
            add_event(&mut data, ts, &model, ev.cost_usd, tokens);
            continue;
        }
        match pricing::lookup(&model) {
            Some(p) => {
                let u = pricing::Usage {
                    input: ev.input,
                    output: ev.output + ev.reasoning,
                    cache_read: ev.cache_read,
                    cache_write_5m: ev.cache_write,
                    cache_write_1h: 0.0,
                };
                add_event(&mut data, ts, &model, cost_for(&model, &p, &u, 200_000.0, ts), tokens);
            }
            None => note_unpriced(&mut data, ts, &model, tokens),
        }
    }
    build_spend("minimax", "MiniMax", data)
}

/// StepFun spend: Step Code sessions (its own pi fork — every route
/// driven through the host lands here) plus generic pi rows tagged
/// `stepfun`/`step-plan`/`step-model`. StepFun publishes no local usage
/// store of its own; the card's Step Plan Credits estimate reads
/// `step_plan_month_cost`, which only counts rows on an identified plan
/// route.
fn stepfun(extra: FileData) -> ProviderSpend {
    build_spend("stepfun", "StepFun", extra)
}

/// Hermes spend, priced per event. Rows are cumulative per
/// (session, model, route) — the app updates them in place while a
/// session runs — so every refresh rebuilds from the full table instead
/// of accumulating deltas. The whole session lands on its last-active
/// day. Routes land on the Hermes card — billing route only scopes
/// pricing — except rows billed by MiniMax's own API, returned second
/// for the MiniMax card.
fn hermes_priced(
    events: Vec<providers::hermes::HermesUsage>,
    route_minimax: bool,
) -> (FileData, FileData) {
    let mut hermes = FileData::default();
    let mut minimax = FileData::default();
    for ev in events {
        let to_minimax =
            route_minimax && hermes_minimax_route(&ev.billing_provider, &ev.billing_base_url);
        let data = if to_minimax { &mut minimax } else { &mut hermes };
        let Some(ts) = DateTime::from_timestamp_millis(ev.ts_ms) else { continue };
        let tokens = ev.input + ev.output + ev.reasoning + ev.cache_read + ev.cache_write;
        if tokens <= 0.0 && ev.cost_usd <= 0.0 {
            continue;
        }
        if ev.cost_usd > 0.0 {
            add_event(data, ts, &ev.model, ev.cost_usd, tokens);
            continue;
        }
        // The route-scoped slug prices the whole row — dated cards and
        // peak windows must see the same spelling lookup() did, or a
        // gateway-scoped model (aihubmix/gemini-4-argon) would fall back
        // to the bare slug's dated overlay.
        let slug = providers::hermes::price_lookup_slug(
            &ev.model,
            &ev.billing_provider,
            &ev.billing_base_url,
        );
        // An AIHubMix-routed row no source knows prices on the gateway's
        // own card.
        let priced = pricing::lookup(&slug).map(|p| (slug.clone(), p)).or_else(|| {
            if !providers::hermes::is_aihubmix_route(&ev.billing_provider, &ev.billing_base_url) {
                return None;
            }
            let slug = pricing::aihubmix_catalog_slug(&ev.model);
            pricing::lookup(&slug).map(|p| (slug, p))
        });
        match priced {
            Some((slug, p)) => {
                let u = pricing::Usage {
                    input: ev.input,
                    output: ev.output + ev.reasoning,
                    cache_read: ev.cache_read,
                    cache_write_5m: ev.cache_write,
                    cache_write_1h: 0.0,
                };
                let cost = hermes_cost(&slug, &p, &u, ev.start_ms, ev.ts_ms);
                add_event(data, ts, &ev.model, cost, tokens);
            }
            None => note_unpriced(data, ts, &ev.model, tokens),
        }
    }
    (hermes, minimax)
}

/// Hermes card: the models used in the app (MiniMax-API rows go to the
/// MiniMax card, returned second).
fn hermes(route_minimax: bool) -> (ProviderSpend, FileData) {
    let (data, minimax) =
        hermes_priced(providers::hermes::collect_usage_events(), route_minimax);
    (build_spend("hermes", "Hermes", data), minimax)
}

/// Price one Hermes session row on its route-scoped slug. Rows aggregate
/// a whole session's requests — long-context stays base (same reasoning
/// as the Cursor CSV scanner). A session can straddle the card changeover
/// AND a peak boundary: price each duration share at its own card and
/// window (legacy 1×, new off-peak 1×, new peak 2×).
fn hermes_cost(
    slug: &str,
    p: &pricing::Price,
    u: &pricing::Usage,
    start_ms: i64,
    ts_ms: i64,
) -> f64 {
    let total_ms = (ts_ms - start_ms).max(0);
    let peak_ms = pricing::peak_overlap_ms(start_ms, ts_ms);
    let legacy_ms = pricing::V41_FLASH_CHANGEOVER_MS
        .min(ts_ms)
        .saturating_sub(start_ms)
        .clamp(0, total_ms);
    if pricing::peak_windowed(slug) && total_ms > 0 && (peak_ms > 0 || legacy_ms > 0) {
        let new_base = pricing::request_cost(p, u, false);
        let legacy_base = probe_dated_card(slug, start_ms)
            .map(|lp| pricing::request_cost(&lp, u, false))
            .unwrap_or(new_base);
        let off_ms = total_ms - legacy_ms - peak_ms;
        (legacy_base * legacy_ms as f64
            + new_base * off_ms as f64
            + new_base * 2.0 * peak_ms as f64)
            / total_ms as f64
    } else {
        let ts = DateTime::from_timestamp_millis(ts_ms).unwrap_or_default();
        cost_for(slug, p, u, f64::INFINITY, ts)
    }
}

/// One `token_count` usage object, tolerating the older field spellings
/// (`prompt_tokens`, `cache_read_input_tokens`, …) the Mac scanner accepts.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct CodexRaw {
    input: f64,
    cached: f64,
    output: f64,
    reasoning: f64,
    total: f64,
}

fn codex_raw(v: &Value) -> CodexRaw {
    let num = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| v.get(*k).and_then(Value::as_f64))
            .unwrap_or(0.0)
    };
    let input = num(&["input_tokens", "prompt_tokens", "input"]);
    let cached = num(&["cached_input_tokens", "cache_read_input_tokens", "cached_tokens"]);
    let output = num(&["output_tokens", "completion_tokens", "output"]);
    let reasoning = num(&["reasoning_output_tokens", "reasoning_tokens"]);
    let reported = num(&["total_tokens"]);
    let recomputed = input + output + reasoning;
    let total = if reported > 0.0 || recomputed == 0.0 { reported } else { recomputed };
    CodexRaw { input, cached, output, reasoning, total }
}

impl CodexRaw {
    fn any_tokens(&self) -> bool {
        self.input > 0.0 || self.cached > 0.0 || self.output > 0.0 || self.reasoning > 0.0
    }

    /// Recover a turn delta from cumulative totals (when `last_token_usage`
    /// is absent).
    fn minus(&self, prev: Option<&CodexRaw>) -> CodexRaw {
        let p = |f: fn(&CodexRaw) -> f64| prev.map(f).unwrap_or(0.0);
        CodexRaw {
            input: (self.input - p(|r| r.input)).max(0.0),
            cached: (self.cached - p(|r| r.cached)).max(0.0),
            output: (self.output - p(|r| r.output)).max(0.0),
            reasoning: (self.reasoning - p(|r| r.reasoning)).max(0.0),
            total: (self.total - p(|r| r.total)).max(0.0),
        }
    }
}

/// A session_meta payload marking the file as a child session (subagent
/// spawn or fork) whose leading `token_count` lines replay the parent's
/// history. JSON `null` and blank strings count as absent — a root session
/// declaring `forked_from_id: null` must not be misclassified as a child.
fn codex_child_meta(payload: &Value) -> bool {
    let set = |k: &str| {
        payload.get(k).is_some_and(|v| match v {
            Value::Null => false,
            Value::String(s) => !s.trim().is_empty(),
            _ => true,
        })
    };
    set("forked_from_id")
        || set("parent_thread_id")
        || payload.get("thread_source").and_then(Value::as_str) == Some("subagent")
        || payload.pointer("/source/subagent").is_some_and(|v| !v.is_null())
}

/// How a child session's replayed parent history is gated until its first
/// live turn.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
enum CodexReplayGate {
    /// Clear when `task_started.started_at` is at/after the child's creation
    /// epoch (replayed task_started lines carry the parent's older one).
    UntilStartedAt(f64),
    /// The child's session_meta had no parseable creation timestamp: clear
    /// when `started_at` is at/after that task_started line's own wall-clock
    /// second.
    SelfTimed,
}

/// Per-file parse state for one Codex rollout.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct CodexFileState {
    model: String,
    saw_meta: bool,
    gate: Option<CodexReplayGate>,
    fast_tier: bool,
    prev_totals: Option<CodexRaw>,
    /// The session recorded its ChatGPT login (Codex ≥0.158 writes
    /// `creator_account_id` into session_meta) — its post-cutoff
    /// auto-review is free no matter which folder the file was read
    /// from. Absent on older rollouts; those settle by folder login.
    #[serde(default)]
    chatgpt_session: bool,
    /// A bounded scan stopped inside an already overlong physical record.
    #[serde(default)]
    discard_to_newline: bool,
}

/// Date-stamped snapshots ("gpt-5.6-sol-2026-06-01" / "-20260601") map to
/// their base slug for the provider tables below.
fn codex_dated_base(model: &str) -> String {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"-(\d{4}-\d{2}-\d{2}|\d{8})$").unwrap());
    re.replace(model, "").into_owned()
}

/// Codex priority/fast service-tier multipliers are provider-specific and
/// intentionally not Cursor's `-fast` supplement multipliers. Unknown models
/// use the supplement's multiplier when one exists, else 2x. Kimi/Moonshot
/// slugs billed through a Codex router are not OpenAI-tiered — leave them
/// at 1× so they merge with the Kimi CLI's own (unmultiplied) rows. Same
/// for StepFun `step-*` slugs (bare or `stepfun/` prefixed): Step Plan
/// bills its own list prices, not OpenAI's fast tier.
fn codex_priority_multiplier(dated: &str, rate_model: &str) -> f64 {
    let lower = rate_model.to_ascii_lowercase();
    if lower.contains("kimi") || lower.contains("moonshot") || is_stepfun_model(rate_model) {
        return 1.0;
    }
    match dated {
        "gpt-5.5" | "gpt-5.5-pro" => 2.5,
        "gpt-5.4" | "gpt-5.4-pro" | "gpt-5.6-sol" | "gpt-5.6-terra" | "gpt-5.6-luna"
        | "gpt-6-astra" => 2.0,
        _ => {
            let m = probe_fast_multiplier(rate_model);
            if m == 1.0 { 2.0 } else { m }
        }
    }
}

/// OpenAI's published long-context rates (input, output, cache read $/MTok)
/// for Codex models — the whole request switches tiers above 272k prompt
/// tokens, not the 200k Anthropic uses.
fn codex_long_context(dated: &str) -> Option<(f64, f64, f64)> {
    match dated {
        "gpt-5.4" => Some((5.0, 22.5, 0.5)),
        "gpt-5.4-pro" | "gpt-5.5-pro" => Some((60.0, 270.0, 60.0)),
        "gpt-5.5" | "gpt-5.6-sol" => Some((10.0, 45.0, 1.0)),
        // 2026-07-31 price cut: terra/luna long-context dropped with the
        // base rates (terra used to share gpt-5.4's row).
        "gpt-5.6-terra" => Some((4.0, 18.0, 0.4)),
        "gpt-5.6-luna" => Some((0.4, 1.8, 0.04)),
        "gpt-6-astra" => Some((20.0, 75.0, 2.0)),
        "gpt-6.1-sol" | "gpt-6.2-sol" => Some((4.0, 15.0, 0.2)),
        "gpt-6.2-astra" | "gpt-6.3-astra" => Some((16.0, 60.0, 0.8)),
        _ => None,
    }
}

/// OpenAI publishes no cached-input discount for these Pro models: cached
/// input bills at the full input rate.
fn codex_no_cache_discount(dated: &str) -> bool {
    matches!(dated, "gpt-5.4-pro" | "gpt-5.5-pro")
}

/// Parse one Codex rollout line. Tracks the current model (turn_context),
/// the fast/priority service tier (thread_settings_applied — config.toml is
/// deliberately not consulted, toggling it must not reprice history), and a
/// child session's replay gate; normalizes each token_count into a delta
/// event.
fn codex_line(st: &mut CodexFileState, line: &str, data: &mut FileData) {
    if !(line.contains("token_count")
        || line.contains("turn_context")
        || line.contains("session_meta")
        || line.contains("task_started")
        || line.contains("thread_settings_applied"))
    {
        return;
    }
    let Ok(v) = serde_json::from_str::<Value>(line) else { return };

    // Only the file's own (first) session_meta counts — a child file replays
    // the parent's session_meta lines right after its own.
    if v.get("type").and_then(Value::as_str) == Some("session_meta") {
        if !st.saw_meta {
            st.saw_meta = true;
            if let Some(p) = v.get("payload") {
                if p.get("creator_account_id")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                {
                    st.chatgpt_session = true;
                }
                if codex_child_meta(p) {
                    st.gate = Some(match parse_ts(v.get("timestamp")) {
                        Some(ts) => CodexReplayGate::UntilStartedAt(ts.timestamp() as f64),
                        None => CodexReplayGate::SelfTimed,
                    });
                }
                if let Some(m) = p.get("model").and_then(Value::as_str) {
                    st.model = m.to_string();
                }
            }
        }
        return;
    }

    match v.pointer("/payload/type").and_then(Value::as_str) {
        Some("thread_settings_applied") => {
            let tier = v
                .pointer("/payload/thread_settings/service_tier")
                .or_else(|| v.pointer("/payload/service_tier"))
                .and_then(Value::as_str);
            if let Some(t) = tier {
                st.fast_tier = t == "fast" || t == "priority";
            }
            return;
        }
        Some("task_started") => {
            // The first live task_started ends a child's replayed history —
            // replayed ones carry the parent's original, older started_at.
            if let Some(gate) = &st.gate {
                if let Some(started) = v.pointer("/payload/started_at").and_then(Value::as_f64) {
                    let cleared = match gate {
                        CodexReplayGate::UntilStartedAt(t) => started >= *t,
                        CodexReplayGate::SelfTimed => parse_ts(v.get("timestamp"))
                            .is_some_and(|ts| started >= ts.timestamp() as f64),
                    };
                    if cleared {
                        st.gate = None;
                    }
                }
            }
            return;
        }
        Some("token_count") => {}
        _ => {
            // turn_context (or older shapes): update the session's model.
            if let Some(m) = v.pointer("/payload/model").and_then(Value::as_str) {
                st.model = m.to_string();
            }
            return;
        }
    }

    // token_count from here on. A model on the line itself wins.
    if let Some(m) = v
        .pointer("/payload/model")
        .and_then(Value::as_str)
        .or_else(|| v.pointer("/payload/info/model").and_then(Value::as_str))
    {
        st.model = m.to_string();
    }
    let Some(ts) = parse_ts(v.get("timestamp")) else { return };
    let totals = v.pointer("/payload/info/total_token_usage").map(codex_raw);

    // Replayed parent history: seed the delta baseline, never count it —
    // a large parent history takes several seconds to replay, which is why
    // this is a log marker and not a time window (the Mac's old one-second
    // window leaked replays and inflated spend ~20x).
    if st.gate.is_some() {
        if let Some(t) = totals {
            st.prev_totals = Some(t);
        }
        return;
    }
    // Unchanged cumulative totals mean a re-emitted stale snapshot, not new
    // usage — even when the line repeats a last_token_usage.
    if let (Some(t), Some(p)) = (&totals, &st.prev_totals) {
        if t == p {
            return;
        }
    }
    let usage = match v.pointer("/payload/info/last_token_usage") {
        Some(l) => codex_raw(l),
        None => match &totals {
            Some(t) => t.minus(st.prev_totals.as_ref()),
            None => return,
        },
    };
    if let Some(t) = totals {
        st.prev_totals = Some(t);
    }
    if !usage.any_tokens() {
        return;
    }

    let model = if st.model.is_empty() { "gpt-5".to_string() } else { st.model.clone() };
    let tokens = usage.total;

    // Codex speed is a provider tier, not Cursor's `-fast` price variant: a
    // `-fast` slug resolves through its unscaled base rates and the Codex
    // multiplier applies exactly once. A fast-only third-party slug with no
    // base entry keeps its already-scaled rate, no second multiplier.
    // Auto-review keeps its own name in the breakdown; only the dollar math
    // uses the dated GPT fallback (Mac parity with OpenUsage #1085).
    let rate_source = if model.eq_ignore_ascii_case("codex-auto-review") {
        auto_review_fallback(ts)
    } else {
        model.clone()
    };
    let (rate_model, alias_fast) = match rate_source.strip_suffix("-fast") {
        Some(base) if !base.is_empty() => (base.to_string(), true),
        _ => (rate_source.clone(), false),
    };
    let lower = rate_source.to_lowercase();
    // Date-stamped Codex names ("gpt-6-astra-2026-09-01") miss the exact
    // builtin. Strip the stamp before the price lookup so Astra (and any
    // later dated GPT) uses the baked card, not generic GPT-5 rates.
    // The breakdown still records the original `model` name.
    let dated = codex_dated_base(&rate_model.to_lowercase());
    let base_price = probe_lookup(&rate_model).or_else(|| {
        if !rate_model.eq_ignore_ascii_case(&dated) {
            probe_lookup(&dated)
        } else {
            None
        }
    });
    let price = base_price
        .or_else(|| if alias_fast { probe_lookup(&rate_source) } else { None })
        .or_else(|| {
            // The static gpt-5 table only for recognizably Codex-family
            // models; anything else is excluded.
            if lower.contains("gpt") || lower.contains("codex") {
                let (i, o, cr) = codex_price(&dated);
                Some(pricing::Price::flat(i, o, cr, i))
            } else {
                None
            }
        });
    let Some(mut p) = price else {
        note_unpriced(data, ts, &model, tokens);
        return;
    };
    let mut threshold = 200_000.0;
    if let Some((i, o, cr)) = p.codex_272k.or_else(|| codex_long_context(&dated)) {
        p.input_200k = Some(i);
        p.output_200k = Some(o);
        p.cache_read_200k = Some(cr);
        threshold = 272_000.0;
    }
    if codex_no_cache_discount(&dated) {
        p.cache_read = p.input;
        p.cache_read_200k = p.input_200k;
    }
    let is_fast = if alias_fast { base_price.is_some() } else { st.fast_tier };
    let mult = if is_fast { codex_priority_multiplier(&dated, &rate_model) } else { 1.0 };

    let cached = usage.cached.min(usage.input);
    let u = pricing::Usage {
        input: usage.input - cached,
        output: usage.output,
        cache_read: cached,
        cache_write_5m: 0.0,
        cache_write_1h: 0.0,
    };
    let cost = cost_for(&model, &p, &u, threshold, ts) * mult;
    // Free for ChatGPT sign-ins from 2026-10-06 07:13 UTC: a session that
    // recorded its ChatGPT login is $0 outright; one without the marker
    // keeps its price under a tagged key until the folder's login settles
    // it — the per-file cache stays auth-independent.
    let (key, cost) = if model.eq_ignore_ascii_case("codex-auto-review")
        && ts.timestamp() >= CODEX_AUTO_REVIEW_FREE_UNIX
    {
        if st.chatgpt_session {
            (model, 0.0)
        } else {
            (format!("codex-auto-review{AUTO_REVIEW_FREE_TAG}"), cost)
        }
    } else {
        (model, cost)
    };
    add_event(data, ts, &key, cost, tokens);
}

/// OpenAI made Auto-review free for ChatGPT sign-ins at 2026-10-06
/// 07:13 UTC ("does not draw usage from your plan"); API-key logins
/// still pay, and events before the cutoff keep their price. The tag
/// marks post-cutoff events inside a file's FileData until
/// settle_auto_review applies the source folder's login type.
const CODEX_AUTO_REVIEW_FREE_UNIX: i64 = 1_791_270_780;
const AUTO_REVIEW_FREE_TAG: &str = "\u{1}chatgpt-free";

/// Fold tagged post-cutoff auto-review entries back into the plain
/// `codex-auto-review` key, zeroing their cost for ChatGPT-login
/// sources and keeping it for API-key ones. Tokens are kept either way.
fn settle_auto_review(data: &mut FileData, chatgpt: bool) {
    let tagged = format!("codex-auto-review{AUTO_REVIEW_FREE_TAG}");
    let plain = "codex-auto-review";
    let has = |k: &String| k == &tagged;
    if !data.days.keys().any(|(_, m)| has(m)) && !data.hours.keys().any(|(_, m)| has(m)) {
        return;
    }
    let cost_of = |(cost, tokens): (f64, f64)| (if chatgpt { 0.0 } else { cost }, tokens);
    let tagged_days: Vec<i32> = data
        .days
        .keys()
        .filter(|(_, m)| has(m))
        .map(|(d, _)| *d)
        .collect();
    for day in tagged_days {
        let Some(v) = data.days.remove(&(day, tagged.clone())) else { continue };
        let e = data.days.entry((day, plain.to_string())).or_insert((0.0, 0.0));
        let (c, t) = cost_of(v);
        e.0 += c;
        e.1 += t;
    }
    let tagged_hours: Vec<i64> = data
        .hours
        .keys()
        .filter(|(_, m)| has(m))
        .map(|(h, _)| *h)
        .collect();
    for hour in tagged_hours {
        let Some(v) = data.hours.remove(&(hour, tagged.clone())) else { continue };
        let e = data.hours.entry((hour, plain.to_string())).or_insert((0.0, 0.0));
        let (c, t) = cost_of(v);
        e.0 += c;
        e.1 += t;
    }
    if data.models.remove(&tagged) {
        data.models.insert(plain.to_string());
    }
}

/// `codex-auto-review` release timeline (newest first), from ccusage's
/// embedded snapshot: a line dated on/after a release prices as that model.
fn auto_review_fallback_date(date: &str) -> &'static str {
    if date.len() != 10
        || !date.as_bytes().iter().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                *b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
    {
        return "gpt-5";
    }
    const FALLBACKS: &[(&str, &str)] = &[
        ("2026-04-23", "gpt-5.5"),
        ("2026-03-05", "gpt-5.4"),
        ("2026-02-05", "gpt-5.3-codex"),
        ("2025-12-11", "gpt-5.2-codex"),
        ("2025-11-13", "gpt-5.1-codex"),
        ("2025-09-15", "gpt-5-codex"),
        ("2025-08-07", "gpt-5"),
    ];
    FALLBACKS
        .iter()
        .find(|(released, _)| date >= *released)
        .map(|(_, model)| *model)
        .unwrap_or("gpt-5")
}

fn auto_review_fallback(ts: DateTime<Utc>) -> String {
    auto_review_fallback_date(&ts.format("%Y-%m-%d").to_string()).to_string()
}

/// Codex rollout files log a token_count event per turn; the model rides in
/// the surrounding turn_context/session_meta lines. Child sessions (subagent
/// spawns and forks) replay the parent's entire history at spawn — those
/// lines are skipped via a replay gate (see `codex_line`).
/// Session logs of one Codex home. An archived session is often a
/// byte-for-byte copy of one still in sessions/ — count each relative path
/// once, sessions/ winning.
fn codex_session_files(home: &Path) -> Vec<PathBuf> {
    let sessions_root = home.join("sessions");
    let archived_root = home.join("archived_sessions");
    let mut files = Vec::new();
    walk_jsonl(&sessions_root, &mut files, true);
    let live_rel: HashSet<PathBuf> = files
        .iter()
        .filter_map(|f| f.strip_prefix(&sessions_root).ok().map(Path::to_path_buf))
        .collect();
    let mut archived = Vec::new();
    walk_jsonl(&archived_root, &mut archived, true);
    files.extend(archived.into_iter().filter(|f| {
        f.strip_prefix(&archived_root)
            .map(|rel| !live_rel.contains(rel))
            .unwrap_or(true)
    }));
    files
}

fn parse_codex_chunk(
    reader: &mut impl BufRead,
    state: &mut CodexFileState,
    data: &mut FileData,
    from: u64,
    size: u64,
    budget: &mut u64,
) -> (bool, u64) {
    if *budget < size - from {
        note_scan_gap();
    }
    let mut discard = state.discard_to_newline;
    let result = parse_log_chunk(
        reader, &mut |line, data| codex_line(state, line, data),
        &mut discard, data, from, size, budget,
    );
    state.discard_to_newline = discard;
    result
}

/// Retry a split record from its start. For an overlong record make
/// progress across budgets without interpreting the suffix as a new row.
fn parse_log_chunk(
    reader: &mut impl BufRead,
    parse: &mut dyn FnMut(&str, &mut FileData),
    discard_to_newline: &mut bool,
    data: &mut FileData,
    from: u64,
    size: u64,
    budget: &mut u64,
) -> (bool, u64) {
    let end = from + (*budget).min(size - from);
    let mut limited = reader.take(end - from);
    let mut pos = from;
    if *discard_to_newline {
        let Ok((n, found)) = skip_line_rest(&mut limited) else {
            *budget -= end - limited.limit() - from;
            return (false, from);
        };
        pos += n;
        *discard_to_newline = !found;
    }
    let (ok, complete) = parse_jsonl_reader(
        &mut limited,
        parse,
        data,
        pos,
        (end < size).then_some(end),
    );
    let consumed = end - limited.limit();
    *budget -= consumed - from;
    if consumed < end {
        // The file shrank while open. Don't pair an old prefix with a
        // checkpoint/fingerprint from the replacement.
        return (false, from);
    }
    if consumed - complete > MAX_LINE_BYTES as u64 {
        *discard_to_newline = true;
        return (ok, consumed);
    }
    (ok, complete)
}

/// `api_key_roots` are the source dirs signed in with a raw API key:
/// auto-review events that carry no ChatGPT-login evidence settle by the
/// folder they were read from — priced there, free elsewhere.
fn codex_scan_files_bounded(files: &[PathBuf], api_key_roots: &[PathBuf], budget: &mut u64) -> FileData {
    let mut all = FileData::default();
    for file in files {
        let chatgpt = !api_key_roots.iter().any(|r| file.starts_with(r));
        let mut data = file_days_inner(file, LogParser::Codex { budget });
        settle_auto_review(&mut data, chatgpt);
        merge_data(&mut all, data);
    }
    all
}

/// Which card an Orca account home's sessions belong to: the default card
/// when its login is the default account, the matching extra card
/// otherwise, and no card at all for an identity Pane can't name — those
/// sessions stay unread rather than guessed at. Identity is read from the
/// home's auth.json only; the credential never enters a token path.
/// `extra_accounts` carries FULL account ids — matching on the truncated
/// codex@<hash8> card ids would let two logins sharing a prefix collide.
fn orca_account_card(
    dir: &Path,
    default_id: Option<&str>,
    extra_accounts: &[String],
) -> Option<usize> {
    let id = providers::codex::home_account_id(dir)?;
    if Some(id.as_str()) == default_id {
        return Some(0);
    }
    extra_accounts.iter().position(|e| *e == id).map(|i| i + 1)
}

/// The runtime home mirrors the *system* login (`~/.codex`), so it gets
/// the same identity routing as account homes. Only when its auth.json
/// can't be read or names no known login may it fall back to the default
/// card — and only when CODEX_HOME is unset, i.e. card 0 really IS
/// `~/.codex`. With CODEX_HOME set, an unidentifiable runtime home is
/// skipped rather than credited to a different account's card.
fn orca_runtime_card(
    dir: &Path,
    default_id: Option<&str>,
    extra_accounts: &[String],
    default_is_system: bool,
) -> Option<usize> {
    orca_account_card(dir, default_id, extra_accounts).or(default_is_system.then_some(0))
}

/// One scan root feeding the Codex spend plan.
enum CodexSource {
    /// A full Codex home: sessions/ + archived_sessions/ deduped by
    /// relative path, the original rule.
    Home(PathBuf),
    /// A bare sessions tree synced from another machine — only rollout-*
    /// names count, so a copied auth.json or stray .jsonl in the folder
    /// never enters the scan.
    SessionsTree(PathBuf),
}

impl CodexSource {
    fn dir(&self) -> &Path {
        match self {
            CodexSource::Home(d) | CodexSource::SessionsTree(d) => d,
        }
    }

    fn files(&self) -> Vec<PathBuf> {
        match self {
            CodexSource::Home(home) => codex_session_files(home),
            CodexSource::SessionsTree(dir) => {
                let mut out = Vec::new();
                walk_jsonl(dir, &mut out, true);
                out.retain(|f| is_codex_rollout(f));
                out
            }
        }
    }
}

/// The "Codex session folders" the user added in Settings — copies of
/// other machines' `~/.codex` (or just their sessions tree), synced by
/// OneDrive/Syncthing/scp. Absolute dirs only, deduped, capped at 10.
fn codex_extra_dirs() -> Vec<PathBuf> {
    providers::config_value("codexExtraDirs")
        .map(|raw| codex_extra_dirs_from(&raw))
        .unwrap_or_default()
}

fn codex_extra_dirs_from(raw: &Value) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let Some(dirs) = raw.as_array() else {
        return out;
    };
    for v in dirs {
        let Some(s) = v.as_str().map(str::trim) else { continue };
        let dir = PathBuf::from(s);
        if s.is_empty() || !dir.is_absolute() || !dir.is_dir() || out.contains(&dir) {
            continue;
        }
        out.push(dir);
        if out.len() >= 10 {
            break;
        }
    }
    out
}

/// An extra folder holding sessions/ or archived_sessions/ is a copied
/// Codex home; anything else is treated as a bare sessions tree.
fn codex_extra_dir_source(dir: PathBuf) -> CodexSource {
    if dir.join("sessions").is_dir() || dir.join("archived_sessions").is_dir() {
        CodexSource::Home(dir)
    } else {
        CodexSource::SessionsTree(dir)
    }
}

/// Which card an extra folder's sessions join: a home-form folder keeps
/// its login's card when its auth.json names a known account; everything
/// else (sessions-tree form, no auth.json, unknown account) lands on the
/// default card — these folders never become cards of their own.
fn extra_dir_card(source: &CodexSource, default_id: Option<&str>, extra_ids: &[String]) -> usize {
    match source {
        CodexSource::Home(home) => {
            orca_account_card(home, default_id, extra_ids).unwrap_or(0)
        }
        CodexSource::SessionsTree(_) => 0,
    }
}

/// Every (card index, source) pair in global dedup-priority order: the
/// default home, each discovered extra account in discovery order, then
/// Orca's runtime home and its account homes, then the user's extra
/// folders. Card 0 is the default.
fn codex_homes_plan() -> (Vec<(String, String)>, Vec<(usize, CodexSource)>) {
    let default = providers::codex::default_home();
    let extras = providers::codex::discover_extra_accounts();
    let mut cards: Vec<(String, String)> = vec![("codex".into(), "Codex".into())];
    cards.extend(extras.iter().map(|a| (a.id.clone(), a.name.clone())));
    let mut homes: Vec<(usize, CodexSource)> = vec![(0, CodexSource::Home(default))];
    homes.extend(
        extras
            .iter()
            .enumerate()
            .map(|(i, a)| (i + 1, CodexSource::Home(a.dir.clone()))),
    );
    let default_id = providers::codex::default_identity();
    let extra_accounts: Vec<String> =
        extras.iter().map(|a| a.account_id.clone()).collect();
    // The runtime home mirrors the system login; when CODEX_HOME points
    // elsewhere, card 0 is not ~/.codex and can't be its fallback.
    let default_is_system = std::env::var_os("CODEX_HOME").is_none();
    for orca in providers::codex::orca_codex_homes() {
        let card = match orca.kind {
            providers::codex::OrcaKind::Runtime => {
                let card = orca_runtime_card(
                    &orca.dir,
                    default_id.as_deref(),
                    &extra_accounts,
                    default_is_system,
                );
                if card.is_none() {
                    eprintln!(
                        "[pane] spend: Orca runtime home {} has an identity no card matches — skipped",
                        orca.dir.display()
                    );
                }
                card
            }
            providers::codex::OrcaKind::Account => {
                let card =
                    orca_account_card(&orca.dir, default_id.as_deref(), &extra_accounts);
                if card.is_none() {
                    eprintln!(
                        "[pane] spend: Orca Codex home {} has an identity no card matches — skipped",
                        orca.dir.display()
                    );
                }
                card
            }
        };
        if let Some(c) = card {
            homes.push((c, CodexSource::Home(orca.dir)));
        }
    }
    for dir in codex_extra_dirs() {
        let source = codex_extra_dir_source(dir);
        let card = extra_dir_card(&source, default_id.as_deref(), &extra_accounts);
        homes.push((card, source));
    }
    (cards, homes)
}

/// The files each card scans. Two dedups apply globally across every
/// source: canonical dir paths (CODEX_HOME may itself point at one of the
/// other scanned dirs, e.g. Orca's runtime home or a synced folder), then
/// session file names — Orca mirrors rollouts between homes and synced
/// copies may overlap too, so `rollout-<ts>-<uuid>.jsonl` can exist in
/// several; the largest copy wins (a copy may have been resumed further)
/// with earlier sources winning ties.
fn codex_files_plan(card_count: usize, sources: Vec<(usize, CodexSource)>) -> Vec<Vec<PathBuf>> {
    let mut seen_dirs: HashSet<PathBuf> = HashSet::new();
    let sources: Vec<(usize, CodexSource)> = sources
        .into_iter()
        .filter(|(_, src)| {
            let key = fs::canonicalize(src.dir()).unwrap_or_else(|_| src.dir().to_path_buf());
            seen_dirs.insert(key)
        })
        .collect();
    // session key -> (rank, size, path, card)
    let mut winners: HashMap<std::ffi::OsString, (usize, u64, PathBuf, usize)> = HashMap::new();
    for (rank, (card, src)) in sources.iter().enumerate() {
        for file in src.files() {
            let Some(name) = file.file_name().map(|n| n.to_os_string()) else {
                continue;
            };
            let key = session_dedup_key(&name);
            let size = fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
            match winners.get(&key) {
                Some((_, have, _, _)) if *have >= size => {}
                _ => {
                    winners.insert(key, (rank, size, file, *card));
                }
            }
        }
    }
    let mut per_card: Vec<Vec<PathBuf>> = (0..card_count).map(|_| Vec::new()).collect();
    for (_, _, file, card) in winners.into_values() {
        if card < card_count {
            per_card[card].push(file);
        }
    }
    for files in &mut per_card {
        files.sort();
    }
    per_card
}

/// The identity one session is deduped on across homes: the 8-4-4-12
/// uuid in its file name. Synced copies keep the uuid but pick up
/// conflict suffixes — Syncthing's `.sync-conflict-20261005-123456-ABCDEFG`,
/// OneDrive's `-DESKTOP-X`, `… (1)` — so the name alone can't identify
/// them. The last uuid-shaped window wins (conflict tails come after the
/// real uuid); names without one fall back to themselves.
fn session_dedup_key(name: &std::ffi::OsStr) -> std::ffi::OsString {
    let s = name.to_string_lossy();
    uuid_in_name(&s)
        .map(std::ffi::OsString::from)
        .unwrap_or_else(|| name.to_os_string())
}

/// The rightmost `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx` group in a file
/// name, if any.
fn uuid_in_name(name: &str) -> Option<&str> {
    const DASHES: [usize; 4] = [8, 13, 18, 23];
    let b = name.as_bytes();
    for end in (36..=b.len()).rev() {
        let start = end - 36;
        if !name.is_char_boundary(start) {
            continue;
        }
        let w = &b[start..end];
        if DASHES.iter().all(|&i| w[i] == b'-')
            && w.iter()
                .enumerate()
                .all(|(i, &c)| DASHES.contains(&i) || c.is_ascii_hexdigit())
        {
            return Some(&name[start..end]);
        }
    }
    None
}

/// Codex spend: card 0 is the default account, then each discovered extra
/// account (each keeps its own sessions/ logs). Orca-managed homes fold
/// into the card their login matches. Every model used in the app stays
/// on its own card — Kimi OAuth / Moonshot turns routed through Codex
/// and step-* slugs count here, priced by the route that served them.
fn codex(mut extra: FileData) -> (ProviderSpend, Vec<ProviderSpend>) {
    let (cards, homes) = codex_homes_plan();
    let mut spends = Vec::with_capacity(cards.len());
    // Sources signed in with a raw API key don't get ChatGPT offers.
    // A bare synced tree has no login of its own — it always joins card
    // 0, so it follows the default home's auth mode.
    let default_api_key =
        providers::codex::home_uses_api_key(&providers::codex::default_home());
    let mut api_key_roots: Vec<PathBuf> = Vec::new();
    for (_, src) in &homes {
        match src {
            CodexSource::Home(dir) if providers::codex::home_uses_api_key(dir) => {
                api_key_roots.push(dir.clone());
            }
            CodexSource::SessionsTree(dir) if default_api_key => {
                api_key_roots.push(dir.clone());
            }
            _ => {}
        }
    }
    let per_card = codex_files_plan(cards.len(), homes);
    let mut budget = CODEX_BACKFILL_BYTES;
    for (i, (id, name)) in cards.iter().enumerate() {
        let mut data = codex_scan_files_bounded(&per_card[i], &api_key_roots, &mut budget);
        if i == 0 {
            // Pi sessions that drove a Codex account (from the pi scan).
            merge_data(&mut data, std::mem::take(&mut extra));
        }
        // Every model used in the app stays on the app's own card —
        // kimi-oauth/routers and step-* rows count here, priced as logged.
        spends.push(build_spend(id.clone(), name.clone(), data));
    }
    let default = spends.remove(0);
    (default, spends)
}

// ---------------------------------------------------------------------------
// Pi coding agent — folded into the cards of the accounts it drives
// ---------------------------------------------------------------------------

/// Shared pi-family session-dir resolution: an explicit `*_SESSION_DIR`
/// wins, else `*_DIR/sessions` (the config-dir override), else the
/// per-tool default under home. Empty/whitespace env values count as
/// unset — pi and Step Code document the same convention.
fn sessions_dir_of(
    session_env: Option<&str>,
    agent_env: Option<&str>,
    home: &Path,
    default_tail: &[&str],
) -> PathBuf {
    if let Some(dir) = session_env.map(str::trim).filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(dir) = agent_env.map(str::trim).filter(|d| !d.is_empty()) {
        return PathBuf::from(dir).join("sessions");
    }
    default_tail.iter().fold(home.to_path_buf(), |p, seg| p.join(seg))
}

/// Where pi keeps session logs, mirroring pi's own resolution:
/// `PI_CODING_AGENT_SESSION_DIR`, else `PI_CODING_AGENT_DIR/sessions`,
/// else the default `~/.pi/agent/sessions`.
fn pi_sessions_dir() -> PathBuf {
    sessions_dir_of(
        std::env::var("PI_CODING_AGENT_SESSION_DIR").ok().as_deref(),
        std::env::var("PI_CODING_AGENT_DIR").ok().as_deref(),
        &dirs::home_dir().unwrap_or_default(),
        &[".pi", "agent", "sessions"],
    )
}

/// Step Code, StepFun's official coding CLI, is a pi fork writing the
/// same v3 session format: `STEP_CODING_AGENT_SESSION_DIR`, else
/// `STEP_CODING_AGENT_DIR/sessions`, else `~/.stepcode/agent/sessions`.
fn stepcode_sessions_dir() -> PathBuf {
    sessions_dir_of(
        std::env::var("STEP_CODING_AGENT_SESSION_DIR").ok().as_deref(),
        std::env::var("STEP_CODING_AGENT_DIR").ok().as_deref(),
        &dirs::home_dir().unwrap_or_default(),
        &[".stepcode", "agent", "sessions"],
    )
}

/// oh-my-pi's sessions root — same v3 format as pi, under
/// `~/.omp/agent/sessions`.
fn omp_sessions_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_default()
        .join(".omp")
        .join("agent")
        .join("sessions")
}

/// Dedupe by canonical identity, not spelling: two env spellings that
/// resolve to the same directory (`a` vs `a/.`, `a/../a`, a symlink)
/// would otherwise scan the same files twice. A dir that doesn't exist
/// can't canonicalize and falls back to its spelling — fine, there's
/// nothing to double-count. The original path is kept for scanning.
fn push_unique(out: &mut Vec<PathBuf>, dir: PathBuf) {
    let key = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
    let seen = out.iter().any(|existing| {
        std::fs::canonicalize(existing).unwrap_or_else(|_| existing.clone()) == key
    });
    if !seen {
        out.push(dir);
    }
}

/// The per-file cache stores ONE FileData per path, but a pi file can
/// hold usage billed to several routes — so models are stored tagged
/// ("claude␁<model>") and untagged by take_tagged() at fold time. The
/// tag marks the actual **billing route** (which also scopes pricing),
/// not the destination card — pi_fold decides where each tag lands, and
/// Step Code files fold every tag onto the StepFun card.
const PI_SEP: char = '\u{1}';

/// The billing-route tags pi_line assigns. `stepfun-step-plan`/
/// `stepfun-ai-step-plan` name the plan route itself → `step-plan`;
/// other `step`/`stepfun*` providers are vendor or PAYG routes →
/// `stepfun`; `step-model` is only the model-name fallback (a `step-*`
/// slug on an unrecognized provider — counted on the StepFun card,
/// never in the Step Plan estimate); `other` keeps unknown routes
/// bounded instead of dropping them in the cache (generic pi drops
/// them at fold; Step Code folds them into StepFun). Only `step-plan`
/// feeds the Plan Credits estimate.
const PI_TAGS: [&str; 8] = [
    "claude",
    "codex",
    "aihubmix",
    "minimax",
    "stepfun",
    "step-plan",
    "step-model",
    "other",
];

/// One pi session-log line → spend event. Only assistant "message" lines
/// carry usage; pi's `provider` field is the billing route, tagged on
/// the model so take_tagged can route it later: `anthropic`/
/// `claude-agent-sdk` → `claude`, `openai-codex` → `codex`, `aihubmix` →
/// `aihubmix`, the two `stepfun*-step-plan` ids → `step-plan` (the plan
/// route itself — the only tag the Credits estimate reads), `step` →
/// `stepfun` (Step Code's provider name), any other `stepfun*` provider
/// (omp calls its CN endpoint `stepfun-cn`; `stepfun`/`stepfun-ai` are
/// PAYG routes) → `stepfun`, a `step-*` model on an unrecognized
/// provider → `step-model`, everything else → `other`. Pi records an
/// authoritative
/// per-message usage.cost.total like OpenCode: a carried cost > 0 wins,
/// a $0 cost (omp/subscription usage that isn't imputed) prices through
/// the catalog. Duplicate message ids within a file (forked-session
/// replays) keep the first occurrence.
fn pi_line(seen: &mut HashSet<String>, line: &str, data: &mut FileData) {
    if !line.contains("\"usage\"") {
        return;
    }
    let Ok(v) = serde_json::from_str::<Value>(line) else { return };
    if v.get("type").and_then(Value::as_str) != Some("message") {
        return;
    }
    let Some(ts) = parse_ts(v.get("timestamp")) else { return };
    let Some(msg) = v.get("message") else { return };
    if msg.get("role").and_then(Value::as_str) != Some("assistant") {
        return;
    }
    let provider = msg.get("provider").and_then(Value::as_str).unwrap_or("");
    let model = msg
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .unwrap_or("unknown");
    let card = match provider {
        "anthropic" | "claude-agent-sdk" => "claude",
        "openai-codex" => "codex",
        "aihubmix" => "aihubmix",
        // MiniMax's own API (any `minimax*` provider) → the MiniMax card.
        p if p.to_lowercase().starts_with("minimax") => "minimax",
        p if explicit_step_plan(p) => "step-plan",
        "step" => "stepfun",
        p if p.to_lowercase().starts_with("stepfun") => "stepfun",
        // The model-name fallback keeps generic pi rows compatible, but
        // it is only a guess — kept on its own tag so it lands on the
        // StepFun card without ever counting as identified plan usage.
        _ if is_stepfun_model(model) => "step-model",
        _ => "other",
    };
    if let Some(id) = v.get("id").and_then(Value::as_str) {
        if !seen.insert(id.to_string()) {
            return;
        }
    }
    let Some(usage) = msg.get("usage") else { return };
    let num = |k: &str| usage.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let (input, output, cache_read) = (num("input"), num("output"), num("cacheRead"));
    let cache_write = num("cacheWrite");
    let cache_write_1h = num("cacheWrite1h").min(cache_write);
    let reported = num("totalTokens");
    let tokens =
        if reported > 0.0 { reported } else { input + output + cache_read + cache_write };
    let carried = usage.get("cost").and_then(|c| c.get("total")).and_then(Value::as_f64);
    // A row earns its place with either signal: dollars pi recorded or
    // tokens to price — same rule as the minimax/hermes scanners. Only a
    // row with neither is noise.
    if tokens <= 0.0 && carried.unwrap_or(0.0) <= 0.0 {
        return;
    }
    let tagged = format!("{card}{PI_SEP}{model}");
    if let Some(c) = carried.filter(|c| *c > 0.0) {
        add_event(data, ts, &tagged, c, tokens);
        return;
    }
    // AIHubMix bills Gemini 4 Argon at its own $4/$20 card, never the
    // dated Google intro rate — scope the lookup so the routes don't mix.
    let scoped_slug = (card == "aihubmix").then(|| pricing::aihubmix_gateway_slug(model));
    let lookup_slug = scoped_slug.as_deref().unwrap_or(model);
    let cost_model = scoped_slug.as_deref().unwrap_or(&tagged);
    // An AIHubMix row no source knows prices on the gateway's own card.
    let priced = probe_lookup(lookup_slug)
        .map(|p| (cost_model.to_string(), p))
        .or_else(|| (card == "aihubmix").then(|| probe_aihubmix_catalog(model)).flatten());
    match priced {
        Some((cost_model, p)) => {
            let cost_model = cost_model.as_str();
            let u = pricing::Usage {
                input,
                output,
                cache_read,
                cache_write_5m: (cache_write - cache_write_1h).max(0.0),
                cache_write_1h,
            };
            add_event(data, ts, &tagged, cost_for(cost_model, &p, &u, 200_000.0, ts), tokens);
        }
        None => note_unpriced(data, ts, &tagged, tokens),
    }
}

/// Extract (and untag) every entry destined for `card` from a tagged scan.
fn take_tagged(data: &mut FileData, card: &str) -> FileData {
    let prefix = format!("{card}{PI_SEP}");
    let mut out = FileData::default();
    let day_keys: Vec<_> =
        data.days.keys().filter(|(_, m)| m.starts_with(&prefix)).cloned().collect();
    for key in day_keys {
        if let Some(v) = data.days.remove(&key) {
            out.days.insert((key.0, key.1[prefix.len()..].to_string()), v);
        }
    }
    let hour_keys: Vec<_> = data
        .hours
        .keys()
        .filter(|(_, m)| m.starts_with(&prefix))
        .cloned()
        .collect();
    for key in hour_keys {
        if let Some(v) = data.hours.remove(&key) {
            out.hours.insert((key.0, key.1[prefix.len()..].to_string()), v);
        }
    }
    let unpriced: Vec<String> =
        data.unpriced.keys().filter(|m| m.starts_with(&prefix)).cloned().collect();
    for m in unpriced {
        if let Some(c) = data.unpriced.remove(&m) {
            out.unpriced.insert(m[prefix.len()..].to_string(), c);
        }
    }
    out
}

/// One pi-format session file → tagged FileData. The replay/append
/// checkpoints are shared across all pi-family roots — a file is parsed
/// once per change no matter which pool it lands in.
fn pi_file(file: &Path) -> FileData {
    if cache_unchanged(file) {
        return file_days(file, &mut |_, _| {});
    }
    let tail = will_resume_tail(file);
    let mut seen = if tail { load_pi_seen(file) } else { HashSet::new() };
    let data = if tail && !seen.is_empty() {
        file_days(file, &mut |line, data| pi_line(&mut seen, line, data))
    } else if tail {
        file_days_stateful(file, &mut |line, data| pi_line(&mut seen, line, data))
    } else {
        file_days(file, &mut |line, data| pi_line(&mut seen, line, data))
    };
    store_pi_seen(file, seen);
    data
}

/// Pi is a bring-your-own-account agent, so its usage belongs on the card
/// of the account it drove rather than a card of its own — a Claude sub
/// used inside pi lands on the Claude card, Codex likewise (the fold
/// upstream OpenUsage ships). oh-my-pi ("omp") writes the same format
/// under `~/.omp/agent/sessions`. Step Code is the StepFun host app:
/// every route its sessions drove stays on the StepFun card — the host's
/// own usage — while ordinary pi rows join the card their billing route
/// names.
fn pi(route_minimax: bool) -> (FileData, FileData, FileData, FileData, FileData, f64) {
    let step_root = stepcode_sessions_dir();
    let step_canon = std::fs::canonicalize(&step_root).unwrap_or_else(|_| step_root.clone());
    let mut dirs: Vec<PathBuf> = Vec::new();
    // Step Code first: a file reachable from its canonical root is Step
    // Code's even when an env override points a generic root at the same
    // tree — overlapping root/file identities dedupe once and the Step
    // Code fold wins.
    for dir in [step_root, pi_sessions_dir(), omp_sessions_dir()] {
        push_unique(&mut dirs, dir);
    }
    let mut step_code = FileData::default();
    let mut generic = FileData::default();
    let mut seen_files: HashSet<PathBuf> = HashSet::new();
    for root in dirs {
        let is_step =
            std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone()) == step_canon;
        let mut files = Vec::new();
        recent_jsonl_files(&root, &mut files);
        for file in files {
            let canon = std::fs::canonicalize(&file).unwrap_or_else(|_| file.clone());
            if !seen_files.insert(canon) {
                continue;
            }
            merge_data(if is_step { &mut step_code } else { &mut generic }, pi_file(&file));
        }
    }
    pi_fold(step_code, generic, route_minimax)
}

/// Fold the two tagged pools into per-card FileData plus the Step Plan
/// month estimate. Step Code merges EVERY tag into StepFun once — the
/// host app's own usage; generic pi joins each mapped tag to its card
/// (claude/codex/aihubmix/stepfun/step-plan/step-model) and drops
/// `other` — generic pi has no card for unknown routes. Both `stepfun`
/// and `step-plan` display on the StepFun card, but only `step-plan`
/// (a provider that names the plan route itself) counts toward the
/// estimate; PAYG `stepfun*` routes, the `step-model` fallback and
/// foreign routes stay out of it.
fn pi_fold(
    mut step_code: FileData,
    mut generic: FileData,
    route_minimax: bool,
) -> (FileData, FileData, FileData, FileData, FileData, f64) {
    let mut stepfun = FileData::default();
    let mut plan_usd = 0.0;
    // MiniMax's own API counts on the MiniMax card from either pool —
    // taken before Step Code folds its remaining tags into StepFun.
    // With the MiniMax card off they are treated like any unknown route:
    // Step Code's fold into StepFun below, generic pi's are dropped.
    let mut minimax = FileData::default();
    if route_minimax {
        minimax = take_tagged(&mut step_code, "minimax");
        merge_data(&mut minimax, take_tagged(&mut generic, "minimax"));
    }
    for tag in PI_TAGS {
        let part = take_tagged(&mut step_code, tag);
        if tag == "step-plan" {
            plan_usd += month_cost_of(&part);
        }
        merge_data(&mut stepfun, part);
    }
    let claude = take_tagged(&mut generic, "claude");
    let codex = take_tagged(&mut generic, "codex");
    let aihubmix = take_tagged(&mut generic, "aihubmix");
    for tag in ["stepfun", "step-plan", "step-model"] {
        let part = take_tagged(&mut generic, tag);
        if tag == "step-plan" {
            plan_usd += month_cost_of(&part);
        }
        merge_data(&mut stepfun, part);
    }
    (claude, codex, aihubmix, stepfun, minimax, plan_usd)
}

/// Each CLI home has one unified log. A launcher can set GROK_HOME just
/// for its child process, so Pane's own environment isn't enough.
fn grok() -> ProviderSpend {
    let home = dirs::home_dir();
    let explicit = std::env::var_os("GROK_HOME").filter(|p| !p.is_empty()).map(PathBuf::from);
    build_spend("grok", "Grok", grok_profiles(home.as_deref(), explicit))
}

fn grok_profiles(home: Option<&Path>, explicit: Option<PathBuf>) -> FileData {
    let mut discovered = Vec::new();
    if let Some(home) = home {
        let default = home.join(".grok");
        discovered.push(default.clone());
        // Resolve the fixed log path through junctions without walking
        // their contents. Physical file identity below handles aliases.
        if let Ok(entries) = fs::read_dir(home) {
            for entry in entries.flatten() {
                if entry.file_name().to_string_lossy().to_ascii_lowercase().starts_with(".grok-")
                    && entry.path().join("logs/unified.jsonl").is_file()
                {
                    discovered.push(entry.path());
                }
            }
        }
        // Prefer the owning config over an earlier-sorting profile that
        // redirects just its logs. A whole-profile junction keeps its config.
        discovered.sort_by_cached_key(|root| {
            let redirected = root.join("logs").is_symlink()
                || root.join("logs/unified.jsonl").is_symlink();
            (redirected, root != &default, root.clone())
        });
    }

    let mut seen = HashSet::new();
    let mut all = FileData::default();
    let mut budget = GROK_BACKFILL_BYTES;
    for root in explicit.into_iter().chain(discovered) {
        let path = root.join("logs").join("unified.jsonl");
        // Keep the handles until the scan finishes. Explicit roots take
        // precedence when two paths point to the same physical log.
        let handle = match same_file::Handle::from_path(&path) {
            Ok(h) => h,
            Err(e) => {
                gap_unless_notfound(&e);
                continue;
            }
        };
        if seen.insert(handle) {
            let aliases = grok_aliases(&root.join("config.toml"));
            // Fingerprint just the sorted alias pairs, not the config.
            let mut hash = DefaultHasher::new();
            aliases.hash(&mut hash);
            let parser = LogParser::Grok { aliases: &aliases, stamp: hash.finish(), budget: &mut budget };
            merge_data(&mut all, file_days_inner(&path, parser));
        }
    }
    all
}

type GrokAliases = BTreeMap<String, String>;

fn grok_aliases(path: &Path) -> GrokAliases {
    // Only [model.<picker id>].model identifies the model sent upstream.
    // Never print config/parse errors or persist credentials or endpoints.
    let mut aliases = GrokAliases::new();
    // A managed dotfile can be a symlink. Resolve only the alias config;
    // the shared reader still rejects non-files and bounds the target.
    let Ok(target) = fs::canonicalize(path) else { return aliases };
    let Ok(text) = providers::read_small_text(&target, 512 * 1024, "Grok config") else { return aliases };
    let Ok(doc) = toml::from_str::<toml::Value>(text.trim_start_matches('\u{feff}')) else { return aliases };
    let Some(models) = doc.get("model").and_then(toml::Value::as_table) else { return aliases };
    for (alias, entry) in models {
        if let Some(id) = entry.get("model").and_then(toml::Value::as_str).map(str::trim) {
            if !id.is_empty() && id != alias && id.len() <= MAX_MODEL_KEY && alias.len() <= MAX_MODEL_KEY {
                aliases.insert(alias.clone(), id.to_string());
            }
        }
    }
    aliases
}

/// Token rows carry no model ID; the CLI reports model changes per PID.
fn grok_line(state: &mut GrokFileState, aliases: &GrokAliases, line: &str, data: &mut FileData) {
            if !line.contains("inference_done") && !line.contains("model") {
                return;
            }
            let Ok(v) = serde_json::from_str::<Value>(line) else { return };
            let Some(msg) = v.get("msg").and_then(Value::as_str) else { return };
            let ctx = v.get("ctx").cloned().unwrap_or(Value::Null);
            let pid = v.get("pid").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok());
            let model_field = match msg {
                "model changed" => ctx.get("model"),
                "model catalog: notifying clients" => ctx.get("current_model_id"),
                "backend_search: model switch" => ctx
                    .get("model")
                    .or_else(|| ctx.get("current_model_id"))
                    .or_else(|| ctx.get("model_id")),
                "subagent model resolved" => ctx.get("model_id").or_else(|| ctx.get("model")),
                _ => None,
            };
            if let Some(m) = model_field.and_then(Value::as_str) {
                let m = m.trim();
                if !m.is_empty() {
                    if let Some(pid) = pid {
                        let model = aliases.get(m).map(String::as_str).unwrap_or(m);
                        state.select(pid, model);
                    }
                }
                return;
            }
            if msg != "shell.turn.inference_done" {
                return;
            }
            let num = |k: &str| ctx.get(k).and_then(Value::as_f64);
            let Some(prompt) = num("prompt_tokens") else { return };
            let Some(ts) = parse_ts(v.get("ts")) else { return };
            let output = num("completion_tokens").unwrap_or(0.0) + num("reasoning_tokens").unwrap_or(0.0);
            // cached_prompt_tokens is a subset of prompt_tokens, so the total
            // counts the prompt once.
            let cached = num("cached_prompt_tokens").unwrap_or(0.0).min(prompt);
            let tokens = prompt + output;
            if tokens <= 0.0 {
                return;
            }
            // Token rows carry no model id — attribute via the row's process;
            // rows with no attributable model are excluded, like the Mac.
            let Some(&index) = pid.and_then(|p| state.by_pid.get(&p)) else { return };
            let Some(model) = state.models.get(index as usize) else {
                note_unpriced(data, ts, OVERFLOW_MODEL_KEY, tokens);
                return;
            };
            // Static backstop only for recognizably Grok-family models
            // (catalog down); it has no cache rate, so cached tokens are
            // conservatively priced as fresh input there.
            let price = probe_lookup(model).or_else(|| {
                if model.to_lowercase().contains("grok") {
                    let (i, o) = grok_price(model);
                    Some(pricing::Price::flat(i, o, i, i))
                } else {
                    None
                }
            });
            let Some(p) = price else {
                note_unpriced(data, ts, model, tokens);
                return;
            };
            let u = pricing::Usage {
                input: prompt - cached,
                output,
                cache_read: cached,
                cache_write_5m: 0.0,
                cache_write_1h: 0.0,
            };
            add_event(data, ts, model, cost_for(model, &p, &u, 200_000.0, ts), tokens);
}

/// OpenCode stores real per-message costs in its database — no pricing
/// table needed.
/// OpenCode's local log covers every provider routed through it — and
/// every model used in the app stays on the OpenCode card (or its
/// extra-account cards): which provider billed a row only scopes how a
/// $0 row is priced, never where the row lands. Returns OpenCode's spend
/// FileData plus a second, non-published partial: month-to-date USD of
/// rows on an identified Step Plan route (`stepfun-step-plan` /
/// `stepfun-ai-step-plan`) for the StepFun card's Credits estimate —
/// neither the model name nor a PAYG `stepfun*` provider is proof of
/// plan usage.
/// OpenCode writes `cost: 0` when its own price table doesn't know the
/// model — brand-new models (qwen4-max on Go) and, since early Nov 2026,
/// most Go-plan rows — so the tokens show at $0. Price those through
/// Pane's chain like every other card. Kept at OpenCode's $0: rows with no
/// tokens, `-free` / `:free` SKUs, Zen (`opencode`) rows — Zen bills real
/// money and records it, so a $0 there is a free model — and models no
/// source prices (no ⚠: OpenCode said $0, which may well be right).
fn opencode_zero_cost_price(
    model: &str,
    provider: &str,
    split: &providers::opencode::TokenSplit,
    ts: DateTime<Utc>,
) -> Option<f64> {
    if provider == "opencode"
        || split.input + split.output + split.cache_read + split.cache_write <= 0.0
    {
        return None;
    }
    let bare = model.rsplit('/').next().unwrap_or(model).to_ascii_lowercase();
    if bare.ends_with("-free") || bare.ends_with(":free") || bare.contains("-free-") {
        return None;
    }
    let scoped = (provider == "aihubmix").then(|| pricing::aihubmix_gateway_slug(model));
    let slug = scoped.as_deref().unwrap_or(model);
    let (cost_model, p) = probe_lookup(slug)
        .map(|p| (slug.to_string(), p))
        .or_else(|| (provider == "aihubmix").then(|| probe_aihubmix_catalog(model)).flatten())?;
    let u = pricing::Usage {
        input: split.input,
        output: split.output,
        cache_read: split.cache_read,
        cache_write_5m: split.cache_write,
        cache_write_1h: 0.0,
    };
    Some(cost_for(&cost_model, &p, &u, 200_000.0, ts))
}

fn fold_opencode_data(
    events: impl IntoIterator<Item = providers::opencode::CostEvent>,
) -> (FileData, f64) {
    let mut oc = FileData::default();
    let mut step_plan = 0.0;
    let (month_start, today) = current_month_days();
    for (ts_ms, cost, tokens, model, provider, split) in events {
        if let Some(ts) = DateTime::from_timestamp_millis(ts_ms as i64) {
            let cost = if cost > 0.0 {
                cost
            } else {
                opencode_zero_cost_price(&model, &provider, &split, ts).unwrap_or(0.0)
            };
            if explicit_step_plan(&provider) {
                let day = day_of_utc(ts);
                if day >= month_start && day <= today {
                    step_plan += cost;
                }
            }
            add_event(&mut oc, ts, &model, cost, tokens);
        }
    }
    (oc, step_plan)
}

/// One discovery pass, then partition. Calling extra_ledger_homes twice
/// could move a dir across the default/extra boundary if auth swapped
/// between the two reads and double-count that ledger. The third return
/// is the Step Plan estimate partial — identified `stepfun*-step-plan`
/// provider rows across every ledger home. BYOK-only homes (no Go
/// login of their own) merge into the base card with their `opencode-go`
/// rows excluded — that history may belong to a different login.
fn opencode_accounts() -> (ProviderSpend, Vec<ProviderSpend>, f64) {
    let homes = providers::opencode::extra_ledger_homes();
    let (mut oc, mut plan) =
        fold_opencode_data(providers::opencode::collect_cost_events());
    let mut groups: std::collections::BTreeMap<String, (String, FileData)> =
        std::collections::BTreeMap::new();
    for home in homes {
        let (data, extra_plan) = fold_opencode_data(home.spend_events());
        plan += extra_plan;
        if home.id == "opencode" {
            merge_data(&mut oc, data);
        } else {
            let entry = groups
                .entry(home.id)
                .or_insert((home.name, FileData::default()));
            merge_data(&mut entry.1, data);
        }
    }
    let extras = groups
        .into_iter()
        .map(|(id, (name, data))| build_spend(id, name, data))
        .collect();
    (build_spend("opencode", "OpenCode", oc), extras, plan)
}

/// Devin CLI keeps per-request token metrics in its local sessions.db
/// (cloud Devin sessions bill ACUs and write no local logs, so only CLI
/// usage appears). Events carry the session's model with Windsurf-style
/// reasoning-effort suffixes stripped for pricing.
fn devin() -> ProviderSpend {
    let mut data = FileData::default();
    for ev in providers::devin::collect_usage_events() {
        let Some(ts) = DateTime::from_timestamp_millis(ev.ts_ms) else { continue };
        let tokens = ev.input + ev.output + ev.cache_read + ev.cache_write;
        if tokens <= 0.0 {
            continue;
        }
        let model = devin_model(&ev.model);
        match pricing::lookup(&model) {
            Some(p) => {
                let u = pricing::Usage {
                    input: ev.input,
                    output: ev.output,
                    cache_read: ev.cache_read,
                    cache_write_5m: ev.cache_write,
                    cache_write_1h: 0.0,
                };
                add_event(&mut data, ts, &model, devin_cost(&model, &p, &u, ts), tokens);
            }
            None => note_unpriced(&mut data, ts, &model, tokens),
        }
    }
    build_spend("devin", "Devin", data)
}

/// Devin CLI events price on the resolved card — Devin bills Argon and
/// Carbon at Google's price, so cost_for's dated overlay covers them.
fn devin_cost(model: &str, p: &pricing::Price, u: &pricing::Usage, ts: DateTime<Utc>) -> f64 {
    cost_for(model, p, u, 200_000.0, ts)
}

/// Droid's local session files hold cumulative per-session tokenUsage;
/// providers::droid splits it evenly across the session's assistant
/// messages so a turn lands on its own day/model. Windsurf-style slugs
/// normalize through devin_model before pricing.
fn droid() -> ProviderSpend {
    let mut data = FileData::default();
    for ev in providers::droid::collect_usage_events(scan_cutoff(Local::now())) {
        let Some(ts) = DateTime::from_timestamp_millis(ev.ts_ms) else {
            continue;
        };
        let tokens = ev.input + ev.output + ev.cache_read + ev.cache_write;
        if tokens <= 0.0 {
            continue;
        }
        let model = devin_model(if ev.model.is_empty() {
            "unknown"
        } else {
            &ev.model
        });
        match pricing::lookup(&model) {
            Some(p) => {
                let u = pricing::Usage {
                    input: ev.input,
                    output: ev.output,
                    cache_read: ev.cache_read,
                    cache_write_5m: ev.cache_write,
                    cache_write_1h: 0.0,
                };
                add_event(&mut data, ts, &model, cost_for(&model, &p, &u, 200_000.0, ts), tokens);
            }
            None => note_unpriced(&mut data, ts, &model, tokens),
        }
    }
    build_spend("droid", "Droid", data)
}

/// DeepSeek Harness desktop sessions (~/.dsh/sessions, zstd JSONL) —
/// providers::dsh decodes each turn with the route that served it. Every
/// route lands on the DeepSeek card — the billing route only scopes the
/// price: `deepseek-*` providers price the platform card (with the
/// weekday peak windows), `aihubmix` routes price the gateway's own
/// card, other billing routes look up the logged slug and count unpriced
/// tokens when no source knows them (never skipped).
/// Returns the DeepSeek card's rows and, second, rows billed by MiniMax's
/// own API (for the MiniMax card).
fn deepseek_harness_priced(
    events: Vec<providers::dsh::DshEvent>,
    route_minimax: bool,
) -> (FileData, FileData) {
    let mut deepseek = FileData::default();
    let mut minimax = FileData::default();
    for ev in events {
        let data = if route_minimax && minimax_provider(&ev.provider) {
            &mut minimax
        } else {
            &mut deepseek
        };
        let Some(ts) = DateTime::from_timestamp_millis(ev.ts_ms) else {
            continue;
        };
        let tokens = ev.input + ev.output + ev.cache_read + ev.cache_write;
        if tokens <= 0.0 {
            continue;
        }
        let provider = ev.provider.to_ascii_lowercase();
        let price_key = if provider.starts_with("deepseek") {
            // Harness' deepseek-* routes bill the DeepSeek platform, so
            // price on the provider-prefixed spelling: litellm's
            // `deepseek/` entries are the platform card, and an absent
            // one falls through to the baked official rates. The bare
            // slug must not be looked up — a dozen `*/deepseek-*`
            // reseller entries fuzzy-match it in nondeterministic order.
            // `deepseek-flash` is the platform's own alias for the
            // DeepSeek-V4.1-Flash SKU — the catalog prices the alias
            // flat, so price the real card (which also carries the
            // weekday peak windows).
            let seg = ev.model.rsplit('/').next().unwrap_or(ev.model.as_str());
            let base = if seg.eq_ignore_ascii_case("deepseek-flash") {
                "deepseek-v4.1-flash"
            } else {
                seg
            };
            format!("deepseek/{base}")
        } else if provider == "aihubmix" {
            pricing::aihubmix_gateway_slug(&ev.model)
        } else {
            // BYOK/custom routes keep the logged slug for the lookup.
            ev.model.clone()
        };
        let u = pricing::Usage {
            input: ev.input,
            output: ev.output,
            cache_read: ev.cache_read,
            cache_write_5m: ev.cache_write,
            cache_write_1h: 0.0,
        };
        // An AIHubMix row no source knows prices on the gateway's own card.
        let priced = probe_lookup(&price_key).map(|p| (price_key.clone(), p)).or_else(|| {
            (provider == "aihubmix").then(|| probe_aihubmix_catalog(&ev.model)).flatten()
        });
        match priced {
            Some((price_key, p)) => add_event(
                data,
                ts,
                &ev.model,
                cost_for(&price_key, &p, &u, 200_000.0, ts),
                tokens,
            ),
            None => note_unpriced(data, ts, &ev.model, tokens),
        }
    }
    (deepseek, minimax)
}

fn deepseek_harness(route_minimax: bool) -> (FileData, FileData) {
    let (events, complete) =
        providers::dsh::collect_usage_events(scan_cutoff(Local::now()));
    if !complete {
        note_scan_gap();
    }
    deepseek_harness_priced(events, route_minimax)
}

/// Antigravity keeps per-generation token counts in protobuf blobs inside
/// the `~/.gemini/antigravity*/conversations/*.db` stores (decoded and
/// cached read-only by providers::antigravity). Naming: the internal id
/// (`gemini-3.7-flash-high`, or a `*-default` picker placeholder) versus
/// the product label ("Gemini 3.7 Flash (High)") — placeholders prefer
/// the label since it names the model that actually served the turn.
fn antigravity() -> ProviderSpend {
    let mut data = FileData::default();
    for ev in providers::antigravity::collect_usage_events(scan_cutoff(Local::now())) {
        let Some(ts) = DateTime::from_timestamp_millis(ev.ts_ms) else {
            continue;
        };
        let tokens = (ev.input + ev.output + ev.cache_read) as f64;
        if tokens <= 0.0 {
            continue;
        }
        let candidates = agy_candidates(ev.model_id.as_deref(), ev.label.as_deref());
        let mut hit = None;
        for cand in &candidates {
            if let Some(h) = agy_priced(cand) {
                hit = Some(h);
                break;
            }
        }
        match hit {
            Some((price, display)) => {
                let u = pricing::Usage {
                    input: ev.input as f64,
                    output: ev.output as f64,
                    cache_read: ev.cache_read as f64,
                    cache_write_5m: 0.0,
                    cache_write_1h: 0.0,
                };
                add_event(
                    &mut data,
                    ts,
                    &display,
                    cost_for(&display, &price, &u, 200_000.0, ts),
                    tokens,
                );
            }
            None => {
                let model = candidates
                    .first()
                    .map(|c| agy_base(c).to_string())
                    .unwrap_or_else(|| "Unknown Antigravity Model".into());
                note_unpriced(&mut data, ts, &model, tokens);
            }
        }
    }
    build_spend("antigravity", "Antigravity", data)
}

/// "Gemini 3.6 Flash (High)" → "gemini-3.6-flash": lowercase, drop any
/// parenthetical, whitespace becomes dashes.
fn agy_label_slug(label: &str) -> Option<String> {
    let mut out = String::new();
    let mut depth = 0usize;
    for c in label.to_lowercase().chars() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let slug = out.split_whitespace().collect::<Vec<_>>().join("-");
    if slug.is_empty() {
        None
    } else {
        Some(slug)
    }
}

/// Candidate catalog spellings, best first. `-tiered` ids are the same
/// model at the same rate (a server-chosen subagent tier), and `-trial`
/// ids are the same model on Antigravity's included trial quota — both
/// suffixes drop and price like the base model. A `*-default` id is the
/// picker's placeholder, not a model — the label names what served, so
/// it leads.
fn agy_candidates(model_id: Option<&str>, label: Option<&str>) -> Vec<String> {
    let id = model_id.map(|i| {
        ["-tiered", "-trial"]
            .iter()
            .find_map(|&s| i.strip_suffix(s))
            .unwrap_or(i)
            .to_string()
    });
    let label = label.and_then(agy_label_slug);
    let placeholder = id.as_deref().is_some_and(|i| i.ends_with("-default"));
    let ordered: [Option<String>; 2] = if placeholder {
        [label, id]
    } else {
        [id, label]
    };
    let mut out: Vec<String> = Vec::new();
    for c in ordered.into_iter().flatten() {
        if !out.contains(&c) {
            out.push(c);
        }
    }
    out
}

/// The base slug with one trailing effort tier removed — the display key
/// too, so `gemini-3.7-flash-high` and "Gemini 3.7 Flash (High)" group
/// under `gemini-3.7-flash`.
fn agy_base(slug: &str) -> &str {
    for suffix in ["-minimal", "-low", "-medium", "-high"] {
        if let Some(base) = slug.strip_suffix(suffix) {
            return base;
        }
    }
    slug
}

/// Price one spelling; on a miss retry the effort-less base. The
/// picker-default `gemini-pro-*` ids name no model — the catalog aliases
/// them to the 3.1 Pro card, so probe and display that name.
fn agy_priced(candidate: &str) -> Option<(pricing::Price, String)> {
    agy_priced_with(candidate, pricing::lookup)
}

fn agy_priced_with(
    candidate: &str,
    lookup: impl Fn(&str) -> Option<pricing::Price>,
) -> Option<(pricing::Price, String)> {
    let probe = match candidate {
        "gemini-pro-default" | "gemini-pro-agent" => "gemini-3.1-pro",
        _ => candidate,
    };
    if let Some(p) = lookup(probe) {
        return Some((p, agy_base(probe).to_string()));
    }
    let base = agy_base(candidate);
    if base != candidate {
        if let Some(p) = lookup(base) {
            return Some((p, base.to_string()));
        }
    }
    None
}

/// Devin reorders Fable/Mythos slugs ("claude-5-fable", "claude-5-2-
/// fable") where LiteLLM puts the name first ("claude-fable-5-2").
fn fable_reorder(base: &str) -> Option<String> {
    let rest = base.strip_prefix("claude-")?;
    for name in ["fable", "mythos"] {
        if let Some(ver) = rest.strip_suffix(&format!("-{name}")) {
            if ver == "5"
                || ver
                    .strip_prefix("5-")
                    .is_some_and(|t| !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()))
            {
                return Some(format!("claude-{name}-{ver}"));
            }
        }
    }
    None
}

/// Windsurf-style slugs append a reasoning effort ("claude-opus-4-8-medium")
/// that no catalog knows; price and display the base model. Some slugs also
/// spell the model differently than the catalogs: version dots become
/// dashes ("gpt-5-6-sol-max" is GPT-5.6 Sol Max) and Fable's parts are
/// reordered.
fn devin_model(raw: &str) -> String {
    let mut base = raw;
    // Effort tiers and Max/Ultra modes bill at the base model's rates.
    // `-fast` peels only on Cognition stems, where it is a Devin mode
    // (`swe-1-6-fast`) on the base card; on every other model it is the
    // premium fast SKU and must survive so pricing applies the
    // multiplier. `-lightning` always stays so that 5× card keeps its
    // own row.
    for suffix in ["-xhigh", "-light", "-low", "-medium", "-high", "-max", "-ultra", "-fast"] {
        if let Some(b) = raw.strip_suffix(suffix) {
            if suffix == "-fast" && !cognition_stem(b) {
                // `-fast` is the premium SKU — it stays, but a Fable/
                // Mythos reorder still applies to the stem so
                // `claude-5-2-fable-fast` prices as `claude-fable-5-2-fast`.
                let mut stem = b;
                for suf in ["-xhigh", "-light", "-low", "-medium", "-high", "-max", "-ultra"] {
                    if let Some(next) = stem.strip_suffix(suf) {
                        stem = next;
                    }
                }
                if let Some(reordered) = fable_reorder(stem) {
                    return format!("{reordered}-fast");
                }
                break;
            }
            base = b;
            break;
        }
    }
    if let Some(reordered) = fable_reorder(base) {
        return reordered;
    }
    if let Some(rest) = base.strip_prefix("gpt-") {
        let parts: Vec<&str> = rest.splitn(3, '-').collect();
        // Version components are 1–2 digits ("5-6" is 5.6); OpenAI's
        // date-stamped snapshots ("4-0125-preview") use 4-digit segments
        // and must pass through untouched.
        let is_ver = |s: &str| {
            !s.is_empty() && s.len() <= 2 && s.chars().all(|c| c.is_ascii_digit())
        };
        if parts.len() >= 2 && is_ver(parts[0]) && is_ver(parts[1]) {
            let tail = parts.get(2).map(|t| format!("-{t}")).unwrap_or_default();
            return format!("gpt-{}.{}{}", parts[0], parts[1], tail);
        }
    }
    base.to_string()
}

/// True when a `-fast`-stripped slug bottoms out at Cognition's SWE or
/// Penguin — the same stem check pricing::resolve's `-fast` branch makes,
/// so a Devin fast-mode session and a directly priced slug agree.
fn cognition_stem(slug: &str) -> bool {
    let mut stem = slug.rsplit('/').next().unwrap_or(slug);
    for suf in ["-xhigh", "-light", "-low", "-medium", "-high", "-max", "-ultra"] {
        if let Some(next) = stem.strip_suffix(suf) {
            stem = next;
        }
    }
    matches!(stem, "swe-1.7" | "swe-1-7" | "swe-1.6" | "swe-1-6" | "penguin")
        || stem == "swe-2"
        || stem.starts_with("swe-2-")
}

/// One Kimi Code CLI wire.jsonl line → spend event. usage.record rows are
/// self-contained: model, token buckets, epoch-ms time. Only the "turn"
/// scope counts — other scopes would double-report the same tokens.
fn kimi_line(line: &str, data: &mut FileData) {
    if !line.contains("\"usage.record\"") {
        return;
    }
    let Ok(v) = serde_json::from_str::<Value>(line) else { return };
    if v.get("type").and_then(Value::as_str) != Some("usage.record") {
        return;
    }
    if v.get("usageScope").and_then(Value::as_str) != Some("turn") {
        return;
    }
    let Some(ts) = parse_ts(v.get("time")) else { return };
    let model_raw = v.get("model").and_then(Value::as_str).unwrap_or("unknown");
    // CLI plan logs `kimi-code/k3`; API logs `moonshot-ai/kimi-k3`; Codex
    // OAuth logs `kimi-oauth/k3`. Peel those vendor prefixes so one rate
    // table covers every spelling.
    let model = ["moonshot-ai/", "kimi-code/", "kimi-oauth/"]
        .iter()
        .find_map(|p| model_raw.strip_prefix(p))
        .unwrap_or(model_raw)
        .to_string();
    let u = v.get("usage").cloned().unwrap_or(Value::Null);
    let num = |k: &str| u.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let (input, output) = (num("inputOther"), num("output"));
    let (cache_read, cache_write) = (num("inputCacheRead"), num("inputCacheCreation"));
    let tokens = input + output + cache_read + cache_write;
    if tokens <= 0.0 {
        return;
    }
    // Catalogs key Kimi models as "moonshot/<slug>"; try the bare slug
    // first (alias/fuzzy chain), then the prefixed spelling.
    let price = probe_lookup(&model).or_else(|| probe_lookup(&format!("moonshot/{model}")));
    match price {
        Some(p) => {
            let usage = pricing::Usage {
                input,
                output,
                cache_read,
                cache_write_5m: cache_write,
                cache_write_1h: 0.0,
            };
            add_event(data, ts, &model, cost_for(&model, &p, &usage, 200_000.0, ts), tokens);
        }
        None => note_unpriced(data, ts, &model, tokens),
    }
}

/// One Qwen Code token-usage line → spend event. Each line is one API
/// request: ISO timestamp, model, and token buckets. `totalTokens` equals
/// input + output; `thoughtsTokens` are a subset of output (reasoning),
/// and `cachedTokens` a subset of input.
fn qwen_line(line: &str, data: &mut FileData) {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return };
    let Some(ts) = parse_ts(v.get("timestamp")) else { return };
    let model = v.get("model").and_then(Value::as_str).unwrap_or("unknown").to_string();
    let num = |k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let cache_read = num("cachedTokens");
    let raw_input = num("inputTokens");
    let input = (raw_input - cache_read).max(0.0);
    let mut output = num("outputTokens");
    // Real ledgers show the OpenAI shape: totalTokens == input + output,
    // thoughts a subset of output. Qwen Code's gemini-cli ancestry kept
    // thoughts OUTSIDE the output count — if a future version reverts to
    // that shape, total exceeds input + output and thoughts must be added
    // so reasoning tokens aren't silently dropped.
    if num("totalTokens") > raw_input + output + 0.5 {
        output += num("thoughtsTokens");
    }
    let tokens = input + cache_read + output;
    if tokens <= 0.0 {
        return;
    }
    // Catalogs key these as bare slugs ("qwen3.8-max") or provider-prefixed.
    let price = probe_lookup(&model).or_else(|| probe_lookup(&format!("qwen/{model}")));
    match price {
        Some(p) => {
            let usage = pricing::Usage {
                input,
                output,
                cache_read,
                cache_write_5m: 0.0,
                cache_write_1h: 0.0,
            };
            add_event(data, ts, &model, cost_for(&model, &p, &usage, 200_000.0, ts), tokens);
        }
        None => note_unpriced(data, ts, &model, tokens),
    }
}

/// Qwen Code spend: the CLI's per-request ledger under ~/.qwen/usage —
/// one token-usage-YYYY-MM.jsonl per month, one line per API request.
fn qwen() -> ProviderSpend {
    let root = dirs::home_dir().unwrap_or_default().join(".qwen").join("usage");
    let mut files = Vec::new();
    recent_jsonl_files(&root, &mut files);
    // Only the per-request ledger counts — a future rollup/summary jsonl
    // in the same tree would double-report the same tokens.
    files.retain(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("token-usage-"))
    });
    let mut all = FileData::default();
    for file in files {
        let data = file_days(&file, &mut |line, data| qwen_line(line, data));
        merge_data(&mut all, data);
    }
    build_spend("qwen", "Qwen Code", all)
}

/// Kimi Code spend: CLI sessions under ~/.kimi-code/sessions — each
/// agent's wire.jsonl logs one usage.record per turn. The app's own logs
/// always land on the Kimi card; turns other CLIs billed to
/// Kimi/Moonshot (Codex through a router, Claude Code on Moonshot's
/// endpoint) stay on their own cards now — the app's card counts the
/// app's usage, not the vendor's. The remote Moonshot quota snapshot
/// still folds into this card in lib.rs.
fn kimi() -> ProviderSpend {
    let root = providers::kimi::code_home().join("sessions");
    let mut files = Vec::new();
    recent_jsonl_files(&root, &mut files);
    let mut all = FileData::default();
    for file in files {
        let data = file_days(&file, &mut |line, data| kimi_line(line, data));
        merge_data(&mut all, data);
    }
    build_spend("kimi", "Kimi Code", all)
}

/// Cursor spend from the dashboard's usage-events CSV export (fetched by the
/// async caller — this stays a pure parser). Column layout is discovered
/// from the header row; rows with an explicit cost win, token-only rows are
/// priced via the live catalog (the supplement carries Cursor-native models).
pub fn cursor_from_csv(csv: &str) -> ProviderSpend {
    let mut data = FileData::default();
    let mut lines = csv.lines();
    let Some(header) = lines.next() else {
        return build_spend("cursor", "Cursor", data);
    };
    let cols: Vec<String> = split_csv_row(header)
        .into_iter()
        .map(|c| c.trim().to_lowercase())
        .collect();
    let find = |names: &[&str]| {
        cols.iter().position(|c| names.iter().any(|n| c.contains(n)))
    };
    let date_col = find(&["date", "time"]);
    let model_col = find(&["model"]);
    let cost_col = find(&["cost", "amount", "price"]);
    // "Input (w/ Cache Write)" is write-inclusive; the w/o column is the
    // plain input. Their difference gets the cache-write rate.
    let input_wo_col = cols.iter().position(|c| c.contains("input") && c.contains("w/o"));
    let input_with_col = cols
        .iter()
        .position(|c| c.contains("input") && !c.contains("w/o"));
    let output_col = find(&["output"]);
    let cache_read_col = find(&["cache read", "cache_read", "cacheread"]);
    let total_col = find(&["total tokens", "total_tokens"]);
    let (Some(date_col), Some(model_col)) = (date_col, model_col) else {
        return build_spend("cursor", "Cursor", data);
    };

    for line in lines {
        let row = split_csv_row(line);
        let get = |i: Option<usize>| i.and_then(|i| row.get(i)).map(|s| s.trim()).unwrap_or("");
        let Some(ts) = parse_csv_date(get(Some(date_col))) else { continue };
        let model = {
            let m = get(Some(model_col));
            if m.is_empty() { "Unattributed".to_string() } else { m.to_string() }
        };
        let num = |i: Option<usize>| {
            get(i).replace(['$', ','], "").parse::<f64>().unwrap_or(0.0)
        };
        let input_with = num(input_with_col);
        let input_wo = if input_wo_col.is_some() { num(input_wo_col) } else { input_with };
        let cache_write = (input_with - input_wo).max(0.0);
        let output = num(output_col);
        let cache_read = num(cache_read_col);
        let tokens = {
            let t = num(total_col);
            if t > 0.0 { t } else { input_with + output + cache_read }
        };
        let explicit_cost = num(cost_col);

        if explicit_cost > 0.0 {
            add_event(&mut data, ts, &model, explicit_cost, tokens);
        } else if tokens > 0.0 {
            match pricing::lookup(&model) {
                Some(p) => {
                    let u = pricing::Usage {
                        input: input_wo,
                        output,
                        cache_read,
                        cache_write_5m: cache_write,
                        cache_write_1h: 0.0,
                    };
                    // CSV rows aggregate requests, so no single-request
                    // long-context call can be proven — stay on base rates.
                    add_event(&mut data, ts, &model, cost_for(&model, &p, &u, f64::INFINITY, ts), tokens);
                }
                None => note_unpriced(&mut data, ts, &model, tokens),
            }
        }
    }
    build_spend("cursor", "Cursor", data)
}

/// Cursor CSV dates arrive in several shapes depending on export era:
/// RFC3339, "YYYY-MM-DD HH:MM:SS", bare "YYYY-MM-DD", or epoch (s/ms).
fn parse_csv_date(s: &str) -> Option<DateTime<Utc>> {
    if s.is_empty() {
        return None;
    }
    if let Ok(d) = DateTime::parse_from_rfc3339(s) {
        return Some(d.with_timezone(&Utc));
    }
    for fmt in ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f", "%m/%d/%Y %H:%M:%S", "%b %d, %Y, %I:%M %p", "%b %d, %Y"] {
        if let Ok(d) = chrono::NaiveDateTime::parse_from_str(s, fmt) {
            return Some(d.and_utc());
        }
        if let Ok(d) = chrono::NaiveDate::parse_from_str(s, fmt) {
            return d.and_hms_opt(12, 0, 0).map(|dt| dt.and_utc());
        }
    }
    if let Ok(n) = s.parse::<i64>() {
        return DateTime::from_timestamp_millis(if n > 1_000_000_000_000 { n } else { n * 1000 });
    }
    None
}

/// Minimal CSV field splitter with quoted-field support.
fn split_csv_row(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if in_quotes && chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            '"' => in_quotes = !in_quotes,
            ',' if !in_quotes => out.push(std::mem::take(&mut field)),
            _ => field.push(c),
        }
    }
    out.push(field);
    out
}

fn spend_step<T>(name: &str, f: impl FnOnce() -> T) -> T {
    let started = std::time::Instant::now();
    let out = f();
    eprintln!("[pane] spend: {name} {:?}", started.elapsed());
    out
}

fn take_join<T>(
    handle: std::thread::ScopedJoinHandle<'_, T>,
    name: &str,
    fallback: T,
) -> T {
    handle.join().unwrap_or_else(|_| {
        eprintln!("[pane] spend: {name} panicked — keeping the other providers");
        // The fallback is empty data — a permanent sample must not seal
        // on a scan that silently lost a provider.
        note_scan_gap();
        fallback
    })
}

fn collect_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// `route_minimax`: the MiniMax card is switched on, so usage other apps
/// billed to MiniMax's own API moves to it. With the card off those rows
/// stay on the app that ran them — a hidden card must not swallow spend.
pub fn collect(cursor_csv: Option<String>, route_minimax: bool) -> Vec<ProviderSpend> {
    // Two overlapping collects share `touched` and rewrite spend_cache
    // from that set. Serialize so a second refresh waits — one scan
    // stays the same speed.
    let _busy = collect_lock().lock().unwrap_or_else(|e| e.into_inner());
    // The moment THIS scan starts reading files — window_totals carries
    // it so a quota cycle can only be sealed by a scan every byte of
    // which postdates the event being proven (see capacity.rs).
    let scan_started_ms = Utc::now().timestamp_millis();
    SCAN_INCOMPLETE.store(false, Ordering::Relaxed);
    providers::sweep_temp_sqlite_copies();
    pricing::ensure_fresh();
    load_persisted_cache();
    if let Ok(mut t) = touched().lock() {
        t.clear();
    }
    if let Ok(mut s) = staged_hours().lock() {
        s.clear();
    }
    let (pi_claude, pi_codex, pi_aihubmix, pi_stepfun, pi_minimax, pi_step_plan) = pi(route_minimax);
    // Claude / Codex / OpenCode / Devin used to run one after another on
    // this machine that is minutes of IO. They touch different trees.
    let (mut list, step_plan_usd) = std::thread::scope(|s| {
        let claude_t = s.spawn(|| {
            spend_step("claude", || {
                let (sp, mut minimax) = claude(pi_claude, route_minimax);
                let (extras, minimax_extra) = claude_extra_accounts(route_minimax);
                merge_data(&mut minimax, minimax_extra);
                (sp, extras, minimax)
            })
        });
        let codex_t = s.spawn(|| spend_step("codex", || codex(pi_codex)));
        let oc_t = s.spawn(|| spend_step("opencode", opencode_accounts));
        let hermes_t = s.spawn(|| spend_step("hermes", || hermes(route_minimax)));
        let grok_t = s.spawn(|| spend_step("grok", grok));
        let devin_t = s.spawn(|| spend_step("devin", devin));
        let droid_t = s.spawn(|| spend_step("droid", droid));
        let dsh_t = s.spawn(|| spend_step("deepseek", || deepseek_harness(route_minimax)));
        let agy_t = s.spawn(|| spend_step("antigravity", antigravity));
        let qwen_t = s.spawn(|| spend_step("qwen", qwen));

        let (claude_sp, extra_claude_spends, mut minimax_routed) = take_join(
            claude_t,
            "claude",
            (
                build_spend("claude", "Claude", FileData::default()),
                Vec::new(),
                FileData::default(),
            ),
        );
        merge_data(&mut minimax_routed, pi_minimax);
        let (codex_sp, extra_codex_spends) = take_join(
            codex_t,
            "codex",
            (
                build_spend("codex", "Codex", FileData::default()),
                Vec::new(),
            ),
        );
        let (opencode_sp, extra_opencode_spends, oc_step_plan) = take_join(
            oc_t,
            "opencode",
            (
                build_spend("opencode", "OpenCode", FileData::default()),
                Vec::new(),
                0.0,
            ),
        );
        let (deepseek_data, deepseek_minimax) =
            take_join(dsh_t, "deepseek", (FileData::default(), FileData::default()));
        merge_data(&mut minimax_routed, deepseek_minimax);
        let (hermes_sp, hermes_minimax) = take_join(
            hermes_t,
            "hermes",
            (build_spend("hermes", "Hermes", FileData::default()), FileData::default()),
        );
        merge_data(&mut minimax_routed, hermes_minimax);
        let mut list = vec![
            claude_sp,
            codex_sp,
            take_join(grok_t, "grok", build_spend("grok", "Grok", FileData::default())),
            opencode_sp,
            build_spend("aihubmix", "AihubMix", pi_aihubmix),
            build_spend("deepseek", "DeepSeek", deepseek_data),
            take_join(devin_t, "devin", build_spend("devin", "Devin", FileData::default())),
            take_join(
                droid_t,
                "droid",
                build_spend("droid", "Droid", FileData::default()),
            ),
            take_join(
                agy_t,
                "antigravity",
                build_spend("antigravity", "Antigravity", FileData::default()),
            ),
            minimax(minimax_routed),
            stepfun(pi_stepfun),
            kimi(),
            take_join(qwen_t, "qwen", build_spend("qwen", "Qwen Code", FileData::default())),
        ];
        list.extend(extra_claude_spends);
        list.extend(extra_codex_spends);
        list.extend(extra_opencode_spends);
        list.push(hermes_sp);
        (list, pi_step_plan + oc_step_plan)
    });
    if let Some(csv) = cursor_csv {
        list.push(cursor_from_csv(&csv));
    }
    // Models nothing prices yet (new slugs ship often): flag the catalog
    // to look for updates hourly instead of daily.
    if list.iter().any(|sp| sp.unpriced > 0) {
        pricing::note_unpriced();
    }
    save_persisted_cache();
    // The scan is complete — publish the staged hourly buckets so
    // window_totals() answers from this run's files.
    let staged = staged_hours()
        .lock()
        .map(|mut s| std::mem::take(&mut *s))
        .unwrap_or_default();
    if let Ok(mut recent) = recent_hours().lock() {
        *recent = Some((staged, scan_started_ms, !SCAN_INCOMPLETE.load(Ordering::Relaxed)));
    }
    // Publish before has_data filters: a scanned-but-quiet month still
    // reads as Some(0.0) rather than "no scan yet".
    if let Ok(mut slot) = STEP_PLAN_MONTH.get_or_init(|| Mutex::new(None)).lock() {
        *slot = Some(step_plan_usd);
    }
    list.into_iter().filter(ProviderSpend::has_data).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tokens_sum(d: &FileData) -> f64 {
        d.days.values().map(|v| v.1).sum()
    }

    fn cost_sum(d: &FileData) -> f64 {
        d.days.values().map(|v| v.0).sum()
    }

    #[test]
    fn grok_profiles_dedup_logs_and_keep_aliases_and_pid_checkpoints_local() {
        let home = std::env::temp_dir().join(format!("pane-grok-profiles-{}", std::process::id()));
        let main = home.join(".grok");
        let api = home.join(".grok-xai-native");
        let linked = home.join(".grok-z-linked");
        let unrelated = home.join("other");
        for root in [&main, &api, &linked, &unrelated] {
            fs::create_dir_all(root.join("logs")).unwrap();
        }
        let at = Utc::now();
        let change = r#"{"pid":42,"msg":"model changed","ctx":{"model":"local"}}"#;
        let usage = json!({
            "ts": at.to_rfc3339(), "pid": 42, "msg": "shell.turn.inference_done",
            "ctx": {"prompt_tokens": 256000, "cached_prompt_tokens": 255000,
                    "completion_tokens": 400, "reasoning_tokens": 100}
        });
        let log = "logs/unified.jsonl";
        let original = format!("{change}\n{usage}\n");
        for root in [&main, &api, &unrelated] {
            fs::write(root.join(log), &original).unwrap();
        }
        fs::hard_link(api.join(log), linked.join(log)).unwrap();
        let set_alias = |root: &Path, id: &str| {
            fs::write(root.join("config.toml"), format!("[model.local]\nmodel = \"{id}\"\n")).unwrap();
        };
        pricing::seed_price_for_test("pane-profile-a", pricing::Price::flat(1.0, 2.0, 0.1, 1.0));
        pricing::seed_price_for_test("pane-profile-b", pricing::Price::flat(2.0, 4.0, 0.2, 2.0));
        set_alias(&main, "pane-profile-a");
        set_alias(&api, "pane-profile-b");
        let scan = || grok_profiles(Some(&home), Some(api.clone()));
        let day = day_of_utc(at);
        let a = (day, "pane-profile-a".into());
        let b = (day, "pane-profile-b".into());
        let first = scan();
        assert_eq!(tokens_sum(&first), 513_000.0);
        assert!((first.days[&a].0 - 0.0275).abs() < 1e-9);
        assert!((first.days[&b].0 - 0.055).abs() < 1e-9);
        assert_eq!(grok_profiles(Some(&home), None).days, first.days);
        assert_eq!(scan().days, first.days);
        // A tail-only token row must retain the right PID after a cache hit.
        fs::write(api.join(log), format!("{original}{usage}\n")).unwrap();
        let tail = scan();
        assert_eq!(tail.days[&a].1, 256_500.0);
        assert_eq!(tail.days[&b].1, 513_000.0);
        // Reprice unchanged logs when the profile's alias changes.
        set_alias(&main, "pane-profile-b");
        let merged = scan();
        assert_eq!(merged.days.len(), 1);
        assert_eq!(merged.days[&b].1, 769_500.0);
        assert!((cost_sum(&merged) - 0.165).abs() < 1e-9);
        fs::write(main.join("config.toml"), "bad [").unwrap();
        assert_eq!(scan().days[&(day, "local".into())].1, 256_500.0);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn grok_idle_pid_retains_its_price_across_replay_and_restart() {
        let mut state = GrokFileState::default();
        let mut data = FileData::default();
        let aliases = GrokAliases::new();
        pricing::seed_price_for_test("pane-idle", pricing::Price::flat(2.0, 4.0, 0.2, 2.0));
        for pid in 1..=4097 {
            let model = if pid == 1 { "pane-idle" } else { "pane-other" };
            let change = format!(r#"{{"pid":{pid},"msg":"model changed","ctx":{{"model":"{model}"}}}}"#);
            grok_line(&mut state, &aliases, &change, &mut data);
        }
        assert_eq!(state.models.len(), 2);
        let usage = json!({
            "ts": Utc::now().to_rfc3339(), "pid": 1, "msg": "shell.turn.inference_done",
            "ctx": {"prompt_tokens": 100}
        }).to_string();
        grok_line(&mut state, &aliases, &usage, &mut data);
        assert_eq!(tokens_sum(&data), 100.0);
        let mut restored = serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        grok_line(&mut restored, &aliases, &usage, &mut data);
        assert_eq!(tokens_sum(&data), 200.0);
        assert!((cost_sum(&data) - 0.0004).abs() < 1e-12);
    }

    #[test]
    fn grok_large_log_resumes_on_growth_first_discovery_and_alias_edits() {
        use std::io::Write;

        let dir = std::env::temp_dir().join(format!("pane-grok-large-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("unified.jsonl");
        let change = r#"{"pid":3,"msg":"model changed","ctx":{"model":"local"}}"#;
        let usage = json!({
            "ts": Utc::now().to_rfc3339(), "pid": 3, "msg": "shell.turn.inference_done",
            "ctx": {"prompt_tokens": 100}
        });
        let row = format!("{usage}\n");
        let prefix = format!("{change}\n{row}");
        let scan = |stamp, id: &str, mut budget| {
            let aliases = [("local".to_owned(), id.to_owned())].into();
            file_days_inner(&path, LogParser::Grok { aliases: &aliases, stamp, budget: &mut budget })
        };
        fs::write(&path, &prefix).unwrap();
        let id = "pane-large-profile";
        assert_eq!(tokens_sum(&scan(1, id, 0)), 100.0);
        let mut f = fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.seek(SeekFrom::End(0)).unwrap();
        f.write_all(row.as_bytes()).unwrap();
        f.set_len(MAX_LOG_FILE_BYTES + 1).unwrap();
        drop(f);
        let bytes = row.len() as u64;
        let gaps = THREAD_SCAN_GAPS.with(|n| n.get());
        assert_eq!(tokens_sum(&scan(1, id, bytes)), 200.0);
        assert_eq!(tokens_sum(&scan(1, id, 0)), 200.0);
        assert_eq!(THREAD_SCAN_GAPS.with(|n| n.get()), gaps);

        cache().lock().unwrap().remove(&path);
        let first = prefix.len() as u64;
        assert_eq!(tokens_sum(&scan(1, id, first + bytes / 2)), 100.0);
        assert_eq!(cache().lock().unwrap()[&path].offset, first);
        assert_eq!(tokens_sum(&scan(1, id, bytes)), 200.0);
        let revalued = scan(2, "pane-new-alias", first);
        assert_eq!(tokens_sum(&revalued), 100.0);
        assert_eq!(revalued.unpriced["pane-new-alias"], 1);
        assert_eq!(tokens_sum(&scan(2, "pane-new-alias", bytes)), 200.0);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[cfg(windows)]
    fn grok_linked_alias_config_respects_the_file_limit() {
        let dir = std::env::temp_dir().join(format!("pane-grok-config-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let target = dir.join("shared.toml");
        let link = dir.join("config.toml");
        let mapping = "[model.local]\nmodel = 'grok-5-beta'\n";
        fs::write(&target, mapping).unwrap();
        let config = match std::os::windows::fs::symlink_file(&target, &link) {
            Ok(()) => {
                assert!(providers::read_small_text(&link, 512 * 1024, "test").is_err());
                &link
            }
            // Still test the target limits without Developer Mode.
            Err(err) if err.raw_os_error() == Some(1314) => &target,
            Err(err) => panic!("symlink creation failed: {err}"),
        };
        assert_eq!(grok_aliases(config)["local"], "grok-5-beta");
        fs::write(&target, format!("{mapping}#{}", "x".repeat(512 * 1024))).unwrap();
        assert!(grok_aliases(config).is_empty());
        fs::remove_file(&target).unwrap();
        assert!(grok_aliases(config).is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[cfg(windows)]
    fn grok_discovers_profile_and_log_junctions_without_double_counting() {
        let base = std::env::temp_dir().join(format!("pane-grok-links-{}", std::process::id()));
        let home = base.join("home");
        let target = base.join("external");
        let profile = home.join(".grok-xai-native");
        let other = home.join(".grok-api");
        fs::create_dir_all(&other).unwrap();
        fs::create_dir_all(target.join("logs")).unwrap();
        let usage = json!({
            "ts": Utc::now().to_rfc3339(), "pid": 1, "msg": "shell.turn.inference_done",
            "ctx": {"prompt_tokens": 42}
        });
        let change = r#"{"pid":1,"msg":"model changed","ctx":{"model":"pane-linked-alias"}}"#;
        pricing::seed_price_for_test("pane-linked-owner", pricing::Price::flat(2.0, 4.0, 0.2, 2.0));
        fs::write(target.join("config.toml"), "[model.pane-linked-alias]\nmodel = 'pane-linked-owner'\n").unwrap();
        fs::write(target.join("logs/unified.jsonl"), format!("{change}\n{usage}\n")).unwrap();
        let junction = |link: &Path, source: &Path| {
            assert!(std::process::Command::new("cmd")
                .args(["/D", "/C", "mklink", "/J"])
                .arg(link).arg(source).status().unwrap().success());
        };
        let check_owner = || {
            let data = grok_profiles(Some(&home), None);
            assert_eq!(tokens_sum(&data), 42.0);
            assert!((cost_sum(&data) - 0.000084).abs() < 1e-12);
            assert!(data.unpriced.is_empty());
        };
        junction(&profile, &target);
        check_owner();
        junction(&other.join("logs"), &target.join("logs"));
        check_owner();
        // An explicit CLI home wins over the discovered owner.
        let selected = grok_profiles(Some(&home), Some(other.clone()));
        assert_eq!(tokens_sum(&selected), 42.0);
        assert_eq!(selected.unpriced["pane-linked-alias"], 1);
        fs::remove_dir(profile).unwrap();
        assert_eq!(tokens_sum(&grok_profiles(Some(&home), None)), 42.0);
        fs::remove_dir_all(base).unwrap();
    }

    /// Opt in to a local-only replay, without fetching prices, publishing
    /// results, or loading/saving the production spend cache.
    #[test]
    #[ignore]
    fn grok_live_backfill() {
        for _ in 0..2 {
            let start = std::time::Instant::now();
            let sp = grok();
            let (usd, tokens) = sp.raw_models[0].get("grok-5-beta").copied().unwrap_or_default();
            println!(
                "Grok CLI {:?}: today ${:.6}/{:.0}, Grok 5 Beta ${usd:.8}/{tokens:.0}, unpriced {}",
                start.elapsed(), sp.today.cost, sp.today.tokens, sp.unpriced
            );
            assert_eq!(sp.trend[TREND_DAYS - 1], sp.today.tokens);
            assert!(sp.last30.tokens >= sp.today.tokens);
        }
    }

    // ---- Worker join: a panic must not read as a complete scan -----

    #[test]
    fn a_panicked_worker_marks_the_scan_incomplete() {
        SCAN_INCOMPLETE.store(false, Ordering::Relaxed);
        std::thread::scope(|s| {
            let h = s.spawn(|| -> i32 { panic!("boom") });
            assert_eq!(take_join(h, "test", 42), 42);
        });
        assert!(SCAN_INCOMPLETE.load(Ordering::Relaxed));
        SCAN_INCOMPLETE.store(false, Ordering::Relaxed);
    }

    // ---- Log scan: bounded walk ------------------------------------------

    #[test]
    fn scan_stops_at_the_depth_cap() {
        let base = std::env::temp_dir()
            .join(format!("pane-scan-depth-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mut deep = base.clone();
        for i in 0..MAX_SCAN_DEPTH + 4 {
            deep = deep.join(format!("d{i}"));
        }
        fs::create_dir_all(&deep).unwrap();
        fs::write(base.join("top.jsonl"), "{}").unwrap();
        fs::write(deep.join("too-deep.jsonl"), "{}").unwrap();

        let mut out = Vec::new();
        recent_jsonl_files(&base, &mut out);
        let _ = fs::remove_dir_all(&base);

        assert!(out.iter().any(|p| p.ends_with("top.jsonl")));
        assert!(!out.iter().any(|p| p.ends_with("too-deep.jsonl")));
    }

    /// A junction is followed (std reports NTFS mount points as symlinks),
    /// and a subtree reachable both directly and through the junction still
    /// counts each log exactly once.
    #[test]
    #[cfg(windows)]
    fn junction_alias_counts_each_log_once() {
        let base = std::env::temp_dir()
            .join(format!("pane-scan-junction-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let real = base.join("real");
        fs::create_dir_all(&real).unwrap();
        fs::write(real.join("session.jsonl"), "{}").unwrap();
        let link = base.join("alias");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .status();
        if !status.map(|s| s.success()).unwrap_or(false) {
            let _ = fs::remove_dir_all(&base);
            return; // mklink unavailable in this environment — skip
        }

        let mut out = Vec::new();
        recent_jsonl_files(&base, &mut out);
        let _ = fs::remove_dir_all(&base);

        let hits = out.iter().filter(|p| p.ends_with("session.jsonl")).count();
        assert_eq!(hits, 1, "aliased log counted {hits} times: {out:?}");
    }

    // ---- Persistent cache: serialization roundtrip -----------------------

    #[test]
    fn persisted_hours_keep_the_same_json_array_format() {
        for hours in [vec![], vec![(495_123i64, "claude-fable-5".to_string(), 0.75, 24_000.0)]] {
            let old = serde_json::to_string(&Some(&hours)).unwrap();
            assert_eq!(old, serde_json::to_string(&hours).unwrap());
            let back: Vec<(i64, String, f64, f64)> = serde_json::from_str(&old).unwrap();
            assert_eq!(back, hours);
        }
    }

    #[test]
    fn persist_file_roundtrips_losslessly() {
        let doc = PersistFile {
            version: PERSIST_VERSION,
            pricing_stamp: "litellm:1:2|modelsdev:3:4|supplement:5:6".into(),
            corrections: pricing::corrections_rev(),
            entries: vec![PersistEntry {
                path: PathBuf::from(r"C:\logs\session.jsonl"),
                mtime_secs: 1_784_600_000,
                mtime_nanos: 123_456_700, // NTFS 100ns precision must survive
                size: 4096,
                offset: 3072,
                days: vec![(739_000, "claude-fable-5".into(), 1.25, 40_000.0)],
                hours: vec![(495_123, "claude-fable-5".into(), 0.75, 24_000.0)],
                unpriced: vec![("mystery-model".into(), 3)],
                probes: vec![
                    PriceProbe::Lookup {
                        key: "claude-fable-5".into(),
                        price: Some(pricing::Price::flat(3.0, 15.0, 0.3, 3.75)),
                    },
                    PriceProbe::Lookup { key: "mystery-model".into(), price: None },
                    PriceProbe::FastMult { key: "claude-fable-5".into(), mult: 2.0 },
                ],
                prefix_head: b"head".to_vec(),
                prefix_tail: b"abcd".to_vec(),
                grok: Some(GrokFileState {
                    stamp: 1234, models: vec!["grok-4".into()],
                    by_pid: [(42, 0)].into(), discard_to_newline: true,
                }),
                codex: None,
                claude: Some(ClaudeFileState {
                    seen: ["msg_1:req_1".into()].into_iter().collect(),
                    seen_mids: [("msg_1".into(), false)].into_iter().collect(),
                }),
                pi_seen: vec!["pi-msg-1".into()],
            }],
        };
        let json = serde_json::to_string(&doc).unwrap();
        let back: PersistFile = serde_json::from_str(&json).unwrap();
        assert_eq!(back.version, doc.version);
        assert_eq!(back.pricing_stamp, doc.pricing_stamp);
        assert_eq!(back.corrections, doc.corrections);
        let (a, b) = (&back.entries[0], &doc.entries[0]);
        assert_eq!(a.path, b.path);
        assert_eq!(a.offset, b.offset);
        assert_eq!((a.mtime_secs, a.mtime_nanos, a.size), (b.mtime_secs, b.mtime_nanos, b.size));
        assert_eq!(a.days, b.days);
        assert_eq!(a.hours, b.hours);
        assert_eq!(a.unpriced, b.unpriced);
        assert_eq!(a.probes, b.probes);
        assert_eq!(a.prefix_head, b.prefix_head);
        assert_eq!(a.prefix_tail, b.prefix_tail);
        assert_eq!(a.grok, b.grok);
        assert_eq!(a.codex.is_none(), b.codex.is_none());
        assert_eq!(
            a.claude.as_ref().map(|s| s.seen.len()),
            b.claude.as_ref().map(|s| s.seen.len())
        );
        assert_eq!(a.pi_seen, b.pi_seen);
    }

    /// A v2 cache (no probes/corrections fields) must not load as v3 —
    /// its entries carry no probes, so a stamp mismatch could never
    /// revalidate them and stale prices would look valid forever.
    #[test]
    fn old_cache_versions_are_discarded() {
        let v2 = r#"{"version":2,"pricing_stamp":"x","entries":[]}"#;
        let doc: PersistFile = serde_json::from_str(v2).unwrap();
        assert_ne!(doc.version, PERSIST_VERSION);
    }

    /// SWE/Penguin + V4.1 Flash baked rates bumped CORRECTIONS_REV. A
    /// cache written under 12 would load without probe replay and keep
    /// unpriced totals if the revision still matched.
    #[test]
    fn stale_corrections_revision_is_not_current() {
        assert!(
            pricing::corrections_rev() >= 13,
            "V4.1 Flash rates must bump CORRECTIONS_REV"
        );
        let stale = r#"{"version":3,"pricing_stamp":"x","corrections":12,"entries":[]}"#;
        let doc: PersistFile = serde_json::from_str(stale).unwrap();
        assert_ne!(
            doc.corrections,
            pricing::corrections_rev(),
            "rev 12 must not match the live corrections revision"
        );
    }

    // ---- Price probes: catalog-refresh revalidation ------------------------

    /// Probes replay against the live catalog: an unknown model recorded as
    /// None still answers None (valid); pretending it had a price fails
    /// validation (that file would re-parse).
    #[test]
    fn price_probes_replay_against_the_catalog() {
        let absent = PriceProbe::Lookup {
            key: "pane-test-model-that-cannot-exist".into(),
            price: None,
        };
        assert!(absent.still_valid());
        let phantom = PriceProbe::Lookup {
            key: "pane-test-model-that-cannot-exist".into(),
            price: Some(pricing::Price::flat(1.0, 2.0, 0.1, 1.0)),
        };
        assert!(!phantom.still_valid());
        // fast_multiplier returns 1.0 for models the supplement doesn't
        // publish a multiplier for.
        let mult = PriceProbe::FastMult {
            key: "pane-test-model-that-cannot-exist".into(),
            mult: 1.0,
        };
        assert!(mult.still_valid());
        let wrong_mult = PriceProbe::FastMult {
            key: "pane-test-model-that-cannot-exist".into(),
            mult: 3.5,
        };
        assert!(!wrong_mult.still_valid());
        // No dated feed entry names this model: an empty fingerprint
        // vouches, a recorded one (the entry since changed/vanished)
        // forces the re-parse.
        let dated = PriceProbe::Dated {
            key: "pane-test-model-that-cannot-exist".into(),
            fingerprint: String::new(),
        };
        assert!(dated.still_valid());
        let stale_dated = PriceProbe::Dated {
            key: "pane-test-model-that-cannot-exist".into(),
            fingerprint: "Some(0)|None|stale;".into(),
        };
        assert!(!stale_dated.still_valid());
    }

    /// cost_for consults dated cards after the lookup probes, so it must
    /// record a Dated probe too — otherwise a `dated_pricing` edit would
    /// leave cached dollars stale.
    #[test]
    fn cost_for_records_a_dated_probe() {
        PROBES.with(|p| *p.borrow_mut() = Some(Vec::new()));
        let p = pricing::Price::flat(1.0, 2.0, 0.1, 1.0);
        let u = pricing::Usage {
            input: 1_000_000.0,
            output: 0.0,
            cache_read: 0.0,
            cache_write_5m: 0.0,
            cache_write_1h: 0.0,
        };
        let _ = cost_for("pane-test-dated-model", &p, &u, 200_000.0, Utc::now());
        let probes = PROBES.with(|p| p.borrow_mut().take()).unwrap_or_default();
        assert!(probes.iter().any(|q| matches!(
            q,
            PriceProbe::Dated { key, .. } if key == "pane-test-dated-model"
        )));
    }

    /// file_days records the pricing questions a parse asked, so the entry
    /// can be revalidated after a catalog refresh without re-reading it.
    #[test]
    fn file_days_records_price_probes() {
        let dir = std::env::temp_dir().join(format!("pane-probe-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("probe-test.jsonl");
        let line = json!({"type": "usage.record", "model": "kimi-code/k3",
            "usage": {"inputOther": 1000.0, "output": 1000.0},
            "usageScope": "turn", "time": 1784208630652i64})
        .to_string();
        fs::write(&path, format!("{line}\n")).unwrap();

        let data = file_days(&path, &mut |line, data| kimi_line(line, data));
        assert!(!data.days.is_empty());
        let probes = cache()
            .lock()
            .unwrap()
            .get(&path)
            .map(|e| e.probes.clone())
            .unwrap_or_default();
        let _ = fs::remove_file(&path);
        assert!(
            probes
                .iter()
                .any(|p| matches!(p, PriceProbe::Lookup { key, .. } if key == "k3")),
            "expected a k3 lookup probe, got {} probes",
            probes.len()
        );
        // Everything just recorded replays valid against the same catalog.
        assert!(probes.iter().all(PriceProbe::still_valid));
    }

    #[test]
    fn oversized_prefix_fingerprint_is_dropped() {
        assert!(clip_fingerprint(vec![1; PREFIX_HEAD + 1], PREFIX_HEAD).is_empty());
        assert_eq!(clip_fingerprint(vec![1, 2, 3], PREFIX_HEAD), vec![1, 2, 3]);
    }

    #[test]
    fn empty_probes_do_not_vouch_for_an_empty_parse() {
        // Failed-open artifact: no events, no questions — must re-parse.
        assert!(!probes_still_vouch(&[], &FileData::default()));
        // A parse that carried its own dollars never asked the catalog.
        let mut data = FileData::default();
        data.days.insert((1, "k3".into()), (1.0, 1000.0));
        assert!(probes_still_vouch(&[], &data));
    }

    #[test]
    fn cache_unchanged_rejects_stale_prices() {
        let dir = std::env::temp_dir().join(format!("pane-cache-gen-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("session.jsonl");
        let line = json!({
            "type": "usage.record",
            "model": "kimi-code/k3",
            "usage": {"inputOther": 1000.0, "output": 0.0},
            "usageScope": "turn",
            "time": 1_784_208_630_652i64
        })
        .to_string();
        fs::write(&path, format!("{line}\n")).unwrap();
        let _ = file_days(&path, &mut |line, data| kimi_line(line, data));
        assert!(cache_unchanged(&path), "fresh parse must look unchanged");

        if let Ok(mut map) = cache().lock() {
            if let Some(e) = map.get_mut(&path) {
                e.gen = e.gen.saturating_add(1);
                e.probes = vec![PriceProbe::Overflow];
            }
        }
        assert!(
            !cache_unchanged(&path),
            "stale generation with dead probes must not take the empty-parser path"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_days_does_not_cache_an_unreadable_path() {
        // A directory has metadata but cannot be read as a file — the
        // previous insert-on-open-failure path would cache empty spend.
        let dir = std::env::temp_dir().join(format!("pane-unreadable-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let data = file_days(&dir, &mut |_, _| {});
        assert!(data.days.is_empty());
        let cached = cache().lock().unwrap().contains_key(&dir);
        let _ = fs::remove_dir_all(&dir);
        assert!(!cached, "unreadable path must not become a cache entry");
    }

    #[test]
    fn file_days_reads_only_the_appended_tail() {
        let dir = std::env::temp_dir().join(format!("pane-jsonl-tail-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("grow.jsonl");
        let line = |tokens: f64| {
            json!({
                "type": "usage.record",
                "model": "kimi-code/k3",
                "usage": {"inputOther": tokens, "output": 0.0},
                "usageScope": "turn",
                "time": 1_784_208_630_652i64
            })
            .to_string()
        };
        fs::write(&path, format!("{}\n", line(1_000.0))).unwrap();
        let first = file_days(&path, &mut |line, data| kimi_line(line, data));
        assert!((tokens_sum(&first) - 1_000.0).abs() < 0.001);

        let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
        use std::io::Write;
        write!(f, "{}\n", line(4_000.0)).unwrap();
        drop(f);

        let second = file_days(&path, &mut |line, data| kimi_line(line, data));
        let _ = fs::remove_dir_all(&dir);
        assert!(
            (tokens_sum(&second) - 5_000.0).abs() < 0.001,
            "appended line must add to the cached prefix, got {}",
            tokens_sum(&second)
        );
    }

    #[test]
    fn file_days_warms_codex_state_on_the_tail() {
        let dir = std::env::temp_dir().join(format!("pane-codex-warm-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("rollout.jsonl");
        let head = vec![
            json!({"timestamp": "2026-09-10T10:00:00Z", "type": "turn_context",
                   "payload": {"model": "gpt-5.6-terra"}})
            .to_string(),
            token_count_line("2026-09-10T10:00:01Z", Some((1_000.0, 100.0)), (1_000.0, 100.0)),
        ];
        fs::write(&path, format!("{}\n{}\n", head[0], head[1])).unwrap();
        let mut st = CodexFileState::default();
        let first = file_days_stateful(&path, &mut |line, data| codex_line(&mut st, line, data));
        assert_eq!(tokens_sum(&first), 1_100.0);

        let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
        use std::io::Write;
        writeln!(
            f,
            "{}",
            token_count_line("2026-09-10T10:00:09Z", None, (1_500.0, 150.0))
        )
        .unwrap();
        drop(f);

        // Production creates a fresh closure state per scan — warmup must
        // refill prev_totals so the cumulative snapshot is a delta.
        let mut st = CodexFileState::default();
        let second = file_days_stateful(&path, &mut |line, data| codex_line(&mut st, line, data));
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(
            tokens_sum(&second),
            1_650.0,
            "tail without warmup would add the full 1650 snapshot (2750)"
        );
    }

    #[test]
    fn file_days_does_not_skip_a_completed_partial_line() {
        let dir = std::env::temp_dir().join(format!("pane-jsonl-partial-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("partial.jsonl");
        let line = |tokens: f64| {
            json!({
                "type": "usage.record",
                "model": "kimi-code/k3",
                "usage": {"inputOther": tokens, "output": 0.0},
                "usageScope": "turn",
                "time": 1_784_208_630_652i64
            })
            .to_string()
        };
        let first_line = line(1_000.0);
        let second_line = line(4_000.0);
        fs::write(&path, format!("{first_line}\n{}", &second_line[..12])).unwrap();
        let first = file_days(&path, &mut |line, data| kimi_line(line, data));
        assert!((tokens_sum(&first) - 1_000.0).abs() < 0.001);
        let cached_size = cache().lock().unwrap().get(&path).map(|e| e.offset).unwrap_or(0);
        assert_eq!(cached_size, first_line.len() as u64 + 1);

        let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
        use std::io::Write;
        write!(f, "{}\n", &second_line[12..]).unwrap();
        drop(f);

        let second = file_days(&path, &mut |line, data| kimi_line(line, data));
        let _ = fs::remove_dir_all(&dir);
        assert!(
            (tokens_sum(&second) - 5_000.0).abs() < 0.001,
            "completed line must be parsed on the next scan, got {}",
            tokens_sum(&second)
        );
    }

    #[test]
    fn file_days_counts_a_final_record_without_newline() {
        let dir = std::env::temp_dir().join(format!("pane-jsonl-final-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("final.jsonl");
        let line = |tokens: f64| {
            json!({
                "type": "usage.record",
                "model": "kimi-code/k3",
                "usage": {"inputOther": tokens, "output": 0.0},
                "usageScope": "turn",
                "time": 1_784_208_630_652i64
            })
            .to_string()
        };
        let first_line = line(1_000.0);
        let second_line = line(4_000.0);
        let third_line = line(2_000.0);
        // Two records, last one without a newline — align must not
        // walk back over the preceding `\n` when the file later grows.
        fs::write(&path, format!("{first_line}\n{second_line}")).unwrap();
        let first = file_days(&path, &mut |line, data| kimi_line(line, data));
        assert!(
            (tokens_sum(&first) - 5_000.0).abs() < 0.001,
            "closed file without a trailing newline must still count, got {}",
            tokens_sum(&first)
        );
        let cached_size = cache().lock().unwrap().get(&path).map(|e| e.offset).unwrap_or(0);
        assert_eq!(cached_size, first_line.len() as u64 + 1 + second_line.len() as u64);

        let again = file_days(&path, &mut |line, data| kimi_line(line, data));
        assert!(
            (tokens_sum(&again) - 5_000.0).abs() < 0.001,
            "unchanged closed file must not double-count, got {}",
            tokens_sum(&again)
        );

        let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
        use std::io::Write;
        write!(f, "\n{third_line}\n").unwrap();
        drop(f);
        let second = file_days(&path, &mut |line, data| kimi_line(line, data));
        let _ = fs::remove_dir_all(&dir);
        assert!(
            (tokens_sum(&second) - 7_000.0).abs() < 0.001,
            "append after a no-newline finale must not re-count the last record, got {}",
            tokens_sum(&second)
        );
    }

    #[test]
    fn claude_checkpoint_drops_a_replay_older_than_warmup() {
        let dir = std::env::temp_dir().join(format!("pane-claude-ckpt-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("session.jsonl");
        let line = |mid: &str, rid: &str, tokens: f64| {
            json!({
                "type": "assistant",
                "timestamp": "2026-07-10T10:00:00Z",
                "requestId": rid,
                "message": {
                    "id": mid,
                    "model": "claude-haiku-4-5",
                    "usage": {"input_tokens": tokens, "output_tokens": 0.0}
                }
            })
            .to_string()
        };
        fs::write(&path, format!("{}\n", line("msg_1", "req_1", 100.0))).unwrap();
        let first = claude_file(&path);
        assert!((tokens_sum(&first) - 100.0).abs() < 0.001);
        assert!(
            cache()
                .lock()
                .unwrap()
                .get(&path)
                .and_then(|e| e.claude.as_ref())
                .is_some_and(|s| s.seen.contains("msg_1:req_1")),
            "claude checkpoint must persist the counted id"
        );

        let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
        use std::io::Write;
        write!(f, "{}\n", line("msg_1", "req_1", 100.0)).unwrap();
        drop(f);
        let second = claude_file(&path);
        let _ = fs::remove_dir_all(&dir);
        assert!(
            (tokens_sum(&second) - 100.0).abs() < 0.001,
            "replay of a checkpointed id must not count twice, got {}",
            tokens_sum(&second)
        );
    }

    #[test]
    fn file_days_aligns_a_legacy_midline_offset() {
        let dir = std::env::temp_dir().join(format!("pane-jsonl-legacy-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("legacy.jsonl");
        let line = |tokens: f64| {
            json!({
                "type": "usage.record",
                "model": "kimi-code/k3",
                "usage": {"inputOther": tokens, "output": 0.0},
                "usageScope": "turn",
                "time": 1_784_208_630_652i64
            })
            .to_string()
        };
        let first_line = line(1_000.0);
        let second_line = line(4_000.0);
        fs::write(&path, format!("{first_line}\n{}", &second_line[..12])).unwrap();
        let first = file_days(&path, &mut |line, data| kimi_line(line, data));
        assert!((tokens_sum(&first) - 1_000.0).abs() < 0.001);

        // Old v4 cache stored the raw EOF (mid-line) and had no fingerprint.
        let incomplete_len = fs::metadata(&path).unwrap().len();
        if let Ok(mut map) = cache().lock() {
            if let Some(e) = map.get_mut(&path) {
                e.offset = incomplete_len;
                e.prefix_head.clear();
                e.prefix_tail.clear();
            }
        }

        let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
        use std::io::Write;
        write!(f, "{}\n", &second_line[12..]).unwrap();
        drop(f);

        let second = file_days(&path, &mut |line, data| kimi_line(line, data));
        let _ = fs::remove_dir_all(&dir);
        assert!(
            (tokens_sum(&second) - 5_000.0).abs() < 0.001,
            "legacy mid-line offset must back up to the previous newline, got {}",
            tokens_sum(&second)
        );
    }

    #[test]
    fn file_days_full_parses_a_larger_rewrite() {
        let dir = std::env::temp_dir().join(format!("pane-jsonl-rewrite-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("rewrite.jsonl");
        let line = |tokens: f64, time: i64| {
            json!({
                "type": "usage.record",
                "model": "kimi-code/k3",
                "usage": {"inputOther": tokens, "output": 0.0},
                "usageScope": "turn",
                "time": time
            })
            .to_string()
        };
        fs::write(&path, format!("{}\n", line(1_000.0, 1_784_208_630_652))).unwrap();
        let first = file_days(&path, &mut |line, data| kimi_line(line, data));
        assert!((tokens_sum(&first) - 1_000.0).abs() < 0.001);
        assert!(
            cache()
                .lock()
                .unwrap()
                .get(&path)
                .is_some_and(|e| !e.prefix_head.is_empty()),
            "prefix fingerprint must be stored"
        );

        // Same-length first line, different clock — the start fingerprint
        // includes the timestamp, so this is not treated as an append.
        fs::write(
            &path,
            format!(
                "{}\n{}\n",
                line(2_000.0, 1_784_208_999_999),
                line(3_000.0, 1_784_208_999_999)
            ),
        )
        .unwrap();
        let second = file_days(&path, &mut |line, data| kimi_line(line, data));
        let _ = fs::remove_dir_all(&dir);
        assert!(
            (tokens_sum(&second) - 5_000.0).abs() < 0.001,
            "larger rewrite must full-parse, got {}",
            tokens_sum(&second)
        );
    }

    #[test]
    fn empty_prefix_fingerprint_still_tails() {
        let dir = std::env::temp_dir().join(format!("pane-jsonl-oldfp-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("grow.jsonl");
        let line = |tokens: f64| {
            json!({
                "type": "usage.record",
                "model": "kimi-code/k3",
                "usage": {"inputOther": tokens, "output": 0.0},
                "usageScope": "turn",
                "time": 1_784_208_630_652i64
            })
            .to_string()
        };
        fs::write(&path, format!("{}\n", line(1_000.0))).unwrap();
        let first = file_days(&path, &mut |line, data| kimi_line(line, data));
        assert!((tokens_sum(&first) - 1_000.0).abs() < 0.001);
        if let Ok(mut map) = cache().lock() {
            if let Some(e) = map.get_mut(&path) {
                e.prefix_head.clear();
                e.prefix_tail.clear();
            }
        }

        let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
        use std::io::Write;
        write!(f, "{}\n", line(4_000.0)).unwrap();
        drop(f);

        let second = file_days(&path, &mut |line, data| kimi_line(line, data));
        let _ = fs::remove_dir_all(&dir);
        assert!(
            (tokens_sum(&second) - 5_000.0).abs() < 0.001,
            "older cache with empty fingerprint must still tail, got {}",
            tokens_sum(&second)
        );
    }

    // ---- Input bounds: oversize lines, huge files, hostile model names ---

    /// A line past MAX_LINE_BYTES is skipped without ever being stored;
    /// the lines around it still parse and the file still caches (a
    /// deliberate skip is not a read failure).
    #[test]
    fn oversize_lines_are_skipped_without_storing() {
        let dir = std::env::temp_dir().join(format!("pane-bigline-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("big-line.jsonl");
        let ok = json!({"type": "usage.record", "model": "kimi-code/k3",
            "usage": {"inputOther": 1000.0, "output": 1000.0},
            "usageScope": "turn", "time": 1784208630652i64})
        .to_string();
        let huge = "x".repeat(MAX_LINE_BYTES + 1024);
        fs::write(&path, format!("{ok}\n{huge}\n{ok}\n")).unwrap();

        let mut seen: Vec<usize> = Vec::new();
        let data = file_days(&path, &mut |line, data| {
            seen.push(line.len());
            kimi_line(line, data);
        });
        let cached = cache().lock().unwrap().contains_key(&path);
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(seen, vec![ok.len(), ok.len()], "overlong line reached the parser");
        assert_eq!(tokens_sum(&data), 4_000.0);
        assert!(cached, "a skipped line must not poison the cache entry");
    }

    /// Files past MAX_LOG_FILE_BYTES are skipped: the walk won't list them,
    /// and a direct-path caller gets nothing (and no cache entry).
    #[test]
    fn huge_log_files_are_skipped() {
        let dir = std::env::temp_dir().join(format!("pane-hugefile-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("small.jsonl"), "{}\n").unwrap();
        let huge_path = dir.join("huge.jsonl");
        let huge = fs::File::create(&huge_path).unwrap();
        huge.set_len(MAX_LOG_FILE_BYTES + 1).unwrap();
        drop(huge);

        let mut out = Vec::new();
        recent_jsonl_files(&dir, &mut out);
        assert!(out.iter().any(|p| p.ends_with("small.jsonl")));
        assert!(!out.iter().any(|p| p.ends_with("huge.jsonl")), "oversize log must not be listed");

        let mut parsed = false;
        let data = file_days(&huge_path, &mut |_, _| parsed = true);
        let cached = cache().lock().unwrap().contains_key(&huge_path);
        let _ = fs::remove_dir_all(&dir);
        assert!(!parsed && data.days.is_empty());
        assert!(!cached, "oversize log must not become a cache entry");
    }

    #[test]
    fn codex_rollout_crossing_file_cap_keeps_its_prefix_and_reads_appends_once() {
        use std::io::Write;

        let home = orca_test_root("large-append");
        let path = write_rollout(&home, "rollout-large.jsonl", 1);
        let files = std::slice::from_ref(&path);
        assert_eq!(tokens_sum(&codex_scan_files(files, &[])), 1_100.0);

        // Extend past the production cap without reading or writing 512 MiB.
        let mut f = fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.seek(SeekFrom::End(0)).unwrap();
        let next = token_count_line("2026-08-18T10:00:02Z", None, (3_000.0, 300.0));
        let tail = format!("\n{next}\n");
        f.write_all(tail.as_bytes()).unwrap();
        let end = f.metadata().unwrap().len();
        f.set_len(MAX_LOG_FILE_BYTES + 1).unwrap();
        assert_eq!(codex_session_files(&home), files);
        assert_eq!(CodexSource::SessionsTree(home.clone()).files(), files);
        let mut ordinary = Vec::new();
        recent_jsonl_files(&home, &mut ordinary);
        assert!(ordinary.is_empty());
        let mut budget = tail.len() as u64;
        let grown = codex_scan_files_bounded(files, &[], &mut budget);
        assert_eq!(budget, 0);
        assert_eq!(tokens_sum(&grown), 3_300.0);
        assert_eq!(cache().lock().unwrap()[&path].offset, end);
        assert_eq!(tokens_sum(&codex_scan_files_bounded(files, &[], &mut budget)), 3_300.0);

        f.set_len(end).unwrap();
        f.seek(SeekFrom::End(0)).unwrap();
        writeln!(f, "{next}").unwrap(); // a replay of the last snapshot
        writeln!(f, "{}", token_count_line("2026-08-18T10:00:03Z", None, (4_000.0, 400.0))).unwrap();
        drop(f);
        let result = codex_scan_files(files, &[]);
        assert_eq!(tokens_sum(&result), 4_400.0);
        assert_eq!(result.days.len(), 1);
        assert_eq!(tokens_sum(&codex_scan_files(files, &[])), 4_400.0);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn codex_backfill_restarts_on_replacement_even_with_matching_prefix_marks() {
        let home = orca_test_root("backfill-replacement");
        let path = write_rollout(&home, "rollout-synced.jsonl", 0);
        let files = std::slice::from_ref(&path);
        let turn = fs::read_to_string(&path).unwrap();
        let prefix = |input| {
            let line = token_count_line("2026-08-18T10:00:01Z", None, (input, 100.0));
            format!("{turn}\n{line}\n{}\n", " ".repeat(PREFIX_TAIL))
        };
        let offset = prefix(1_000.0).len() as u64;
        let write = |tokens, size, mtime| {
            let text = prefix(tokens);
            assert_eq!(text.len() as u64, offset);
            fs::write(&path, text).unwrap();
            let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
            file.set_len(size).unwrap();
            file.set_modified(mtime).unwrap();
        };
        let scan = || {
            let mut budget = offset;
            tokens_sum(&codex_scan_files_bounded(files, &[], &mut budget))
        };
        let start = SystemTime::now() - Duration::from_secs(60);
        let later = start + Duration::from_secs(30);
        let size = MAX_LOG_FILE_BYTES + 2;
        write(1_000.0, size, start);
        assert_eq!(scan(), 1_100.0);
        let marks = read_prefix_marks(&path, offset);
        assert!(will_resume_tail(&path));
        write(2_000.0, size, later);
        assert_eq!(read_prefix_marks(&path, offset), marks);
        assert_eq!(scan(), 2_100.0, "same-size replacement with a new mtime");
        write(3_000.0, size - 1, later);
        assert_eq!(scan(), 3_100.0, "shrink still longer than the checkpoint");
        write(4_000.0, offset, later);
        assert!(!cache_unchanged(&path), "shrink to the exact checkpoint");
        assert_eq!(scan(), 4_100.0);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn codex_backfill_resumes_split_records_and_discards_giant_line_across_restarts() {
        let turn = json!({"type":"turn_context","payload":{"model":"gpt-6.1-sol"}}).to_string();
        let one = token_count_line("2026-12-23T17:00:00Z", Some((100.0, 10.0)), (8_100.0, 10.0));
        let fake = token_count_line("2026-12-23T17:01:00Z", None, (99_000.0, 20.0));
        let two = token_count_line("2026-12-23T17:02:00Z", None, (8_300.0, 20.0));
        let prefix = format!("{turn}\n{one}\n");
        let huge = "x".repeat(MAX_LINE_BYTES + 50);
        let log = format!("{prefix}{huge}{fake}\n{one}\n{two}");
        let mut state = CodexFileState::default();
        let mut data = FileData::default();
        let mut from = 0;
        for limit in [
            prefix.len() - 1, // valid JSON but no newline at the budget boundary
            prefix.len() + MAX_LINE_BYTES + 1,
            prefix.len() + huge.len(), // the next bytes look like a token event
            log.len() - 5,
            log.len(),
        ] {
            let mut remaining = limit as u64 - from;
            let mut bytes = &log.as_bytes()[from as usize..];
            let (ok, end) = parse_codex_chunk(
                &mut bytes, &mut state, &mut data, from, log.len() as u64, &mut remaining,
            );
            assert!(ok);
            assert_eq!(remaining, 0);
            if limit < prefix.len() {
                assert_eq!(tokens_sum(&data), 0.0);
            } else if limit < log.len() {
                assert_eq!(tokens_sum(&data), 110.0);
            }
            from = end;
            state = serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        }
        assert_eq!(from, log.len() as u64);
        assert_eq!(tokens_sum(&data), 320.0);
        assert!(data.days.keys().all(|(_, model)| model == "gpt-6.1-sol"));
    }

    /// A model string longer than MAX_MODEL_KEY can't key the maps (or the
    /// persisted cache): it folds into the fixed overflow bucket while its
    /// dollars and tokens still count.
    #[test]
    fn huge_model_names_fold_into_the_overflow_bucket() {
        let ts = DateTime::from_timestamp_millis(1_784_208_630_652).unwrap();
        let mut data = FileData::default();
        let huge_a = format!("a{}", "x".repeat(10_000));
        let huge_b = format!("b{}", "y".repeat(10_000));
        add_event(&mut data, ts, &huge_a, 1.0, 100.0);
        add_event(&mut data, ts, &huge_b, 2.0, 200.0);
        note_unpriced(&mut data, ts, &huge_a, 50.0);

        // Totals stay exact; only the attribution merged.
        assert_eq!(cost_sum(&data), 3.0);
        assert_eq!(tokens_sum(&data), 350.0);
        assert_eq!(data.days.len(), 1);
        assert!(data.days.keys().all(|(_, m)| m == OVERFLOW_MODEL_KEY));
        assert_eq!(data.unpriced.get(OVERFLOW_MODEL_KEY), Some(&1));
        assert!(data.unpriced.keys().all(|m| m.len() <= MAX_MODEL_KEY));

        // Boundary: 128 chars is admitted, 129 folds.
        let mut b = FileData::default();
        let at_cap = "m".repeat(MAX_MODEL_KEY);
        add_event(&mut b, ts, &at_cap, 1.0, 1.0);
        assert!(b.days.keys().all(|(_, m)| m == &at_cap));
        add_event(&mut b, ts, &"m".repeat(MAX_MODEL_KEY + 1), 1.0, 1.0);
        assert!(b.days.keys().any(|(_, m)| m == OVERFLOW_MODEL_KEY));
    }

    /// One file naming endless distinct models folds everything past
    /// MAX_MODELS_PER_FILE into the overflow bucket.
    #[test]
    fn unique_model_keys_cap_per_file() {
        let ts = DateTime::from_timestamp_millis(1_784_208_630_652).unwrap();
        let mut data = FileData::default();
        for i in 0..MAX_MODELS_PER_FILE + 5 {
            add_event(&mut data, ts, &format!("model-{i}"), 1.0, 1.0);
        }
        // 4096 admitted names plus the single overflow bucket.
        assert_eq!(data.days.len(), MAX_MODELS_PER_FILE + 1);
        let overflow = data
            .days
            .get(&(day_of_utc(ts), OVERFLOW_MODEL_KEY.to_string()))
            .expect("overflow bucket");
        assert_eq!(*overflow, (5.0, 5.0));
        assert_eq!(cost_sum(&data), (MAX_MODELS_PER_FILE + 5) as f64);
    }

    #[test]
    fn corrupt_persist_file_is_rejected_not_panicked() {
        assert!(serde_json::from_str::<PersistFile>("{not json").is_err());
        assert!(serde_json::from_str::<PersistFile>(r#"{"version":1}"#).is_err());
    }

    // ---- Hermes: every route lands on the Hermes card ---------------------

    /// Two billing routes in one session table still produce one Hermes
    /// pile: recorded cost and token totals sum across routes, and each
    /// model keeps its logged name. The route only scopes pricing.
    #[test]
    fn hermes_mixed_routes_all_land_on_the_card() {
        let ev = |model: &str, provider: &str, url: &str, cost: f64, toks: f64| {
            providers::hermes::HermesUsage {
                ts_ms: 1_794_857_000_000,
                start_ms: 1_794_857_000_000,
                model: model.to_string(),
                billing_provider: provider.to_string(),
                billing_base_url: url.to_string(),
                session_id: "s1".into(),
                task: "t".into(),
                input: toks,
                output: 0.0,
                reasoning: 0.0,
                cache_read: 0.0,
                cache_write: 0.0,
                cost_usd: cost,
            }
        };
        let (data, minimax) = hermes_priced(vec![
            ev("MiniMax-M3", "minimax-oauth", "", 2.0, 500.0),
            ev("gpt-5.6", "openrouter", "", 3.0, 700.0),
            // A custom route at MiniMax's host is MiniMax's API too.
            ev("some-model", "custom", "https://api.minimax.io/v1", 1.0, 100.0),
            // A reseller's MiniMax model stays on the app's card.
            ev("minimax/minimax-m4", "openrouter", "", 4.0, 300.0),
        ], true);
        // MiniMax's own API goes to the MiniMax card; the rest stay.
        assert_eq!((cost_sum(&minimax), tokens_sum(&minimax)), (3.0, 600.0));
        assert!(minimax.days.keys().any(|(_, m)| m == "MiniMax-M3"));
        assert_eq!((cost_sum(&data), tokens_sum(&data)), (7.0, 1_000.0));
        assert!(data.days.keys().any(|(_, m)| m == "gpt-5.6"));
        assert!(data.days.keys().any(|(_, m)| m == "minimax/minimax-m4"));

        // A gateway serving the vendor-spelled model under a pasted URL
        // (Hermes labels it `custom`) is the gateway's billing, and so is
        // a `minimax` provider pointed at someone else's host.
        let (data, minimax) = hermes_priced(vec![
            ev("MiniMax-M3.1-Flash", "custom", "https://aihubmix.com/v1", 1.0, 100.0),
            ev("MiniMax-M3.1-Flash", "custom", "https://gateway.example/minimax/v1", 1.0, 100.0),
            ev("MiniMax-M4", "minimax", "https://api.minimaxi.com/v1", 2.0, 200.0),
        ], true);
        assert_eq!((cost_sum(&minimax), tokens_sum(&minimax)), (2.0, 200.0));
        assert_eq!((cost_sum(&data), tokens_sum(&data)), (2.0, 200.0));

        // MiniMax card switched off: every row stays on the Hermes card.
        let (data, minimax) = hermes_priced(vec![ev("MiniMax-M3", "minimax-oauth", "", 2.0, 500.0)], false);
        assert_eq!(tokens_sum(&minimax), 0.0);
        assert_eq!((cost_sum(&data), tokens_sum(&data)), (2.0, 500.0));
    }

    // ---- Codex: child-session replay gate --------------------------------

    #[test]
    fn codex_child_meta_rules() {
        // JSON null / blank strings are absent — a root session declaring
        // `forked_from_id: null` is not a child.
        assert!(!codex_child_meta(&json!({"forked_from_id": null, "parent_thread_id": null})));
        assert!(!codex_child_meta(&json!({"forked_from_id": "  "})));
        assert!(!codex_child_meta(&json!({"session_id": "root"})));
        assert!(codex_child_meta(&json!({"forked_from_id": "abc"})));
        assert!(codex_child_meta(&json!({"parent_thread_id": "abc"})));
        assert!(codex_child_meta(&json!({"thread_source": "subagent"})));
        assert!(codex_child_meta(&json!({"source": {"subagent": {"thread_spawn": {}}}})));
        assert!(!codex_child_meta(&json!({"source": {"subagent": null}})));
    }

    fn codex_run(lines: &[String]) -> FileData {
        let mut st = CodexFileState::default();
        let mut data = FileData::default();
        for line in lines {
            codex_line(&mut st, line, &mut data);
        }
        data
    }

    fn codex_scan_files(files: &[PathBuf], api_key_roots: &[PathBuf]) -> FileData {
        let mut budget = CODEX_BACKFILL_BYTES;
        codex_scan_files_bounded(files, api_key_roots, &mut budget)
    }

    fn token_count_line(ts: &str, last: Option<(f64, f64)>, total: (f64, f64)) -> String {
        let mut info = json!({
            "total_token_usage": {"input_tokens": total.0, "output_tokens": total.1,
                                  "total_tokens": total.0 + total.1}
        });
        if let Some((i, o)) = last {
            info["last_token_usage"] =
                json!({"input_tokens": i, "output_tokens": o, "total_tokens": i + o});
        }
        json!({"timestamp": ts, "type": "event_msg",
               "payload": {"type": "token_count", "info": info}})
        .to_string()
    }

    #[test]
    fn codex_replay_gate_skips_child_history() {
        let spawn_epoch = chrono::DateTime::parse_from_rfc3339("2026-07-10T10:00:00Z")
            .unwrap()
            .timestamp();
        let lines = vec![
            // The child's own session_meta, then the replayed parent history:
            // token_counts with rewritten (fresh) timestamps and a replayed
            // task_started still carrying the parent's old started_at.
            json!({"timestamp": "2026-07-10T10:00:00Z", "type": "session_meta",
                   "payload": {"parent_thread_id": "abc", "thread_source": "subagent"}})
            .to_string(),
            json!({"timestamp": "2026-07-10T10:00:00Z", "type": "turn_context",
                   "payload": {"model": "gpt-5.6-terra"}})
            .to_string(),
            token_count_line("2026-07-10T10:00:01Z", Some((50_000.0, 5_000.0)), (50_000.0, 5_000.0)),
            json!({"timestamp": "2026-07-10T10:00:02Z", "type": "event_msg",
                   "payload": {"type": "task_started", "started_at": spawn_epoch - 3600}})
            .to_string(),
            token_count_line("2026-07-10T10:00:03Z", Some((30_000.0, 3_000.0)), (80_000.0, 8_000.0)),
            // First live turn: started_at at/after the child's creation.
            json!({"timestamp": "2026-07-10T10:00:05Z", "type": "event_msg",
                   "payload": {"type": "task_started", "started_at": spawn_epoch + 5}})
            .to_string(),
            token_count_line("2026-07-10T10:00:09Z", Some((1_000.0, 100.0)), (81_000.0, 8_100.0)),
        ];
        let data = codex_run(&lines);
        // Only the live turn counts — 88k replayed tokens stay out.
        assert_eq!(tokens_sum(&data), 1_100.0);
        assert!(data.unpriced.is_empty());
    }

    #[test]
    fn codex_root_session_with_null_parent_counts_normally() {
        let lines = vec![
            json!({"timestamp": "2026-07-10T10:00:00Z", "type": "session_meta",
                   "payload": {"forked_from_id": null, "parent_thread_id": null}})
            .to_string(),
            json!({"timestamp": "2026-07-10T10:00:00Z", "type": "turn_context",
                   "payload": {"model": "gpt-5.6-terra"}})
            .to_string(),
            token_count_line("2026-07-10T10:00:01Z", Some((1_000.0, 100.0)), (1_000.0, 100.0)),
        ];
        assert_eq!(tokens_sum(&codex_run(&lines)), 1_100.0);
    }

    #[test]
    fn auto_review_fallback_follows_ccusage_timeline() {
        assert_eq!(auto_review_fallback_date("2026-08-13"), "gpt-5.5");
        assert_eq!(auto_review_fallback_date("2026-04-23"), "gpt-5.5");
        assert_eq!(auto_review_fallback_date("2026-04-22"), "gpt-5.4");
        assert_eq!(auto_review_fallback_date("2025-08-01"), "gpt-5");
        assert_eq!(auto_review_fallback_date("nope"), "gpt-5");
    }

    #[test]
    fn codex_auto_review_keeps_its_name_in_the_breakdown() {
        let lines = vec![
            json!({"timestamp": "2026-08-13T10:00:00Z", "type": "turn_context",
                   "payload": {"model": "codex-auto-review"}})
            .to_string(),
            token_count_line("2026-08-13T10:00:01Z", Some((1_000.0, 100.0)), (1_000.0, 100.0)),
        ];
        let data = codex_run(&lines);
        let models: Vec<&str> = data.days.keys().map(|(_, m)| m.as_str()).collect();
        assert_eq!(models, vec!["codex-auto-review"]);
        assert!(cost_sum(&data) > 0.0);
        assert!(data.unpriced.is_empty());
    }

    /// From the free cutoff, post-cutoff auto-review events land under a
    /// tagged key (priced identically — the card's login zeroes it at
    /// settle); pre-cutoff events keep the plain key.
    #[test]
    fn codex_auto_review_tags_only_after_the_free_cutoff() {
        let tagged = format!("codex-auto-review{AUTO_REVIEW_FREE_TAG}");
        let turn = json!({"timestamp": "2026-10-06T07:00:00Z", "type": "turn_context",
                          "payload": {"model": "codex-auto-review"}})
        .to_string();

        let pre = codex_run(&[
            turn.clone(),
            token_count_line("2026-10-06T07:12:59Z", Some((1_000.0, 100.0)), (1_000.0, 100.0)),
        ]);
        assert!(pre.days.keys().all(|(_, m)| m == "codex-auto-review"));
        assert!(cost_sum(&pre) > 0.0);

        let post = codex_run(&[
            turn,
            token_count_line("2026-10-06T07:13:00Z", Some((1_000.0, 100.0)), (1_000.0, 100.0)),
        ]);
        assert!(post.days.keys().all(|(_, m)| *m == tagged));
        // Same pricing — the tag only marks who may zero it.
        assert_eq!(cost_sum(&pre), cost_sum(&post));
    }

    /// A normal model after the cutoff is never tagged.
    #[test]
    fn codex_non_auto_review_never_gets_the_free_tag() {
        let data = codex_run(&[
            json!({"timestamp": "2026-10-07T10:00:00Z", "type": "turn_context",
                   "payload": {"model": "gpt-5.5"}})
            .to_string(),
            token_count_line("2026-10-07T10:00:01Z", Some((1_000.0, 100.0)), (1_000.0, 100.0)),
        ]);
        assert!(data.days.keys().all(|(_, m)| m == "gpt-5.5"));
        assert!(cost_sum(&data) > 0.0);
    }

    /// ChatGPT card: a same-day plain pre-cutoff entry and a tagged
    /// post-cutoff entry merge into one row — cost keeps only the
    /// pre-cutoff part, tokens sum, hours settle the same way.
    #[test]
    fn settle_auto_review_chatgpt_keeps_tokens_drops_cost() {
        let tagged = format!("codex-auto-review{AUTO_REVIEW_FREE_TAG}");
        let now = Utc::now();
        let mut d = FileData::default();
        add_event(&mut d, now, "codex-auto-review", 2.0, 1_000.0);
        add_event(&mut d, now, &tagged, 3.0, 2_000.0);

        settle_auto_review(&mut d, true);
        let day = day_of_utc(now);
        let hour = now.timestamp().div_euclid(3600);
        assert_eq!(
            d.days.get(&(day, "codex-auto-review".to_string())),
            Some(&(2.0, 3_000.0))
        );
        assert_eq!(
            d.hours.get(&(hour, "codex-auto-review".to_string())),
            Some(&(2.0, 3_000.0))
        );
        assert!(!d.days.keys().any(|(_, m)| m.contains(AUTO_REVIEW_FREE_TAG)));
        assert!(!d.hours.keys().any(|(_, m)| m.contains(AUTO_REVIEW_FREE_TAG)));
    }

    /// API-key card: same merge, but the post-cutoff cost stays.
    #[test]
    fn settle_auto_review_apikey_keeps_cost() {
        let tagged = format!("codex-auto-review{AUTO_REVIEW_FREE_TAG}");
        let now = Utc::now();
        let mut d = FileData::default();
        add_event(&mut d, now, "codex-auto-review", 2.0, 1_000.0);
        add_event(&mut d, now, &tagged, 3.0, 2_000.0);

        settle_auto_review(&mut d, false);
        let day = day_of_utc(now);
        assert_eq!(
            d.days.get(&(day, "codex-auto-review".to_string())),
            Some(&(5.0, 3_000.0))
        );
        assert!(!d.days.keys().any(|(_, m)| m.contains(AUTO_REVIEW_FREE_TAG)));
    }

    /// A session that records its ChatGPT login (`creator_account_id` in
    /// its own session_meta) is free outright from the cutoff — no tagged
    /// key needed. Without the marker it still tags for the folder's login
    /// to settle; pre-cutoff history keeps its price either way.
    #[test]
    fn codex_auto_review_free_when_session_records_chatgpt_login() {
        let tagged = format!("codex-auto-review{AUTO_REVIEW_FREE_TAG}");
        let meta = |id: &str| {
            json!({"timestamp": "2026-10-07T10:00:00Z", "type": "session_meta",
                   "payload": {"creator_account_id": id}})
            .to_string()
        };
        let turn = json!({"timestamp": "2026-10-07T10:00:00Z", "type": "turn_context",
                          "payload": {"model": "codex-auto-review"}})
        .to_string();
        let tc = |ts: &str| {
            token_count_line(ts, Some((1_000.0, 100.0)), (1_000.0, 100.0))
        };

        let proven = codex_run(&[meta("acct-1"), turn.clone(), tc("2026-10-07T10:00:01Z")]);
        assert!(proven.days.keys().all(|(_, m)| m == "codex-auto-review"));
        assert_eq!(cost_sum(&proven), 0.0);
        assert_eq!(tokens_sum(&proven), 1_100.0);

        let unknown = codex_run(&[meta(""), turn.clone(), tc("2026-10-07T10:00:01Z")]);
        assert!(unknown.days.keys().all(|(_, m)| *m == tagged));
        assert!(cost_sum(&unknown) > 0.0);

        let pre = codex_run(&[meta("acct-1"), turn, tc("2026-10-06T07:12:59Z")]);
        assert!(pre.days.keys().all(|(_, m)| m == "codex-auto-review"));
        assert!(cost_sum(&pre) > 0.0);
    }

    /// codex_scan_files settles each file's unproven auto-review by the
    /// folder it was read from: a file under an API-key root keeps its
    /// cost, one anywhere else drops to $0. Tokens survive either way.
    #[test]
    fn codex_scan_files_settles_by_each_files_source_root() {
        let root_a = orca_test_root("settle-a");
        let root_b = orca_test_root("settle-b");
        let write_ar = |root: &Path, name: &str, last: f64| -> PathBuf {
            fs::create_dir_all(root).unwrap();
            let file = root.join(name);
            fs::write(
                &file,
                [
                    json!({"timestamp": "2026-10-07T10:00:00Z", "type": "session_meta",
                           "payload": {"id": "t-1"}})
                    .to_string(),
                    json!({"timestamp": "2026-10-07T10:00:00Z", "type": "turn_context",
                           "payload": {"model": "codex-auto-review"}})
                    .to_string(),
                    token_count_line(
                        "2026-10-07T10:00:01Z",
                        Some((last, last / 10.0)),
                        (last, last / 10.0),
                    ),
                ]
                .join("\n"),
            )
            .unwrap();
            file
        };
        let a_file = write_ar(&root_a, "rollout-a.jsonl", 10_000.0);
        let b_file = write_ar(&root_b, "rollout-b.jsonl", 20_000.0);

        // Only root A is an API-key login.
        let a_only = codex_scan_files(std::slice::from_ref(&a_file), &[root_a.clone()]);
        let priced = cost_sum(&a_only);
        assert!(priced > 0.0);

        let both = codex_scan_files(&[a_file, b_file], &[root_a.clone()]);
        assert_eq!(cost_sum(&both), priced);
        assert_eq!(tokens_sum(&both), 33_000.0);
        assert!(both
            .days
            .keys()
            .all(|(_, m)| m == "codex-auto-review"));

        let _ = fs::remove_dir_all(&root_a);
        let _ = fs::remove_dir_all(&root_b);
    }

    /// A $0 model survives the model breakdown on token share instead of
    /// cost share — under 5% of window tokens it folds into "Other".
    #[test]
    fn finalize_models_keeps_zero_cost_model_on_token_share() {
        let named = finalize_models(
            HashMap::from([
                ("gpt-5.5".to_string(), (1.0, 1_000.0)),
                ("codex-auto-review".to_string(), (0.0, 10_000.0)),
            ]),
            1.0,
        );
        assert_eq!(named.len(), 2);
        assert!(named.iter().all(|m| m.model != "Other"));

        // Under 5% of window tokens still folds into Other.
        let named = finalize_models(
            HashMap::from([
                ("gpt-5.5".to_string(), (1.0, 1_000_000.0)),
                ("codex-auto-review".to_string(), (0.0, 1_000.0)),
            ]),
            1.0,
        );
        assert_eq!(named.len(), 2);
        assert_eq!(named[1].model, "Other");
        assert_eq!(named[1].tokens, 1_000.0);

        // No name cap: five paid names plus a $0 model on a 5% token
        // share all stay named — nothing is left for "Other".
        let mut raw: HashMap<String, (f64, f64)> = (0..5)
            .map(|i| (format!("paid-{i}"), (0.2, 100.0)))
            .collect();
        raw.insert("codex-auto-review".to_string(), (0.0, 50_000.0));
        let named = finalize_models(raw, 1.0);
        assert_eq!(named.len(), 6);
        assert!(named.iter().all(|m| m.model != "Other"));
    }

    /// Every model at $100+ is named even under a 5% share; only the
    /// cheaper tail folds into "Other", while a $0 model can still be
    /// named on token share.
    #[test]
    fn finalize_models_names_every_model_over_100_usd() {
        let named = finalize_models(
            HashMap::from([
                ("a".to_string(), (2_800.0, 1_000.0)),
                ("b".to_string(), (174.0, 1_000.0)),
                ("c".to_string(), (101.0, 1_000.0)),
                ("d".to_string(), (100.0, 1_000.0)),
                ("e".to_string(), (99.99, 1_000.0)),
                ("f".to_string(), (10.0, 1_000.0)),
                // $0 but 750/6750 ≈ 11% of window tokens — stays named.
                ("free-model".to_string(), (0.0, 750.0)),
            ]),
            3_600.0,
        );
        assert_eq!(named.len(), 6);
        for (i, m) in ["a", "b", "c", "d", "free-model"].iter().enumerate() {
            assert_eq!(named[i].model, *m);
        }
        assert_eq!(named[5].model, "Other");
        assert!((named[5].cost - 109.99).abs() < 1e-9);
        assert_eq!(named[5].tokens, 2_000.0);
    }

    #[test]
    fn codex_stale_snapshot_reemission_skipped() {
        let lines = vec![
            json!({"timestamp": "2026-07-10T10:00:00Z", "type": "turn_context",
                   "payload": {"model": "gpt-5.6-terra"}})
            .to_string(),
            token_count_line("2026-07-10T10:00:01Z", Some((1_000.0, 100.0)), (1_000.0, 100.0)),
            // Same cumulative totals re-emitted (Codex does this) — not new
            // usage even though it repeats a last_token_usage.
            token_count_line("2026-07-10T10:00:02Z", Some((1_000.0, 100.0)), (1_000.0, 100.0)),
        ];
        assert_eq!(tokens_sum(&codex_run(&lines)), 1_100.0);
    }

    #[test]
    fn codex_totals_delta_when_last_usage_absent() {
        let lines = vec![
            json!({"timestamp": "2026-07-10T10:00:00Z", "type": "turn_context",
                   "payload": {"model": "gpt-5.6-terra"}})
            .to_string(),
            token_count_line("2026-07-10T10:00:01Z", None, (1_000.0, 100.0)),
            token_count_line("2026-07-10T10:00:02Z", None, (3_000.0, 300.0)),
        ];
        // 1100 from the first cumulative snapshot, 2200 recovered as a delta.
        assert_eq!(tokens_sum(&codex_run(&lines)), 3_300.0);
    }

    // ---- Codex: Orca-managed homes ---------------------------------------

    fn orca_test_root(tag: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!("pane-orca-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        base
    }

    /// A rollout file under home/sessions/<date>/, `turns` cumulative
    /// token_count snapshots. More turns = a bigger file, which is also
    /// how the real mirror's "resumed further" copies look.
    fn write_rollout(home: &Path, name: &str, turns: usize) -> PathBuf {
        let dir = home.join("sessions/2026/08/18");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join(name);
        let mut lines = vec![json!({"timestamp": "2026-08-18T10:00:00Z", "type": "turn_context",
                                    "payload": {"model": "gpt-5.6-sol"}})
        .to_string()];
        for t in 1..=turns {
            let last = 1_000.0 * t as f64;
            lines.push(token_count_line(
                &format!("2026-08-18T10:00:{t:02}Z"),
                Some((last, last / 10.0)),
                (last, last / 10.0),
            ));
        }
        fs::write(&file, lines.join("\n")).unwrap();
        file
    }

    /// auth.json naming `account_id`, with the id_token's ChatGPT claim
    /// matching like a real Codex login's.
    fn write_codex_auth(home: &Path, account_id: &str) {
        use base64::Engine;
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
            serde_json::to_vec(&json!({
                "https://api.openai.com/auth": {"chatgpt_account_id": account_id},
                "email": "e@corp.com"}))
            .unwrap(),
        );
        let doc = json!({"tokens": {"account_id": account_id,
            "id_token": format!("x.{payload}.y"),
            "access_token": "a", "refresh_token": "r"}});
        fs::write(home.join("auth.json"), doc.to_string()).unwrap();
    }

    /// A session that only exists in Orca's runtime home lands on the
    /// default Codex card.
    #[test]
    fn codex_orca_runtime_sessions_count_on_the_default_card() {
        let base = orca_test_root("runtime");
        let default_home = base.join("default");
        let runtime = base.join("orca/codex-runtime-home/home");
        let orca_file = write_rollout(&runtime, "rollout-2026-08-18T10-00-00-aaaa.jsonl", 1);

        let plan = codex_files_plan(
            1,
            vec![(0, CodexSource::Home(default_home)), (0, CodexSource::Home(runtime))],
        );
        assert_eq!(plan[0], vec![orca_file]);
        assert_eq!(tokens_sum(&codex_scan_files(&plan[0], &[])), 1_100.0);
        let _ = fs::remove_dir_all(&base);
    }

    /// The same rollout mirrored into the default home and Orca's runtime
    /// home is counted once; the larger (resumed further) copy wins.
    #[test]
    fn codex_orca_mirror_dedupes_by_name_largest_wins() {
        let base = orca_test_root("dedup");
        let default_home = base.join("default");
        let runtime = base.join("orca/codex-runtime-home/home");
        let name = "rollout-2026-08-18T10-00-00-bbbb.jsonl";
        let default_file = write_rollout(&default_home, name, 1);
        let orca_file = write_rollout(&runtime, name, 3);

        let plan = codex_files_plan(
            1,
            vec![
                (0, CodexSource::Home(default_home.clone())),
                (0, CodexSource::Home(runtime.clone())),
            ],
        );
        // One winner, the larger Orca copy — its three turns scan to 6600;
        // 1100 would mean the default copy won, 7700 both counted.
        assert_eq!(plan[0], vec![orca_file.clone()]);
        assert_eq!(tokens_sum(&codex_scan_files(&plan[0], &[])), 6_600.0);

        // Equal-size copies: the earlier (default) home wins the tie.
        let orca_file2 = write_rollout(&runtime, "rollout-2026-08-18T11-00-00-cccc.jsonl", 2);
        let default_file2 =
            write_rollout(&default_home, "rollout-2026-08-18T11-00-00-cccc.jsonl", 2);
        assert_eq!(
            fs::metadata(&orca_file2).unwrap().len(),
            fs::metadata(&default_file2).unwrap().len()
        );
        let plan = codex_files_plan(
            1,
            vec![
                (0, CodexSource::Home(default_home.clone())),
                (0, CodexSource::Home(runtime.clone())),
            ],
        );
        // And the round-one larger copy still wins over the smaller one.
        assert!(plan[0].contains(&orca_file));
        assert!(plan[0].contains(&default_file2));
        assert!(!plan[0].contains(&orca_file2));
        assert!(!plan[0].contains(&default_file));
        let _ = fs::remove_dir_all(&base);
    }

    /// Orca account homes route by auth.json identity: default's account →
    /// the default card, a discovered extra's → that card, anything else →
    /// skipped (never becomes a card of its own).
    #[test]
    fn codex_orca_account_attribution() {
        let base = orca_test_root("attr");
        let as_default = base.join("as-default");
        let as_extra = base.join("as-extra");
        let unknown = base.join("unknown");
        let anonymous = base.join("anonymous");
        for d in [&as_default, &as_extra, &unknown, &anonymous] {
            fs::create_dir_all(d).unwrap();
        }
        write_codex_auth(&as_default, "acct-default");
        write_codex_auth(&as_extra, "acct-work");
        write_codex_auth(&unknown, "acct-stranger");
        // anonymous has no auth.json at all.

        let extras = vec!["acct-work".to_string()];
        assert_eq!(orca_account_card(&as_default, Some("acct-default"), &extras), Some(0));
        assert_eq!(orca_account_card(&as_extra, Some("acct-default"), &extras), Some(1));
        assert_eq!(orca_account_card(&unknown, Some("acct-default"), &extras), None);
        assert_eq!(orca_account_card(&anonymous, Some("acct-default"), &extras), None);
        let _ = fs::remove_dir_all(&base);
    }

    /// The runtime home gets the same identity routing as account homes:
    /// a login matching an extra card lands there. An unreadable or
    /// unknown identity falls back to the default card only when
    /// CODEX_HOME is unset (card 0 is really `~/.codex` then) — with it
    /// set, the home is skipped instead of credited to a foreign card.
    #[test]
    fn codex_orca_runtime_follows_its_own_identity() {
        let base = orca_test_root("runtimeid");
        let as_extra = base.join("runtime-extra");
        let unknown = base.join("runtime-unknown");
        let anonymous = base.join("runtime-anon");
        for d in [&as_extra, &unknown, &anonymous] {
            fs::create_dir_all(d).unwrap();
        }
        write_codex_auth(&as_extra, "acct-work");
        write_codex_auth(&unknown, "acct-stranger");
        // anonymous has no auth.json at all.

        let extras = vec!["acct-work".to_string()];
        assert_eq!(
            orca_runtime_card(&as_extra, Some("acct-default"), &extras, false),
            Some(1)
        );
        assert_eq!(
            orca_runtime_card(&unknown, Some("acct-default"), &extras, false),
            None
        );
        assert_eq!(
            orca_runtime_card(&unknown, Some("acct-default"), &extras, true),
            Some(0)
        );
        assert_eq!(
            orca_runtime_card(&anonymous, Some("acct-default"), &extras, true),
            Some(0)
        );
        assert_eq!(
            orca_runtime_card(&anonymous, Some("acct-default"), &extras, false),
            None
        );
        let _ = fs::remove_dir_all(&base);
    }

    /// Attribution compares full account ids: two ids sharing the hash8
    /// the card id is minted from must not cross-match.
    #[test]
    fn codex_orca_full_ids_never_collide_on_hash8() {
        let base = orca_test_root("collide");
        let home = base.join("home");
        fs::create_dir_all(&home).unwrap();
        write_codex_auth(&home, "abcdefgh-2222");

        // Sanity: the card ids really do collide on hash8.
        assert_eq!(
            providers::codex::card_id_of("abcdefgh-1111"),
            providers::codex::card_id_of("abcdefgh-2222")
        );
        let extras = vec!["abcdefgh-1111".to_string()];
        assert_eq!(orca_account_card(&home, Some("acct-default"), &extras), None);
        let _ = fs::remove_dir_all(&base);
    }

    /// With no Orca dir present the file plan is exactly the old single-home
    /// listing.
    #[test]
    fn codex_files_plan_without_orca_is_unchanged() {
        let base = orca_test_root("plain");
        let default_home = base.join("default");
        let f1 = write_rollout(&default_home, "rollout-2026-08-18T10-00-00-dddd.jsonl", 1);
        let f2 = write_rollout(&default_home, "rollout-2026-08-18T10-30-00-eeee.jsonl", 1);

        let plan = codex_files_plan(1, vec![(0, CodexSource::Home(default_home.clone()))]);
        let mut expected = codex_session_files(&default_home);
        expected.sort();
        assert_eq!(plan[0], expected);
        assert_eq!(plan[0], {
            let mut v = vec![f1, f2];
            v.sort();
            v
        });
        let _ = fs::remove_dir_all(&base);
    }

    /// CODEX_HOME pointing at Orca's runtime home (same dir spelled
    /// differently) must not scan the tree twice.
    #[test]
    fn codex_home_equal_to_orca_runtime_scans_once() {
        let base = orca_test_root("samehome");
        let runtime = base.join("orca/codex-runtime-home/home");
        let file = write_rollout(&runtime, "rollout-2026-08-18T10-00-00-ffff.jsonl", 1);

        let plan = codex_files_plan(
            1,
            vec![(0, CodexSource::Home(runtime.clone())), (0, CodexSource::Home(runtime.join(".")))],
        );
        assert_eq!(plan[0], vec![file]);
        assert_eq!(tokens_sum(&codex_scan_files(&plan[0], &[])), 1_100.0);
        let _ = fs::remove_dir_all(&base);
    }

    // ---- Codex: user-added session folders (#256) ------------------------

    /// A synced `~/.codex` copy (sessions/ inside) lands on the default
    /// card like any other home.
    #[test]
    fn codex_extra_home_folder_counts_on_the_default_card() {
        let base = orca_test_root("extrahome");
        let default_home = base.join("default");
        let extra = base.join("synced-mac-codex");
        let file = write_rollout(&extra, "rollout-2026-08-18T10-00-00-1111.jsonl", 1);

        assert!(matches!(codex_extra_dir_source(extra.clone()), CodexSource::Home(_)));
        let plan = codex_files_plan(
            1,
            vec![(0, CodexSource::Home(default_home)), (0, CodexSource::Home(extra))],
        );
        assert_eq!(plan[0], vec![file]);
        assert_eq!(tokens_sum(&codex_scan_files(&plan[0], &[])), 1_100.0);
        let _ = fs::remove_dir_all(&base);
    }

    /// A bare sessions tree is scanned recursively but only rollout-*
    /// files count — a copied auth.json-adjacent .jsonl stays out.
    #[test]
    fn codex_sessions_tree_ignores_non_rollout_files() {
        let base = orca_test_root("tree");
        let tree = base.join("mac-sessions");
        let dir = tree.join("2026/08/18");
        fs::create_dir_all(&dir).unwrap();
        let keep = dir.join("rollout-2026-08-18T10-00-00-2222.jsonl");
        fs::write(
            &keep,
            [
                json!({"timestamp": "2026-08-18T10:00:00Z", "type": "turn_context",
                       "payload": {"model": "gpt-5.6-sol"}}).to_string(),
                token_count_line("2026-08-18T10:00:01Z", Some((1_000.0, 100.0)), (1_000.0, 100.0)),
            ]
            .join("\n"),
        )
        .unwrap();
        fs::write(dir.join("notes.jsonl"), "{\"junk\":true}").unwrap();
        fs::write(tree.join("auth.json"), "{}").unwrap();

        assert!(matches!(
            codex_extra_dir_source(tree.clone()),
            CodexSource::SessionsTree(_)
        ));
        let plan = codex_files_plan(1, vec![(0, CodexSource::SessionsTree(tree))]);
        assert_eq!(plan[0], vec![keep]);
        assert_eq!(tokens_sum(&codex_scan_files(&plan[0], &[])), 1_100.0);
        let _ = fs::remove_dir_all(&base);
    }

    /// The same rollout name in the default home and an extra folder is
    /// counted once; the extra folder ranks last so a larger synced copy
    /// still wins but equal copies keep the default's.
    #[test]
    fn codex_extra_folder_dedupes_against_default_home() {
        let base = orca_test_root("extradedup");
        let default_home = base.join("default");
        let extra = base.join("synced");
        let name = "rollout-2026-08-18T10-00-00-3333.jsonl";
        let default_file = write_rollout(&default_home, name, 1);
        let extra_file = write_rollout(&extra, name, 2);

        let plan = codex_files_plan(
            1,
            vec![
                (0, CodexSource::Home(default_home.clone())),
                (0, CodexSource::SessionsTree(extra.clone())),
            ],
        );
        // Larger synced copy wins once — 3300 tokens, never 1100 + 3300.
        assert_eq!(plan[0], vec![extra_file]);
        assert_eq!(tokens_sum(&codex_scan_files(&plan[0], &[])), 3_300.0);
        assert!(!plan[0].contains(&default_file));
        let _ = fs::remove_dir_all(&base);
    }

    /// Synced copies keep the rollout's uuid but gain conflict suffixes
    /// (Syncthing `.sync-conflict-…`, OneDrive `-DESKTOP-X`, `… (1)`), so
    /// dedup keys on the uuid, not the file name: same uuid = one count,
    /// largest copy wins.
    #[test]
    fn codex_dedup_keys_on_session_uuid_across_conflict_names() {
        let base = orca_test_root("uuidconflict");
        let default_home = base.join("default");
        let extra = base.join("synced");
        let uuid = "01a10d4d-8547-7dd1-b4dd-3335af230003";
        let default_file = write_rollout(
            &default_home,
            &format!("rollout-2026-10-05T23-22-26-{uuid}.jsonl"),
            1,
        );
        // Conflict copies with ever-larger contents (2, 3, 4 turns) —
        // all bigger than the default home's single turn.
        let mut conflict_files = Vec::new();
        for (i, name) in [
            format!("rollout-2026-10-05T23-22-26-{uuid}.sync-conflict-20261005-123456-ABCDEFG.jsonl"),
            format!("rollout-2026-10-05T23-22-26-{uuid}-DESKTOP-X.jsonl"),
            format!("rollout-2026-10-05T23-22-26-{uuid} (1).jsonl"),
        ]
        .iter()
        .enumerate()
        {
            conflict_files.push(write_rollout(&extra, name, 2 + i));
        }
        let biggest = conflict_files.last().unwrap().clone();

        let plan = codex_files_plan(
            1,
            vec![
                (0, CodexSource::Home(default_home.clone())),
                (0, CodexSource::SessionsTree(extra.clone())),
            ],
        );
        // One session across four names → one winner: the largest copy.
        assert_eq!(plan[0], vec![biggest.clone()]);
        assert!(!plan[0].contains(&default_file));
        let expected = tokens_sum(&codex_scan_files(std::slice::from_ref(&biggest), &[]));
        assert_eq!(tokens_sum(&codex_scan_files(&plan[0], &[])), expected);
        let _ = fs::remove_dir_all(&base);
    }

    /// Config hygiene: relative paths, missing dirs, non-strings and
    /// duplicates are dropped; the list caps at 10.
    #[test]
    fn codex_extra_dirs_rejects_bad_entries() {
        let base = orca_test_root("dirs");
        let real = base.join("real");
        fs::create_dir_all(&real).unwrap();
        let real_str = real.to_string_lossy().to_string();
        let raw = json!([
            "relative/path",          // not absolute
            base.join("missing").to_string_lossy(), // doesn't exist
            real_str.clone(),
            real_str.clone(),         // duplicate
            "  ",                     // blank
            42,                       // not a string
        ]);
        assert_eq!(codex_extra_dirs_from(&raw), vec![real.clone()]);
        assert_eq!(codex_extra_dirs_from(&json!(null)), Vec::<PathBuf>::new());
        // Cap at 10.
        let many = json!((0..15).map(|_| real_str.clone()).collect::<Vec<_>>());
        assert_eq!(codex_extra_dirs_from(&many).len(), 1); // all dupes of `real`
        let mut distinct = Vec::new();
        for i in 0..12 {
            let d = base.join(format!("d{i}"));
            fs::create_dir_all(&d).unwrap();
            distinct.push(d.to_string_lossy().to_string());
        }
        assert_eq!(codex_extra_dirs_from(&json!(distinct)).len(), 10);
        let _ = fs::remove_dir_all(&base);
    }

    /// An extra folder whose auth.json names a discovered extra account
    /// routes to that card; the default login and anything unknown or
    /// auth-less land on the default card.
    #[test]
    fn codex_extra_dir_attribution() {
        let base = orca_test_root("extrattr");
        let as_default = base.join("as-default");
        let as_extra = base.join("as-extra");
        let unknown = base.join("unknown");
        let anonymous = base.join("anonymous");
        for d in [&as_default, &as_extra, &unknown, &anonymous] {
            fs::create_dir_all(d.join("sessions")).unwrap();
        }
        write_codex_auth(&as_default, "acct-default");
        write_codex_auth(&as_extra, "acct-work");
        write_codex_auth(&unknown, "acct-stranger");

        let extras = vec!["acct-work".to_string()];
        let home = |d: &PathBuf| CodexSource::Home(d.clone());
        assert_eq!(extra_dir_card(&home(&as_default), Some("acct-default"), &extras), 0);
        assert_eq!(extra_dir_card(&home(&as_extra), Some("acct-default"), &extras), 1);
        assert_eq!(extra_dir_card(&home(&unknown), Some("acct-default"), &extras), 0);
        assert_eq!(extra_dir_card(&home(&anonymous), Some("acct-default"), &extras), 0);
        assert_eq!(
            extra_dir_card(&CodexSource::SessionsTree(anonymous), Some("acct-default"), &extras),
            0
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn codex_fast_tier_applies_provider_multiplier() {
        let turn = json!({"timestamp": "2026-07-10T10:00:00Z", "type": "turn_context",
                          "payload": {"model": "gpt-5.6-terra"}})
        .to_string();
        let usage = token_count_line("2026-07-10T10:00:01Z", Some((1_000.0, 100.0)), (1_000.0, 100.0));
        let standard = codex_run(&[turn.clone(), usage.clone()]);
        let fast = codex_run(&[
            turn,
            json!({"timestamp": "2026-07-10T10:00:00Z", "type": "event_msg",
                   "payload": {"type": "thread_settings_applied",
                               "thread_settings": {"service_tier": "fast"}}})
            .to_string(),
            usage,
        ]);
        // gpt-5.6-terra's Codex priority multiplier is exactly 2x, whatever
        // catalog resolved the base rates.
        assert!(cost_sum(&standard) > 0.0);
        assert!((cost_sum(&fast) / cost_sum(&standard) - 2.0).abs() < 1e-9);
    }

    #[test]
    fn codex_fast_tier_does_not_double_kimi_oauth() {
        let turn = json!({"timestamp": "2026-07-10T10:00:00Z", "type": "turn_context",
                          "payload": {"model": "kimi-oauth/k3"}})
        .to_string();
        let usage = token_count_line("2026-07-10T10:00:01Z", Some((1_000.0, 100.0)), (1_000.0, 100.0));
        let standard = codex_run(&[turn.clone(), usage.clone()]);
        let fast = codex_run(&[
            turn,
            json!({"timestamp": "2026-07-10T10:00:00Z", "type": "event_msg",
                   "payload": {"type": "thread_settings_applied",
                               "thread_settings": {"service_tier": "fast"}}})
            .to_string(),
            usage,
        ]);
        assert!(cost_sum(&standard) > 0.0);
        assert!((cost_sum(&fast) - cost_sum(&standard)).abs() < 1e-9);
    }

    #[test]
    fn codex_dated_base_strips_snapshot_stamps() {
        assert_eq!(codex_dated_base("gpt-5.6-sol-2026-06-01"), "gpt-5.6-sol");
        assert_eq!(codex_dated_base("gpt-5.6-sol-20260601"), "gpt-5.6-sol");
        assert_eq!(codex_dated_base("gpt-5.6-sol"), "gpt-5.6-sol");
        assert_eq!(codex_dated_base("gpt-4-0125-preview"), "gpt-4-0125-preview");
        assert_eq!(codex_dated_base("gpt-6-astra-2026-09-01"), "gpt-6-astra");
        assert_eq!(codex_long_context("gpt-6-astra"), Some((20.0, 75.0, 2.0)));
        assert_eq!(codex_priority_multiplier("gpt-6-astra", "gpt-6-astra"), 2.0);
        // StepFun slugs aren't OpenAI-tiered — no fast multiplier, bare
        // or gateway-prefixed, while gpt models stay tiered.
        assert_eq!(
            codex_priority_multiplier("step-3.7-flash", "step-3.7-flash"),
            1.0
        );
        assert_eq!(
            codex_priority_multiplier("stepfun/step-5-preview", "stepfun/step-5-preview"),
            1.0
        );
        assert_eq!(codex_priority_multiplier("gpt-5.4", "gpt-5.4"), 2.0);
    }

    #[test]
    fn codex_sol_astra_tiers_include_cached_prompt_but_not_output() {
        for (model, rates) in [
            ("gpt-6.1-sol", (4.0, 15.0, 0.2)),
            ("gpt-6.2-sol", (4.0, 15.0, 0.2)),
            ("gpt-6.2-astra", (16.0, 60.0, 0.8)),
            ("gpt-6.3-astra", (16.0, 60.0, 0.8)),
        ] {
            assert_eq!(codex_long_context(model), Some(rates));
        }
        let model = "gpt-pane-test-tier";
        let mut p = pricing::Price::flat(2.0, 10.0, 0.1, 2.5);
        p.codex_272k = Some((4.0, 15.0, 0.2));
        pricing::seed_price_for_test(model, p);
        for (input, expected) in [
            (272_000, 2_000.0 * 2.0 + 270_000.0 * 0.1 + 500.0 * 10.0),
            (272_001, 2_001.0 * 4.0 + 270_000.0 * 0.2 + 500.0 * 15.0),
        ] {
            let line = json!({"timestamp":"2026-12-23T19:00:00Z", "type":"event_msg",
                "payload":{"type":"token_count","model":model,"info":{"last_token_usage":{
                    "input_tokens":input,"cached_input_tokens":270000,"output_tokens":500
                }}}}).to_string();
            let result = codex_run(&[line]);
            assert_eq!(tokens_sum(&result), f64::from(input + 500));
            assert!((cost_sum(&result) - expected / 1e6).abs() < 1e-9, "{input}: {}", cost_sum(&result));
        }
    }

    fn dated_astra_session(model: &str, input: f64, output: f64, fast: bool) -> FileData {
        let mut lines = vec![
            json!({"timestamp": "2026-09-01T10:00:00Z", "type": "turn_context",
                   "payload": {"model": model}})
            .to_string(),
        ];
        if fast {
            lines.push(
                json!({"timestamp": "2026-09-01T10:00:00Z", "type": "event_msg",
                       "payload": {"type": "thread_settings_applied",
                                   "thread_settings": {"service_tier": "fast"}}})
                .to_string(),
            );
        }
        lines.push(token_count_line(
            "2026-09-01T10:00:01Z",
            Some((input, output)),
            (input, output),
        ));
        codex_run(&lines)
    }

    /// Date-stamped Astra must use the baked $10/$50 card (and $20/$75
    /// above 272k), not generic GPT-5 rates. Fast is 2×. The breakdown
    /// keeps the dated name.
    #[test]
    fn dated_astra_uses_builtin_rates_below_and_above_272k() {
        let low_in = 1_000.0;
        let high_in = 273_000.0;
        let out = 1_000.0;
        let expect_low = (low_in * 10.0 + out * 50.0) / 1e6;
        let expect_high = (high_in * 20.0 + out * 75.0) / 1e6;
        let generic_low = (low_in * 1.25 + out * 10.0) / 1e6;

        for model in ["gpt-6-astra-2026-09-01", "gpt-6-astra-20260901"] {
            let standard = dated_astra_session(model, low_in, out, false);
            assert!(standard.unpriced.is_empty(), "{model}: {:?}", standard.unpriced);
            assert!(
                standard.days.keys().all(|(_, m)| m == model),
                "{model} breakdown renamed: {:?}",
                standard.days.keys().collect::<Vec<_>>()
            );
            let got = cost_sum(&standard);
            assert!(
                (got - expect_low).abs() < 1e-9,
                "{model} low cost {got}, want {expect_low} (generic GPT would be {generic_low})"
            );

            let fast = dated_astra_session(model, low_in, out, true);
            assert!((cost_sum(&fast) / got - 2.0).abs() < 1e-9, "{model} fast low");

            let high = dated_astra_session(model, high_in, out, false);
            let got_high = cost_sum(&high);
            assert!(
                (got_high - expect_high).abs() < 1e-9,
                "{model} high cost {got_high}, want {expect_high}"
            );
            let fast_high = dated_astra_session(model, high_in, out, true);
            assert!(
                (cost_sum(&fast_high) / got_high - 2.0).abs() < 1e-9,
                "{model} fast high"
            );
        }
    }

    // ---- Claude: advisor iterations, sidechain dedup, synthetic ----------

    fn claude_run(lines: &[String]) -> FileData {
        let mut st = ClaudeFileState::default();
        let mut data = FileData::default();
        for line in lines {
            claude_line(&mut st, line, &mut data);
        }
        data
    }

    #[test]
    fn claude_advisor_iterations_expand_once() {
        // Two ordinary message iterations (already inside the parent totals)
        // and one advisor_message that must become its own entry.
        let line = json!({"type": "assistant", "timestamp": "2026-07-10T10:00:00Z",
            "requestId": "req_1",
            "message": {"id": "msg_1", "model": "claude-fable-5-20260115",
                "usage": {"input_tokens": 2.0, "output_tokens": 491.0,
                    "cache_read_input_tokens": 1000.0,
                    "iterations": [
                        {"type": "message", "input_tokens": 1.0, "output_tokens": 200.0},
                        {"type": "advisor_message", "model": "claude-haiku-4-5",
                         "input_tokens": 10.0, "output_tokens": 2.0,
                         "cache_read_input_tokens": 4.0},
                        {"type": "message", "input_tokens": 1.0, "output_tokens": 291.0}
                    ]}}})
        .to_string();
        let once = claude_run(std::slice::from_ref(&line));
        let models: HashSet<&str> = once.days.keys().map(|(_, m)| m.as_str()).collect();
        assert!(models.iter().any(|m| m.contains("fable")));
        assert!(models.iter().any(|m| m.contains("haiku")));
        // Parent 1493 + advisor 16; the plain message iterations add nothing.
        assert_eq!(tokens_sum(&once), 1_509.0);
        // A replayed copy of the same line (same message + request id) is
        // dropped, advisors included.
        let twice = claude_run(&[line.clone(), line]);
        assert_eq!(tokens_sum(&twice), 1_509.0);
    }

    /// Claude Code end-to-end: `claude-fable-5-2` prices on the baked
    /// Anthropic card ($8/$40) and a `"speed":"fast"` turn bills exactly
    /// 2× the same usage at standard speed.
    #[test]
    fn claude_fable52_fast_bills_two_x() {
        let mk = |speed: &str| {
            json!({"type": "assistant", "timestamp": "2026-11-10T10:00:00Z",
                "requestId": format!("req_{speed}"),
                "message": {"id": format!("msg_{speed}"), "model": "claude-fable-5-2",
                    "usage": {"input_tokens": 1000.0, "output_tokens": 500.0, "speed": speed}}})
            .to_string()
        };
        let standard = claude_run(&[mk("standard")]);
        let fast = claude_run(&[mk("fast")]);
        assert!(standard.unpriced.is_empty(), "standard unpriced: {:?}", standard.unpriced);
        assert!(fast.unpriced.is_empty(), "fast unpriced: {:?}", fast.unpriced);
        let expect = (1000.0 * 8.0 + 500.0 * 40.0) / 1e6;
        assert!(
            (cost_sum(&standard) - expect).abs() < 1e-9,
            "standard {} want {}",
            cost_sum(&standard),
            expect
        );
        assert!(
            (cost_sum(&fast) / cost_sum(&standard) - 2.0).abs() < 1e-9,
            "fast/standard ratio {}",
            cost_sum(&fast) / cost_sum(&standard)
        );
    }

    #[test]
    fn claude_sidechain_replay_is_deduped() {
        let parent = json!({"type": "assistant", "timestamp": "2026-07-10T10:00:00Z",
            "requestId": "req_1",
            "message": {"id": "msg_1", "model": "claude-haiku-4-5",
                        "usage": {"input_tokens": 100.0, "output_tokens": 10.0}}})
        .to_string();
        // Sidechain log replays the same message under a fresh request id.
        let replay = json!({"type": "assistant", "timestamp": "2026-07-10T10:00:01Z",
            "requestId": "req_2", "isSidechain": true,
            "message": {"id": "msg_1", "model": "claude-haiku-4-5",
                        "usage": {"input_tokens": 100.0, "output_tokens": 10.0}}})
        .to_string();
        assert_eq!(tokens_sum(&claude_run(&[parent.clone(), replay.clone()])), 110.0);
        // Reverse arrival order still counts the message exactly once.
        assert_eq!(tokens_sum(&claude_run(&[replay, parent.clone()])), 110.0);
        // A genuine retry (no sidechain involved) keeps both.
        let retry = json!({"type": "assistant", "timestamp": "2026-07-10T10:00:02Z",
            "requestId": "req_3",
            "message": {"id": "msg_1", "model": "claude-haiku-4-5",
                        "usage": {"input_tokens": 100.0, "output_tokens": 10.0}}})
        .to_string();
        assert_eq!(tokens_sum(&claude_run(&[parent, retry])), 220.0);
    }

    #[test]
    fn claude_synthetic_model_never_priced() {
        let bare = json!({"type": "assistant", "timestamp": "2026-07-10T10:00:00Z",
            "requestId": "req_1",
            "message": {"id": "msg_1", "model": "<synthetic>",
                        "usage": {"input_tokens": 5.0, "output_tokens": 5.0}}})
        .to_string();
        let data = claude_run(&[bare]);
        assert!(data.days.is_empty());
        assert!(data.unpriced.is_empty()); // a placeholder, not an unknown model

        let carried = json!({"type": "assistant", "timestamp": "2026-07-10T10:00:00Z",
            "requestId": "req_2", "costUSD": 0.5,
            "message": {"id": "msg_2", "model": "<synthetic>",
                        "usage": {"input_tokens": 5.0, "output_tokens": 5.0}}})
        .to_string();
        let data = claude_run(&[carried]);
        assert_eq!(cost_sum(&data), 0.5);
        assert!(data.days.keys().all(|(_, m)| m == "unattributed"));
    }

    #[test]
    fn devin_model_normalizes_fable_and_modes() {
        assert_eq!(devin_model("claude-5-fable-medium"), "claude-fable-5");
        assert_eq!(devin_model("claude-5-fable-max"), "claude-fable-5");
        assert_eq!(devin_model("claude-5-fable-high"), "claude-fable-5");
        assert_eq!(devin_model("claude-fable-5-2-xhigh"), "claude-fable-5-2");
        assert_eq!(devin_model("claude-5-2-fable-high"), "claude-fable-5-2");
        assert_eq!(devin_model("claude-5-2-fable-fast"), "claude-fable-5-2-fast");
        assert_eq!(devin_model("claude-5-2-mythos-high-fast"), "claude-mythos-5-2-fast");
        assert_eq!(devin_model("claude-5-fable-fast"), "claude-fable-5-fast");
        assert_eq!(devin_model("claude-opus-5-5-fast"), "claude-opus-5-5-fast");
        assert_eq!(devin_model("gpt-5-6-sol-max"), "gpt-5.6-sol");
        assert_eq!(devin_model("claude-opus-4-8-medium"), "claude-opus-4-8");
        assert_eq!(devin_model("gpt-4-0125-preview"), "gpt-4-0125-preview");
        assert_eq!(devin_model("penguin-max"), "penguin");
        assert_eq!(devin_model("swe-1-6-fast"), "swe-1-6");
        assert_eq!(devin_model("swe-1-7-medium"), "swe-1-7");
        assert_eq!(devin_model("swe-1-7-lightning"), "swe-1-7-lightning");
        assert_eq!(devin_model("swe-2-max-lightning-fast"), "swe-2-max-lightning");
        assert_eq!(devin_model("swe-2-flash-high"), "swe-2-flash");
        assert_eq!(devin_model("swe-2-1-max"), "swe-2-1");
        assert_eq!(devin_model("swe-2-1-xhigh"), "swe-2-1");
        assert_eq!(devin_model("swe-2-1-max-lightning"), "swe-2-1-max-lightning");
    }

    /// Devin review regression: `devin_model` used to strip `-fast` from
    /// every slug, so a non-Cognition fast request billed at base rates.
    /// Only Cognition stems may lose the suffix; everyone else keeps the
    /// premium SKU so the lookup applies the fast multiplier.
    #[test]
    fn devin_fast_suffix_stays_priced_for_non_cognition_models() {
        // Cognition `-fast` is a Devin mode — peels to the 1× base card.
        assert_eq!(devin_model("swe-1-6-fast"), "swe-1-6");
        assert_eq!(devin_model("swe-1-7-fast"), "swe-1-7");
        assert_eq!(devin_model("penguin-fast"), "penguin");
        // Every other `-fast` is the premium SKU and survives.
        assert_eq!(devin_model("gpt-5-6-sol-fast"), "gpt-5.6-sol-fast");
        assert_eq!(devin_model("gpt-5-6-sol-max-fast"), "gpt-5.6-sol-max-fast");
        assert_eq!(devin_model("grok-4.6-fast"), "grok-4.6-fast");

        // The surviving suffix must price above the base card, not at it.
        let base = pricing::lookup("grok-4.6").expect("grok-4.6 prices");
        let fast = pricing::lookup(&devin_model("grok-4.6-fast")).expect("grok fast prices");
        assert!(
            fast.input > base.input && fast.output > base.output,
            "fast tier must bill a premium over {base:?}, got {fast:?}"
        );
    }

    #[test]
    fn agy_label_slug_normalizes_display_names() {
        assert_eq!(
            agy_label_slug("Gemini 3.6 Flash (High)").as_deref(),
            Some("gemini-3.6-flash")
        );
        assert_eq!(
            agy_label_slug("Gemini 3.7 Flash").as_deref(),
            Some("gemini-3.7-flash")
        );
        assert_eq!(agy_label_slug("  "), None);
    }

    #[test]
    fn agy_candidates_strip_tiered_and_prefer_label_for_defaults() {
        // `-tiered` ids resolve through a server-chosen subagent config —
        // same model, same rate, shown under the base name.
        assert_eq!(
            agy_candidates(Some("gemini-3.7-flash-tiered"), None),
            vec!["gemini-3.7-flash"]
        );
        // A `*-default` placeholder isn't a model; the serving label leads.
        assert_eq!(
            agy_candidates(Some("gemini-default"), Some("Gemini 3.6 Flash (High)")),
            vec!["gemini-3.6-flash", "gemini-default"]
        );
        // Real ids lead, label is the fallback spelling.
        assert_eq!(
            agy_candidates(Some("gemini-3.7-flash"), Some("Gemini 3.7 Flash (High)")),
            vec!["gemini-3.7-flash"]
        );
    }

    #[test]
    fn agy_argon_trial_prices_like_the_base_model() {
        // `gemini-4-argon-trial` is Argon on Antigravity's included trial
        // quota — same model, billed on the base card.
        assert_eq!(
            agy_candidates(Some("gemini-4-argon-trial"), None),
            vec!["gemini-4-argon"]
        );
        let (card, display) = agy_priced("gemini-4-argon").expect("argon prices");
        assert_eq!(display, "gemini-4-argon");
        let u = pricing::Usage {
            input: 1_000_000.0,
            output: 1_000_000.0,
            cache_read: 0.0,
            cache_write_5m: 0.0,
            cache_write_1h: 0.0,
        };
        let ts = |s: &str| {
            DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
        };
        // Google's $2/$10 intro through 2026-12-01T08:00Z, then the
        // $4/$20 list card enforced over whatever the catalogs say.
        assert_eq!(
            cost_for("gemini-4-argon", &card, &u, 200_000.0, ts("2026-10-16T12:00:00Z")),
            12.0
        );
        assert_eq!(
            cost_for("gemini-4-argon", &card, &u, 200_000.0, ts("2026-12-02T00:00:00Z")),
            24.0
        );
    }

    #[test]
    fn agy_pricing_retries_the_base_slug_and_groups_display() {
        // The checked-in feed's alias rules over catalog rows named as
        // LiteLLM lists them — not whatever this machine last downloaded.
        let lookup = pricing::shipped_feed_lookup_for_test(&[
            ("gemini-3.1-pro-preview", pricing::Price::flat(2.0, 12.0, 0.2, 2.0)),
            ("gemini-3-flash-preview", pricing::Price::flat(0.5, 3.0, 0.05, 0.5)),
        ]);
        let agy_priced = |c: &str| agy_priced_with(c, &lookup);
        // Effort-suffixed ids price at the base card and display under it.
        let (_p, display) = agy_priced("gemini-3.8-flash-high").expect("effort base prices");
        assert_eq!(display, "gemini-3.8-flash");
        // The picker default with no usable label is the Pro card.
        let (p, display) = agy_priced("gemini-pro-default").expect("pro default prices");
        assert_eq!(display, "gemini-3.1-pro");
        assert_eq!((p.input, p.output), (2.0, 12.0));
        // Variant letters resolve through catalog aliases to the family.
        assert!(agy_priced("gemini-3-flash-b").is_some());
        // An unknown slug stays unpriced — never a guessed rate.
        assert!(agy_priced("gemini-9-hyperflash").is_none());
    }

    /// Decode the machine's real `~/.gemini/antigravity*` stores with no
    /// cutoff and bucket tokens by local day — a print-only probe; the
    /// store's contents drift as the agent is used. Prints counts and
    /// model names only; never conversation content.
    /// `cargo test --lib agy_real -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn agy_real_stores_match_probe_totals() {
        let events = providers::antigravity::collect_usage_events(std::time::UNIX_EPOCH);
        let mut days: std::collections::BTreeMap<i32, u64> = std::collections::BTreeMap::new();
        let mut models: HashMap<String, u64> = HashMap::new();
        let mut unpriced: HashMap<String, u64> = HashMap::new();
        for ev in &events {
            // Every surviving event must carry a real timestamp.
            assert!(ev.ts_ms > 0);
            let tokens = ev.input + ev.output + ev.cache_read;
            let ts = DateTime::from_timestamp_millis(ev.ts_ms).unwrap();
            *days.entry(day_of_utc(ts)).or_default() += tokens;
            let cands = agy_candidates(ev.model_id.as_deref(), ev.label.as_deref());
            match cands.iter().find_map(|c| agy_priced(c)) {
                Some((_, display)) => *models.entry(display).or_default() += tokens,
                None => {
                    *unpriced
                        .entry(
                            cands
                                .first()
                                .map(|c| agy_base(c).to_string())
                                .unwrap_or_else(|| "Unknown Antigravity Model".into()),
                        )
                        .or_default() += tokens
                }
            }
        }
        eprintln!("events: {}", events.len());
        let chrono_fmt = |d: i32| chrono::NaiveDate::from_num_days_from_ce_opt(d).unwrap();
        for (d, t) in &days {
            eprintln!("  {} {t}", chrono_fmt(*d));
        }
        eprintln!("priced models:");
        for (m, t) in &models {
            eprintln!("  {m}: {t}");
        }
        eprintln!("unpriced models:");
        for (m, t) in &unpriced {
            eprintln!("  {m}: {t}");
        }
    }

    #[test]
    fn kimi_counts_turn_records_only() {
        let mut data = FileData::default();
        let turn = json!({"type": "usage.record", "model": "moonshot-ai/kimi-test-model",
            "usage": {"inputOther": 400.0, "output": 200.0, "inputCacheRead": 300.0,
                      "inputCacheCreation": 100.0},
            "usageScope": "turn", "time": 1784208630652i64})
        .to_string();
        let session_scope = turn.replace("\"turn\"", "\"session\"");
        kimi_line(&turn, &mut data);
        kimi_line(&session_scope, &mut data);
        // One event; unknown model → tokens counted, dollars honest zero.
        assert_eq!(data.days.values().map(|v| v.1).sum::<f64>(), 1_000.0);
        assert_eq!(data.unpriced.get("kimi-test-model"), Some(&1));
        assert!(data.days.keys().all(|(_, m)| m == "kimi-test-model"));
    }

    #[test]
    fn kimi_plan_k3_slug_uses_published_rates() {
        let mut data = FileData::default();
        let turn = json!({"type": "usage.record", "model": "kimi-code/k3",
            "usage": {"inputOther": 1000.0, "output": 1000.0, "inputCacheRead": 0.0,
                      "inputCacheCreation": 0.0},
            "usageScope": "turn", "time": 1784208630652i64})
        .to_string();
        kimi_line(&turn, &mut data);
        assert!(data.unpriced.is_empty(), "plan k3 should price: {:?}", data.unpriced);
        assert!(data.days.keys().all(|(_, m)| m == "k3"));
        let cost: f64 = data.days.values().map(|v| v.0).sum();
        let expect = (1000.0 * 3.0 + 1000.0 * 15.0) / 1e6;
        assert!((cost - expect).abs() < 1e-9, "cost {cost} != {expect}");
    }

    #[test]
    fn kimi_k25_cache_hits_use_published_rate() {
        let mut data = FileData::default();
        let turn = json!({"type": "usage.record", "model": "moonshot-ai/kimi-k2.5",
            "usage": {"inputOther": 0.0, "output": 0.0, "inputCacheRead": 1_000_000.0,
                      "inputCacheCreation": 0.0},
            "usageScope": "turn", "time": 1784208630652i64})
        .to_string();
        kimi_line(&turn, &mut data);
        assert!(data.unpriced.is_empty(), "k2.5 should price: {:?}", data.unpriced);
        let cost: f64 = data.days.values().map(|v| v.0).sum();
        assert!((cost - 0.10).abs() < 1e-9, "cost {cost} != 0.10");
    }

    /// Codex sessions driven through a router against the Kimi plan log
    /// "kimi-oauth/k3" turns bill Moonshot, not the ChatGPT sub — but
    /// they are usage inside the Codex app, so they stay on the Codex
    /// card under the logged name. Billing route only changes how a row
    /// is priced, never where it lands.
    #[test]
    fn codex_kimi_oauth_rows_stay_on_the_source_card() {
        let lines = vec![
            json!({"timestamp": "2026-08-18T10:00:00Z", "type": "turn_context",
                   "payload": {"model": "gpt-5.6-sol"}})
            .to_string(),
            token_count_line("2026-08-18T10:00:01Z", Some((1_000.0, 100.0)), (1_000.0, 100.0)),
            json!({"timestamp": "2026-08-18T10:01:00Z", "type": "turn_context",
                   "payload": {"model": "kimi-oauth/k3"}})
            .to_string(),
            token_count_line("2026-08-18T10:01:01Z", Some((2_000.0, 200.0)), (3_000.0, 300.0)),
        ];
        let all = codex_run(&lines);
        // All 3300 tokens under the source account, both model names kept.
        assert_eq!(tokens_sum(&all), 3_300.0);
        assert!(all.days.keys().any(|(_, m)| m == "gpt-5.6-sol"));
        assert!(all.days.keys().any(|(_, m)| m == "kimi-oauth/k3"));
    }

    /// Opt-in read-only check of real ChatGPT rollouts. No provider calls
    /// or writes to Pane's production cache. Only report aggregated usage.
    #[test]
    #[ignore]
    fn codex_live_backfill() {
        let home = providers::codex::default_home();
        let plan = codex_files_plan(1, vec![(0, CodexSource::Home(home))]);
        let files = &plan[0];
        let mut previous = None;
        for _ in 0..2 {
            let unchanged = files.iter().all(|f| cache_unchanged(f));
            let started = std::time::Instant::now();
            let mut budget = CODEX_BACKFILL_BYTES;
            let data = codex_scan_files_bounded(files, &[], &mut budget);
            let sp = build_spend("codex", "Codex", data);
            let totals = [sp.today.tokens, sp.yesterday.tokens, sp.last30.tokens];
            println!(
                "{} files, {} large-log bytes in {:?}: today ${:.2}/{:.0}, yesterday ${:.2}/{:.0}, 30d ${:.2}/{:.0}",
                files.len(), CODEX_BACKFILL_BYTES - budget, started.elapsed(), sp.today.cost,
                totals[0], sp.yesterday.cost, totals[1], sp.last30.cost, totals[2],
            );
            assert_eq!(sp.trend[TREND_DAYS - 1], totals[0]);
            assert_eq!(sp.trend[TREND_DAYS - 2], totals[1]);
            if let Some(old) = previous {
                if unchanged && files.iter().all(|f| cache_unchanged(f)) {
                    assert_eq!(budget, CODEX_BACKFILL_BYTES);
                    assert_eq!(old, totals);
                }
            }
            previous = Some(totals);
        }
    }

    /// Live diagnostic (ignored): what each spend source produced from
    /// this machine's real logs. Run:
    ///   cargo test spend_live_dump -- --ignored --nocapture
    #[test]
    #[ignore]
    fn spend_live_dump() {
        for sp in collect(None, true) {
            println!(
                "{}: today ${:.2}/{:.1}M | yesterday ${:.2} | 30d ${:.2} | unpriced {} {:?}",
                sp.id,
                sp.today.cost,
                sp.today.tokens / 1e6,
                sp.yesterday.cost,
                sp.last30.cost,
                sp.unpriced,
                sp.unpriced_models,
            );
        }
    }

    #[test]
    fn pi_lines_fold_into_the_underlying_card() {
        let mut seen = HashSet::new();
        let mut data = FileData::default();
        let carried = json!({"type": "message", "id": "m1", "timestamp": "2026-08-03T10:00:00Z",
            "message": {"role": "assistant", "provider": "anthropic", "model": "pi-test-model",
                        "usage": {"input": 400.0, "output": 100.0, "cacheRead": 0.0,
                                  "cacheWrite": 0.0, "totalTokens": 500.0,
                                  "cost": {"total": 1.25}}}})
        .to_string();
        let zero_cost = json!({"type": "message", "id": "m2", "timestamp": "2026-08-03T10:01:00Z",
            "message": {"role": "assistant", "provider": "openai-codex", "model": "pi-test-model",
                        "usage": {"input": 300.0, "output": 200.0, "cacheRead": 0.0,
                                  "cacheWrite": 0.0, "totalTokens": 500.0,
                                  "cost": {"total": 0.0}}}})
        .to_string();
        // Unknown billing route: tagged `other` (bounded in the cache)
        // rather than dropped — the fold owns the drop for generic pi.
        let unmapped = carried
            .replace("\"m1\"", "\"m9\"")
            .replace("\"anthropic\"", "\"nvidia-nim\"");
        // Cost recorded but no token counters: the dollars still count.
        let cost_only = json!({"type": "message", "id": "m3", "timestamp": "2026-08-03T10:02:00Z",
            "message": {"role": "assistant", "provider": "anthropic", "model": "pi-test-model",
                        "usage": {"cost": {"total": 0.75}}}})
        .to_string();
        pi_line(&mut seen, &carried, &mut data);
        pi_line(&mut seen, &carried, &mut data); // duplicate id → dropped
        pi_line(&mut seen, &zero_cost, &mut data);
        pi_line(&mut seen, &unmapped, &mut data);
        pi_line(&mut seen, &cost_only, &mut data);

        let claude = take_tagged(&mut data, "claude");
        let codex = take_tagged(&mut data, "codex");
        let other = take_tagged(&mut data, "other");
        assert!(data.days.is_empty() && data.unpriced.is_empty());
        assert_eq!(tokens_sum(&other), 500.0);
        // Carried costs used directly, replay dropped: 1.25 + 0.75.
        assert_eq!(claude.days.values().map(|v| (v.0, v.1)).collect::<Vec<_>>(), vec![(2.0, 500.0)]);
        assert!(claude.days.keys().all(|(_, m)| m == "pi-test-model"));
        // $0 carried cost falls through to pricing; unknown model → honest ⚠.
        assert_eq!(codex.days.values().map(|v| v.1).sum::<f64>(), 500.0);
        assert_eq!(codex.unpriced.get("pi-test-model"), Some(&1));
    }

    #[test]
    fn pi_lines_route_stepfun_and_aihubmix() {
        let mut seen = HashSet::new();
        let mut data = FileData::default();
        // omp writes the pi format: provider stepfun-cn / aihubmix, $0
        // carried cost (omp doesn't impute) → priced through the catalog.
        let stepfun_cn = json!({"type": "message", "id": "o1", "timestamp": "2026-08-03T10:00:00Z",
            "message": {"role": "assistant", "provider": "stepfun-cn", "model": "step-5-preview",
                        "usage": {"input": 25558.0, "output": 690.0, "cacheRead": 256.0,
                                  "cacheWrite": 0.0, "totalTokens": 26504.0,
                                  "cost": {"total": 0.0}}}})
        .to_string();
        let aihubmix = stepfun_cn
            .replace("\"o1\"", "\"o2\"")
            .replace("\"stepfun-cn\"", "\"aihubmix\"");
        // The plan route names itself: stepfun-step-plan / stepfun-ai-step-plan.
        let plan_ai = stepfun_cn
            .replace("\"o1\"", "\"o5\"")
            .replace("\"stepfun-cn\"", "\"stepfun-ai-step-plan\"")
            .replace("\"step-5-preview\"", "\"step-5\"");
        let plan_global = stepfun_cn
            .replace("\"o1\"", "\"o6\"")
            .replace("\"stepfun-cn\"", "\"stepfun-step-plan\"")
            .replace("\"step-5-preview\"", "\"step-5\"");
        // A custom provider name pointed at StepFun still routes by model.
        let gateway = json!({"type": "message", "id": "o3", "timestamp": "2026-08-03T10:01:00Z",
            "message": {"role": "assistant", "provider": "my-gateway", "model": "step-3.7-flash",
                        "usage": {"input": 100.0, "output": 50.0, "cacheRead": 0.0,
                                  "cacheWrite": 0.0, "totalTokens": 150.0,
                                  "cost": {"total": 0.0}}}})
        .to_string();
        // A 402 error row carries all-zero usage → dropped by the
        // no-tokens-no-dollars rule.
        let err = json!({"type": "message", "id": "o4", "timestamp": "2026-08-03T10:02:00Z",
            "message": {"role": "assistant", "provider": "stepfun-cn", "model": "step-5-preview",
                        "stopReason": "error", "errorStatus": 402,
                        "usage": {"input": 0.0, "output": 0.0, "cacheRead": 0.0,
                                  "cacheWrite": 0.0, "totalTokens": 0.0,
                                  "cost": {"total": 0.0}}}})
        .to_string();
        for line in [&stepfun_cn, &aihubmix, &plan_ai, &plan_global, &gateway, &err] {
            pi_line(&mut seen, line, &mut data);
        }

        let claude = take_tagged(&mut data, "claude");
        let codex = take_tagged(&mut data, "codex");
        let mix = take_tagged(&mut data, "aihubmix");
        let stepfun = take_tagged(&mut data, "stepfun");
        let step_plan = take_tagged(&mut data, "step-plan");
        let step_model = take_tagged(&mut data, "step-model");
        assert!(data.days.is_empty() && data.unpriced.is_empty());
        assert_eq!(tokens_sum(&claude), 0.0);
        assert_eq!(tokens_sum(&codex), 0.0);
        assert_eq!(tokens_sum(&mix), 26504.0);
        // stepfun-cn is a vendor/PAYG route — it lands on the card but
        // is not plan billing; the 402 row contributed nothing.
        assert_eq!(tokens_sum(&stepfun), 26504.0);
        assert!(stepfun.days.keys().any(|(_, m)| m == "step-5-preview"));
        // The two *-step-plan providers tag separately — only they feed
        // the Step Plan estimate at fold.
        assert_eq!(tokens_sum(&step_plan), 2.0 * 26504.0);
        assert!(step_plan.days.keys().all(|(_, m)| m == "step-5"));
        // The model-name fallback tags separately — it lands on the
        // StepFun card at fold, never in the plan estimate.
        assert_eq!(tokens_sum(&step_model), 150.0);
        assert!(step_model.days.keys().any(|(_, m)| m == "step-3.7-flash"));
    }

    /// Bare Argon takes Google's dated intro card; the aihubmix/ spelling
    /// never does. Both resolve to the same resolved card — only the
    /// effective-dated overlay differs.
    #[test]
    fn gemini4_intro_card_applies_by_route_and_date() {
        let card = pricing::Price::flat(4.0, 20.0, 0.20, 4.0);
        let u = pricing::Usage {
            input: 1_000_000.0,
            output: 1_000_000.0,
            cache_read: 0.0,
            cache_write_5m: 0.0,
            cache_write_1h: 0.0,
        };
        let ts = |s: &str| {
            DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
        };
        // Intro window: $2 in + $10 out.
        assert_eq!(
            cost_for("gemini-4-argon", &card, &u, 200_000.0, ts("2026-10-14T12:00:00Z")),
            12.0
        );
        // After the promo: the resolved $4/$20 card.
        assert_eq!(
            cost_for("gemini-4-argon", &card, &u, 200_000.0, ts("2026-12-02T12:00:00Z")),
            24.0
        );
        // AIHubMix-scoped slugs bill the gateway card even in the window.
        assert_eq!(
            cost_for("aihubmix/gemini-4-argon", &card, &u, 200_000.0, ts("2026-10-14T12:00:00Z")),
            24.0
        );
    }

    /// An omp/pi row on the aihubmix provider prices Argon at the $4/$20
    /// gateway card, not the $2/$10 Google intro rate — while still
    /// landing on the aihubmix card under the bare display name.
    #[test]
    fn pi_aihubmix_argon_prices_the_gateway_card() {
        let mut seen = HashSet::new();
        let mut data = FileData::default();
        let line = json!({"type": "message", "id": "a1", "timestamp": "2026-10-14T12:00:00Z",
            "message": {"role": "assistant", "provider": "aihubmix", "model": "gemini-4-argon",
                        "usage": {"input": 1000000.0, "output": 0.0, "cacheRead": 0.0,
                                  "cacheWrite": 0.0, "totalTokens": 1000000.0}}})
        .to_string();
        pi_line(&mut seen, &line, &mut data);
        let mix = take_tagged(&mut data, "aihubmix");
        assert_eq!(mix.days.values().map(|v| v.0).sum::<f64>(), 4.0);
        assert!(mix.days.keys().all(|(_, m)| m == "gemini-4-argon"));
    }

    #[test]
    fn claude_unpriced_logged_model_falls_back_to_requested_model() {
        // A gateway answering under a name with no price (AIHubMix did
        // this with coding-qwen4-max-preview before qwen4 had a card).
        let line = json!({"type": "assistant", "timestamp": "2026-11-11T12:00:00Z",
            "requestId": "req_q1", "requestedModel": "coding-qwen4-max-preview",
            "message": {"id": "msg_q1", "model": "pane-test-unpriced-reply",
                "usage": {"input_tokens": 1000000.0, "output_tokens": 1000000.0,
                    "cache_read_input_tokens": 1000000.0}}})
        .to_string();
        let data = claude_run(std::slice::from_ref(&line));
        let cost: f64 = data.days.values().map(|v| v.0).sum();
        assert!((cost - 1.4561).abs() < 1e-9, "{cost}");
        assert!(data.days.keys().all(|(_, m)| m == "coding-qwen4-max-preview"));
        assert!(data.unpriced.is_empty());

        // A priced logged model keeps its own name and card.
        let line = json!({"type": "assistant", "timestamp": "2026-11-11T12:00:00Z",
            "requestId": "req_o1", "requestedModel": "opus",
            "message": {"id": "msg_o1", "model": "claude-opus-5-5",
                "usage": {"input_tokens": 1000.0, "output_tokens": 0.0}}})
        .to_string();
        let data = claude_run(std::slice::from_ref(&line));
        assert!(data.days.keys().all(|(_, m)| m == "claude-opus-5-5"));
        assert!(data.days.values().map(|v| v.0).sum::<f64>() > 0.0);

        // Neither name priced: unpriced under the logged model.
        let line = json!({"type": "assistant", "timestamp": "2026-11-11T12:00:00Z",
            "requestId": "req_x1", "requestedModel": "mystery-request",
            "message": {"id": "msg_x1", "model": "mystery-reply",
                "usage": {"input_tokens": 1000.0, "output_tokens": 0.0}}})
        .to_string();
        let data = claude_run(std::slice::from_ref(&line));
        assert_eq!(data.unpriced.get("mystery-reply"), Some(&1));
    }

    /// A model nothing else prices, listed in AIHubMix's own catalog:
    /// Claude Code, pi and DeepSeek Harness rows the gateway billed all
    /// take the gateway's card instead of staying unpriced.
    #[test]
    fn aihubmix_catalog_prices_otherwise_unpriced_gateway_rows() {
        pricing::seed_aihubmix_for_test(
            "pane-test-gw-model",
            pricing::Price::flat(1.0, 2.0, 0.1, 1.0),
        );
        // Claude Code: priced on the gateway card and named for it.
        let line = json!({"type": "assistant", "timestamp": "2026-11-11T12:00:00Z",
            "requestId": "req_g1",
            "message": {"id": "msg_g1", "model": "pane-test-gw-model",
                "usage": {"input_tokens": 1000000.0, "output_tokens": 1000000.0,
                    "cache_read_input_tokens": 1000000.0}}})
        .to_string();
        let data = claude_run(std::slice::from_ref(&line));
        let cost: f64 = data.days.values().map(|v| v.0).sum();
        assert!((cost - 3.1).abs() < 1e-9, "{cost}");
        assert!(data.days.keys().all(|(_, m)| m == "aihubmix/pane-test-gw-model"));
        assert!(data.unpriced.is_empty());
        // …also when only the requested model is listed.
        let line = json!({"type": "assistant", "timestamp": "2026-11-11T12:00:00Z",
            "requestId": "req_g2", "requestedModel": "pane-test-gw-model",
            "message": {"id": "msg_g2", "model": "pane-test-gw-reply",
                "usage": {"input_tokens": 1000000.0, "output_tokens": 0.0}}})
        .to_string();
        let data = claude_run(std::slice::from_ref(&line));
        assert!((data.days.values().map(|v| v.0).sum::<f64>() - 1.0).abs() < 1e-9);
        assert!(data.days.keys().all(|(_, m)| m == "aihubmix/pane-test-gw-model"));

        // pi / omp on the aihubmix provider; the row keeps its logged name.
        let mut seen = HashSet::new();
        let mut data = FileData::default();
        let line = json!({"type": "message", "id": "g3", "timestamp": "2026-11-11T12:00:00Z",
            "message": {"role": "assistant", "provider": "aihubmix", "model": "pane-test-gw-model",
                        "usage": {"input": 1000000.0, "output": 1000000.0, "cacheRead": 0.0,
                                  "cacheWrite": 0.0, "totalTokens": 2000000.0}}})
        .to_string();
        pi_line(&mut seen, &line, &mut data);
        let mix = take_tagged(&mut data, "aihubmix");
        assert!((mix.days.values().map(|v| v.0).sum::<f64>() - 3.0).abs() < 1e-9);
        assert!(mix.days.keys().all(|(_, m)| m == "pane-test-gw-model"));
        assert!(mix.unpriced.is_empty());
        // The same model on another pi provider is not AIHubMix's to price.
        let mut seen = HashSet::new();
        let mut data = FileData::default();
        pi_line(&mut seen, &line.replace("\"aihubmix\"", "\"anthropic\""), &mut data);
        assert_eq!(data.days.values().map(|v| v.0).sum::<f64>(), 0.0);
        assert_eq!(data.unpriced.len(), 1);

        // Claude Code logs don't record the endpoint: a Claude-named id
        // may be a native Anthropic session, so the gateway's card must
        // not price it even when AIHubMix lists it.
        pricing::seed_aihubmix_for_test(
            "claude-pane-test-family",
            pricing::Price::flat(9.0, 9.0, 0.9, 9.0),
        );
        let t = ClaudeTokens {
            input: 1_000_000.0,
            output: 0.0,
            cache_read: 0.0,
            w5m: 0.0,
            w1h: 0.0,
            fast: false,
        };
        let at = DateTime::parse_from_rfc3339("2026-11-11T12:00:00Z").unwrap().with_timezone(&Utc);
        assert!(claude_aihubmix_cost("claude-pane-test-family", &t, at).is_none());
        assert!(claude_aihubmix_cost("anthropic/claude-pane-test-family", &t, at).is_none());
        assert!(claude_aihubmix_cost("pane-test-gw-model", &t, at).is_some());
    }

    /// Claude Code's Messages API can't serve Gemini, so a Gemini slug in
    /// these logs always crossed a gateway (AIHubMix): price it on the
    /// gateway card, leave it on the Claude card.
    #[test]
    fn claude_gemini_rows_price_on_the_gateway_card() {
        let line = json!({"type": "assistant", "timestamp": "2026-10-14T12:00:00Z",
            "requestId": "req_g1",
            "message": {"id": "msg_g1", "model": "gemini-4-argon",
                "usage": {"input_tokens": 1000000.0, "output_tokens": 0.0}}})
        .to_string();
        let data = claude_run(std::slice::from_ref(&line));
        assert_eq!(data.days.values().map(|v| v.0).sum::<f64>(), 4.0);
        assert!(data.days.keys().all(|(_, m)| m == "gemini-4-argon"));
    }

    /// `hy4` is Tencent's model on AIHubMix's Anthropic-compatible
    /// endpoint — Claude Code logs it bare, so it prices the gateway
    /// card ($0.8823 in / $2.647 out / $0.4412 cache read per MTok) and
    /// stays on the Claude card: BYOK rows count on the app's own card.
    #[test]
    fn claude_hy4_rows_price_on_the_gateway_card() {
        let line = json!({"type": "assistant", "timestamp": "2026-10-14T12:00:00Z",
            "requestId": "req_h1",
            "message": {"id": "msg_h1", "model": "hy4",
                "usage": {"input_tokens": 1000000.0, "output_tokens": 1000000.0,
                    "cache_read_input_tokens": 1000000.0}}})
        .to_string();
        let data = claude_run(std::slice::from_ref(&line));
        let cost: f64 = data.days.values().map(|v| v.0).sum();
        assert!((cost - 3.9705).abs() < 1e-9, "{cost}");
        assert!(data.days.keys().all(|(_, m)| m == "hy4"));
    }

    /// `deepseek-flash` is AIHubMix's alias for deepseek-v4.1-flash-1017 —
    /// the gateway card with the official weekday peak windows, not the
    /// flat catalog price for the alias.
    #[test]
    fn claude_deepseek_flash_prices_the_gateway_card_with_peak() {
        let line_at = |ts: &str, model: &str| {
            json!({"type": "assistant", "timestamp": ts,
                "requestId": format!("req_{model}"),
                "message": {"id": format!("msg_{model}"), "model": model,
                    "usage": {"input_tokens": 1000000.0, "output_tokens": 1000000.0}}})
            .to_string()
        };
        // Saturday — off-peak: $0.155 in + $0.62 out per MTok.
        let off = claude_run(&[line_at("2026-10-17T09:00:00Z", "deepseek-flash")]);
        let cost: f64 = off.days.values().map(|v| v.0).sum();
        assert!((cost - 0.775).abs() < 1e-9, "{cost}");
        // Friday 02:00 UTC — inside the 01:00–04:00 peak window: 2×.
        let peak = claude_run(&[line_at("2026-10-16T02:00:00Z", "deepseek-flash")]);
        let cost: f64 = peak.days.values().map(|v| v.0).sum();
        assert!((cost - 1.55).abs() < 1e-9, "{cost}");
        // The dated snapshot bills the same card.
        let dated = claude_run(&[line_at("2026-10-17T09:00:00Z", "deepseek-v4.1-flash-1017")]);
        let cost: f64 = dated.days.values().map(|v| v.0).sum();
        assert!((cost - 0.775).abs() < 1e-9, "{cost}");
    }

    /// Every Harness route lands on the DeepSeek card — the billing route
    /// only scopes the price. `deepseek-*` routes bill the platform card
    /// (with the official weekday peak windows); `aihubmix` routes price
    /// the gateway card and keep the logged name; foreign routes look up
    /// the logged slug and count tokens unpriced when no source knows it.
    #[test]
    fn dsh_routes_price_on_the_source_card() {
        let ev = |ts: &str, provider: &str, model: &str, cr: f64| providers::dsh::DshEvent {
            ts_ms: DateTime::parse_from_rfc3339(ts).unwrap().timestamp_millis(),
            provider: provider.to_string(),
            model: model.to_string(),
            input: 1_000_000.0,
            output: 1_000_000.0,
            cache_read: cr,
            cache_write: 0.0,
        };
        let total = |d: &FileData| d.days.values().map(|v| v.0).sum::<f64>();

        // Saturday — off-peak official card: $0.15 in + $0.60 out +
        // $0.003 cache read per MTok = 0.753.
        let (ds, _minimax) = deepseek_harness_priced(vec![ev(
            "2026-10-17T09:00:00Z",
            "deepseek-account",
            "deepseek-flash",
            1_000_000.0,
        )], true);
        assert!((total(&ds) - 0.753).abs() < 1e-9, "{}", total(&ds));

        // Friday 02:00 UTC — peak window: 2x the card.
        let (ds, _minimax) = deepseek_harness_priced(vec![ev(
            "2026-10-16T02:00:00Z",
            "deepseek-official",
            "deepseek-flash",
            1_000_000.0,
        )], true);
        assert!((total(&ds) - 1.506).abs() < 1e-9, "{}", total(&ds));

        // An aihubmix route stays on the card at the gateway price
        // ($0.155 + $0.62) and keeps the logged display name.
        let (ds, _minimax) = deepseek_harness_priced(vec![ev(
            "2026-10-17T09:00:00Z",
            "aihubmix",
            "deepseek-v4.1-flash-1017",
            0.0,
        )], true);
        assert!((total(&ds) - 0.775).abs() < 1e-9, "{}", total(&ds));
        assert!(ds.days.keys().all(|(_, m)| m == "deepseek-v4.1-flash-1017"));

        // AIHubMix's M3.1-Flash on the aihubmix route prices the gateway
        // card ($0.165 in + $0.66 out per MTok) and keeps the logged name.
        let (ds, _minimax) = deepseek_harness_priced(vec![ev(
            "2026-10-17T09:00:00Z",
            "aihubmix",
            "MiniMax-M3.1-Flash",
            0.0,
        )], true);
        assert!((total(&ds) - 0.825).abs() < 1e-9, "{}", total(&ds));
        assert!(ds.days.keys().all(|(_, m)| m == "MiniMax-M3.1-Flash"));

        // A `tencent/`-prefixed hy4 on an aihubmix route still prices the
        // gateway card ($0.8823 + $2.647 per MTok) on the source card.
        let (ds, _minimax) = deepseek_harness_priced(vec![ev(
            "2026-10-17T09:00:00Z",
            "aihubmix",
            "tencent/hy4",
            0.0,
        )], true);
        assert!((total(&ds) - 3.5293).abs() < 1e-9, "{}", total(&ds));
        assert!(ds.days.keys().all(|(_, m)| m == "tencent/hy4"));

        // A foreign route keeps its tokens on the card too — priced from
        // the logged slug when a source knows it, counted unpriced when
        // none does. Never skipped.
        let (ds, _minimax) = deepseek_harness_priced(vec![ev(
            "2026-10-17T09:00:00Z",
            "openrouter",
            "pane-test-foreign-model",
            0.0,
        )], true);
        assert_eq!(tokens_sum(&ds), 2_000_000.0);
        assert_eq!(ds.unpriced.get("pane-test-foreign-model"), Some(&1));
    }

    /// BYOK/custom rows in Claude logs keep their recorded or catalog
    /// price and stay on the source card — an unpriced foreign slug is
    /// counted ⚠, never dropped.
    #[test]
    fn claude_mixed_native_and_byok_rows_stay_on_the_card() {
        let lines = [
            json!({"type": "assistant", "timestamp": "2026-10-14T12:00:00Z",
                "requestId": "req_n1", "costUSD": 0.25,
                "message": {"id": "msg_n1", "model": "claude-opus-5-5",
                    "usage": {"input_tokens": 100.0, "output_tokens": 10.0}}})
            .to_string(),
            json!({"type": "assistant", "timestamp": "2026-10-14T12:01:00Z",
                "requestId": "req_n2",
                "message": {"id": "msg_n2", "model": "pane-test-byok-model",
                    "usage": {"input_tokens": 500.0, "output_tokens": 50.0}}})
            .to_string(),
        ];
        let data = claude_run(&lines);
        assert_eq!(tokens_sum(&data), 660.0);
        assert!(data.days.keys().any(|(_, m)| m == "claude-opus-5-5"));
        assert!(data.days.keys().any(|(_, m)| m == "pane-test-byok-model"));
        assert_eq!(data.unpriced.get("pane-test-byok-model"), Some(&1));
    }

    /// A prefixed Argon spelling on a verified AIHubMix route still
    /// bills the gateway card — the display key keeps what pi logged.
    #[test]
    fn pi_aihubmix_prefixed_argon_prices_the_gateway_card() {
        let mut seen = HashSet::new();
        let mut data = FileData::default();
        let line = json!({"type": "message", "id": "a2", "timestamp": "2026-10-14T12:00:00Z",
            "message": {"role": "assistant", "provider": "aihubmix", "model": "google/gemini-4-argon",
                        "usage": {"input": 1000000.0, "output": 0.0, "cacheRead": 0.0,
                                  "cacheWrite": 0.0, "totalTokens": 1000000.0}}})
        .to_string();
        pi_line(&mut seen, &line, &mut data);
        let mix = take_tagged(&mut data, "aihubmix");
        assert_eq!(mix.days.values().map(|v| v.0).sum::<f64>(), 4.0);
        assert!(mix.days.keys().all(|(_, m)| m == "google/gemini-4-argon"));
    }

    /// A `tencent/`-prefixed hy4 on a verified AIHubMix route still bills
    /// the gateway card ($0.8823 in / $2.647 out per MTok) — the narrow
    /// scoped match is only for unprovenanced Claude rows.
    #[test]
    fn pi_aihubmix_tencent_hy4_prices_the_gateway_card() {
        let mut seen = HashSet::new();
        let mut data = FileData::default();
        let line = json!({"type": "message", "id": "h9", "timestamp": "2026-10-14T12:00:00Z",
            "message": {"role": "assistant", "provider": "aihubmix", "model": "tencent/hy4",
                        "usage": {"input": 1000000.0, "output": 1000000.0, "cacheRead": 0.0,
                                  "cacheWrite": 0.0, "totalTokens": 2000000.0}}})
        .to_string();
        pi_line(&mut seen, &line, &mut data);
        let mix = take_tagged(&mut data, "aihubmix");
        let total: f64 = mix.days.values().map(|v| v.0).sum();
        assert!((total - 3.5293).abs() < 1e-9, "{total}");
        assert!(mix.days.keys().all(|(_, m)| m == "tencent/hy4"));
    }

    /// Hermes rows price on the route-scoped slug end to end — the dated
    /// intro overlay sees aihubmix/ and stays off, while a bare slug gets
    /// Google's $2/$10 promo inside the window.
    #[test]
    fn hermes_argon_prices_on_the_route_scoped_slug() {
        let card = pricing::Price::flat(4.0, 20.0, 0.20, 4.0);
        let u = pricing::Usage {
            input: 1_000_000.0,
            output: 0.0,
            cache_read: 0.0,
            cache_write_5m: 0.0,
            cache_write_1h: 0.0,
        };
        let ms = |s: &str| DateTime::parse_from_rfc3339(s).unwrap().timestamp_millis();
        let t = ms("2026-10-14T12:00:00Z");
        assert_eq!(
            hermes_cost("aihubmix/gemini-4-argon", &card, &u, t, t),
            4.0
        );
        assert_eq!(hermes_cost("gemini-4-argon", &card, &u, t, t), 2.0);
    }

    /// Devin bills Argon on its own in-app promo card ($1/$5/$0.05
    /// cached) through Nov 30, 2026 — beating even Google's dated intro
    /// card on the same event; after the cutoff it follows the list.
    #[test]
    fn devin_argon_uses_the_in_app_promo_card() {
        // Devin logs the effort-suffixed slug; it normalises to the base
        // slug, which resolves through the baked card.
        assert_eq!(devin_model("gemini-4-argon-high"), "gemini-4-argon");
        assert!(pricing::lookup("gemini-4-argon").is_some());
        let card = pricing::Price::flat(4.0, 20.0, 0.20, 4.0);
        let ts = |s: &str| DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc);
        let io = pricing::Usage {
            input: 1_000_000.0,
            output: 1_000_000.0,
            cache_read: 0.0,
            cache_write_5m: 0.0,
            cache_write_1h: 0.0,
        };
        let cr = pricing::Usage {
            input: 0.0,
            output: 0.0,
            cache_read: 1_000_000.0,
            cache_write_5m: 0.0,
            cache_write_1h: 0.0,
        };
        // Devin bills Argon and Carbon at Google's price: intro window
        // $2 in + $10 out = $12; 1M cached input = $0.10.
        assert_eq!(
            devin_cost("gemini-4-argon", &card, &io, ts("2026-10-14T12:00:00Z")),
            12.0
        );
        assert_eq!(
            devin_cost("gemini-4-argon", &card, &cr, ts("2026-10-14T12:00:00Z")),
            0.10
        );
        assert_eq!(
            devin_cost("gemini-4-carbon", &card, &io, ts("2026-10-14T12:00:00Z")),
            12.0
        );
        assert_eq!(
            devin_cost("gemini-4-carbon", &card, &cr, ts("2026-10-14T12:00:00Z")),
            0.10
        );
        // After the promo the resolved card applies ($4 + $20).
        assert_eq!(
            devin_cost("gemini-4-argon", &card, &io, ts("2026-12-02T12:00:00Z")),
            24.0
        );
        assert_eq!(
            devin_cost("gemini-4-carbon", &card, &io, ts("2026-12-02T12:00:00Z")),
            24.0
        );
        // Non-Argon slugs fall through to cost_for untouched.
        let opus = pricing::Price::flat(5.0, 25.0, 0.50, 6.0);
        let t = ts("2026-10-14T12:00:00Z");
        assert_eq!(
            devin_cost("claude-opus-5-5", &opus, &io, t),
            cost_for("claude-opus-5-5", &opus, &io, 200_000.0, t)
        );
    }

    /// Step Code (StepFun's pi fork) writes the same v3 format under
    /// `provider: "step"` — routed to the StepFun card explicitly, so
    /// even a non-`step-*` model slug lands there.
    #[test]
    fn stepcode_lines_route_to_stepfun() {
        let mut seen = HashSet::new();
        let mut data = FileData::default();
        let normal = json!({"type": "message", "id": "s1", "timestamp": "2026-09-23T10:00:00Z",
            "message": {"role": "assistant", "provider": "step", "model": "step-5-preview",
                        "usage": {"input": 30000.0, "output": 1000.0, "cacheRead": 37.0,
                                  "cacheWrite": 0.0, "totalTokens": 31037.0,
                                  "cost": {"total": 0.0}}}})
        .to_string();
        // provider "step" routes on the provider name alone — no
        // step-* model fallback needed.
        let odd_model = normal
            .replace("\"s1\"", "\"s2\"")
            .replace("\"step-5-preview\"", "\"custom-alias\"");
        pi_line(&mut seen, &normal, &mut data);
        pi_line(&mut seen, &odd_model, &mut data);

        let stepfun = take_tagged(&mut data, "stepfun");
        assert!(data.days.is_empty());
        assert_eq!(tokens_sum(&stepfun), 2.0 * 31037.0);
        assert!(stepfun.days.keys().any(|(_, m)| m == "custom-alias"));
    }

    #[test]
    fn sessions_dir_env_precedence() {
        let home = Path::new("/home/u");
        let tail = [".pi", "agent", "sessions"];
        // The explicit session dir wins outright (and is trimmed).
        assert_eq!(
            sessions_dir_of(Some(" /x "), Some("/y"), home, &tail),
            PathBuf::from("/x")
        );
        // The config-dir override appends /sessions.
        assert_eq!(
            sessions_dir_of(None, Some("/y"), home, &tail),
            PathBuf::from("/y/sessions")
        );
        // Empty/whitespace env values count as unset → home default.
        assert_eq!(
            sessions_dir_of(Some("  "), Some("\t"), home, &tail),
            home.join(".pi").join("agent").join("sessions")
        );
        assert_eq!(
            sessions_dir_of(None, None, home, &tail),
            home.join(".pi").join("agent").join("sessions")
        );
    }

    #[test]
    fn push_unique_dedupes_against_every_earlier_entry() {
        let mut out = Vec::new();
        for d in ["/a", "/b", "/a", "/c", "/b"] {
            push_unique(&mut out, PathBuf::from(d));
        }
        assert_eq!(
            out,
            vec![PathBuf::from("/a"), PathBuf::from("/b"), PathBuf::from("/c")]
        );
    }

    #[test]
    fn push_unique_dedupes_spellings_of_one_real_dir() {
        // Two spellings of one existing dir must not become two roots —
        // the scan would count every file twice.
        let base = std::env::temp_dir()
            .join(format!("pane-pi-dedupe-{}", std::process::id()));
        let dir = base.join("real");
        std::fs::create_dir_all(&dir).unwrap();
        let mut out = Vec::new();
        push_unique(&mut out, dir.clone());
        push_unique(&mut out, dir.join(".")); // same dir, `a/.` spelling
        push_unique(&mut out, base.join("other").join("..").join("real")); // `a/../a`
        assert_eq!(out, vec![dir]);
        // A missing dir can't canonicalize and dedupes by spelling only.
        let ghost = base.join("missing");
        push_unique(&mut out, ghost.clone());
        push_unique(&mut out, ghost.clone());
        assert_eq!(out.len(), 2);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Overflowed Pi keys keep their routing prefix: take_tagged must still
    /// claim them, so capped usage lands on the right card instead of
    /// vanishing with the discarded scan.
    #[test]
    fn pi_overflow_keeps_its_card_routing() {
        let mut seen = HashSet::new();
        let mut data = FileData::default();
        let huge = "m".repeat(10_000);
        for (id, provider) in [("p1", "anthropic"), ("p2", "openai-codex")] {
            let line = json!({"type": "message", "id": id, "timestamp": "2026-08-03T10:00:00Z",
                "message": {"role": "assistant", "provider": provider, "model": &huge,
                            "usage": {"input": 100.0, "output": 50.0, "cacheRead": 0.0,
                                      "cacheWrite": 0.0, "totalTokens": 150.0,
                                      "cost": {"total": 1.0}}}})
            .to_string();
            pi_line(&mut seen, &line, &mut data);
        }
        let claude = take_tagged(&mut data, "claude");
        let codex = take_tagged(&mut data, "codex");
        // Nothing stranded between cards.
        assert!(data.days.is_empty() && data.unpriced.is_empty());
        assert_eq!(cost_sum(&claude), 1.0);
        assert_eq!(cost_sum(&codex), 1.0);
        assert_eq!(tokens_sum(&claude), 150.0);
        assert!(claude.days.keys().all(|(_, m)| m == OVERFLOW_MODEL_KEY));
        assert!(codex.days.keys().all(|(_, m)| m == OVERFLOW_MODEL_KEY));
    }

    #[test]
    fn qwen_lines_count_tokens_with_cache_split() {
        let mut data = FileData::default();
        let line = json!({"schemaVersion": 1, "timestamp": "2026-08-03T15:22:19.090Z",
            "model": "qwen-test-model", "inputTokens": 700.0, "outputTokens": 200.0,
            "cachedTokens": 300.0, "thoughtsTokens": 50.0, "totalTokens": 900.0})
        .to_string();
        qwen_line(&line, &mut data);
        qwen_line("not json", &mut data);
        // input(700, of which 300 cached) + output(200); thoughts are a
        // subset of output and must not double-count.
        assert_eq!(data.days.values().map(|v| v.1).sum::<f64>(), 900.0);
        assert_eq!(data.unpriced.get("qwen-test-model"), Some(&1));

        // Gemini-cli ancestry shape: thoughts OUTSIDE output, so
        // total(950) > input(700) + output(200) — thoughts join output.
        let mut gem = FileData::default();
        let line = json!({"schemaVersion": 1, "timestamp": "2026-08-03T15:22:19.090Z",
            "model": "qwen-test-model", "inputTokens": 700.0, "outputTokens": 200.0,
            "cachedTokens": 0.0, "thoughtsTokens": 50.0, "totalTokens": 950.0})
        .to_string();
        qwen_line(&line, &mut gem);
        assert_eq!(gem.days.values().map(|v| v.1).sum::<f64>(), 950.0);
    }

    #[test]
    fn build_spend_counts_month_to_date() {
        let today = Local::now().date_naive().num_days_from_ce();
        let month_start = Local::now()
            .date_naive()
            .with_day(1)
            .unwrap()
            .num_days_from_ce();
        let mut data = FileData::default();
        // Last month's final day: $5 that must not count toward month_cost.
        data.days.insert((month_start - 1, "m".into()), (5.0, 100.0));
        data.days.insert((today, "m".into()), (2.0, 50.0));
        // Tomorrow's $9 (clock skew, synthetic row): also excluded.
        data.days.insert((today + 1, "m".into()), (9.0, 90.0));
        let sp = build_spend("test", "Test", data);
        assert_eq!(sp.month_cost, 2.0);
    }

    /// Late in a 31-day month (the DST fall-back makes it 31d+1h), the
    /// cutoff must still reach the month's first hour — files touched
    /// there feed `month_cost`. Mid-month it's just now − 31d.
    #[test]
    fn scan_cutoff_covers_the_whole_current_month() {
        use chrono::TimeZone;
        let local_dt = |y, mo, d, h, mi| {
            Local
                .with_ymd_and_hms(y, mo, d, h, mi, 0)
                .single()
                .expect("unambiguous local time")
        };
        let last_day = local_dt(2026, 10, 31, 23, 30);
        let month_start = local_dt(2026, 10, 1, 0, 0);
        assert!(scan_cutoff(last_day) <= SystemTime::from(month_start));
        let mid = local_dt(2026, 10, 15, 12, 0);
        assert_eq!(
            scan_cutoff(mid),
            SystemTime::from(mid) - Duration::from_secs(31 * 86_400)
        );
        // The ms view OpenCode uses is the same instant, one source of
        // truth for every spend window.
        for now in [last_day, mid] {
            assert_eq!(
                spend_cutoff_ms(now),
                scan_cutoff(now)
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as i64
            );
        }
    }

    #[test]
    fn opencode_zero_cost_rows_price_through_the_chain() {
        use providers::opencode::TokenSplit;
        pricing::seed_price_for_test("step-pane-test-oc-model", pricing::Price::flat(1.0, 4.0, 0.1, 1.25));
        let split = TokenSplit { input: 1e6, output: 1e6, cache_read: 1e6, cache_write: 1e6 };
        let row = |cost: f64, model: &str, provider: &str| {
            (1_794_857_000_000.0, cost, 2e6, model.to_string(), provider.to_string(), split)
        };
        let (oc, _plan) = fold_opencode_data([
            // Go row OpenCode left at $0 → $1 + $4 + $0.10 + $1.25.
            row(0.0, "step-pane-test-oc-model", "opencode-go"),
            // A recorded cost always wins.
            row(0.5, "step-pane-test-oc-model", "opencode-go"),
            // Free SKUs, Zen, and unknown models keep OpenCode's $0.
            row(0.0, "step-pane-test-oc-model-free", "opencode-go"),
            row(0.0, "step-pane-test-oc-model", "opencode"),
            row(0.0, "pane-test-oc-unknown", "opencode-go"),
            // Cache-only rows count too — OpenCode records cache counters
            // separately; a row whose whole total is cache read/write
            // still prices ($0.10 + $1.25) and keeps its local total.
            (1_794_857_000_000.0, 0.0, 2e6, "step-pane-test-oc-model".into(), "opencode-go".into(),
                TokenSplit { input: 0.0, output: 0.0, cache_read: 1e6, cache_write: 1e6 }),
        ]);
        assert!((cost_sum(&oc) - (6.35 + 0.5 + 1.35)).abs() < 1e-9, "{}", cost_sum(&oc));
        // Every row still counts its tokens, and nothing is flagged ⚠.
        assert_eq!(oc.days.values().map(|v| v.1).sum::<f64>(), 12e6);
        assert!(oc.unpriced.is_empty());
    }

    /// Every provider routed through OpenCode stays on the OpenCode card
    /// — Go, Zen, aihubmix, openrouter, stepfun and unknown gateways all
    /// in the SAME source total, recorded and priced dollars both, no
    /// model wrongly discarded. Only identified `stepfun*-step-plan`
    /// providers also feed the Step Plan estimate.
    #[test]
    fn opencode_all_providers_share_one_source_total() {
        let none = providers::opencode::TokenSplit::default();
        let (oc, _plan) = fold_opencode_data([
            (1000.0, 1.0, 10.0, "aihubmix/step-3.7-flash".into(), "aihubmix".into(), none),
            (1000.0, 2.0, 20.0, "stepfun/step-3.7-flash".into(), "openrouter".into(), none),
            (1000.0, 3.0, 30.0, "step-5".into(), "opencode-go".into(), none),
            (1000.0, 0.0, 40.0, "step-5".into(), "opencode".into(), none),
            (1000.0, 0.5, 5.0, "custom-model".into(), "stepfun".into(), none),
            (1000.0, 0.7, 7.0, "k3".into(), "kimi-oauth".into(), none),
        ]);
        // 1.0 + 2.0 + 3.0 + 0.5 + 0.7 recorded; the Zen $0 stays $0.
        assert!((cost_sum(&oc) - 7.2).abs() < 1e-9, "{}", cost_sum(&oc));
        assert_eq!(oc.days.values().map(|v| v.1).sum::<f64>(), 112.0);
        for m in [
            "aihubmix/step-3.7-flash",
            "stepfun/step-3.7-flash",
            "step-5",
            "custom-model",
            "k3",
        ] {
            assert!(oc.days.keys().any(|(_, k)| k == m), "{m}");
        }
    }

    #[test]
    fn claude_unknown_speed_marks_foreign_log_shape() {
        let line = json!({"type": "assistant", "timestamp": "2026-07-10T10:00:00Z",
            "requestId": "req_1",
            "message": {"id": "msg_1", "model": "claude-haiku-4-5",
                        "usage": {"input_tokens": 100.0, "output_tokens": 10.0,
                                  "speed": "turbo"}}})
        .to_string();
        assert!(claude_run(&[line]).days.is_empty());
    }

    // ---- Hourly buckets (#236) ------------------------------------------

    fn hours_sum(d: &FileData) -> (f64, f64) {
        d.hours.values().fold((0.0, 0.0), |(c, t), (c2, t2)| (c + c2, t + t2))
    }

    #[test]
    fn add_event_fills_hours_only_inside_the_window() {
        let mut d = FileData::default();
        let now = Utc::now();
        add_event(&mut d, now, "claude-fable-5", 1.5, 1_000.0);
        add_event(&mut d, now - chrono::Duration::days(10), "claude-fable-5", 9.0, 9_000.0);
        // The old event still counts in days…
        assert_eq!(cost_sum(&d), 10.5);
        // …but only the in-window event made an hourly bucket.
        assert_eq!(d.hours.len(), 1);
        assert_eq!(hours_sum(&d), (1.5, 1_000.0));
        let hour = now.timestamp().div_euclid(3600);
        assert!(d.hours.contains_key(&(hour, "claude-fable-5".to_string())));
    }

    #[test]
    fn note_unpriced_counts_toward_hours() {
        let mut d = FileData::default();
        note_unpriced(&mut d, Utc::now(), "mystery-model", 5_000.0);
        assert_eq!(hours_sum(&d), (0.0, 5_000.0));
        assert_eq!(d.unpriced.get("mystery-model"), Some(&1));
    }

    #[test]
    fn merge_and_tag_helpers_keep_hours_with_their_days() {
        let now = Utc::now();
        let hour = now.timestamp().div_euclid(3600);
        let mut a = FileData::default();
        add_event(&mut a, now, "claude-fable-5", 1.0, 100.0);
        let mut b = FileData::default();
        add_event(&mut b, now, "claude-fable-5", 2.0, 200.0);
        merge_data(&mut a, b);
        assert_eq!(a.hours.get(&(hour, "claude-fable-5".into())), Some(&(3.0, 300.0)));

        // Pi-style card tags: take_tagged untags hour keys the same way
        // it untags day keys, so the routed card owns those hours.
        let mut p = FileData::default();
        add_event(&mut p, now, &format!("codex{PI_SEP}gpt-5.5"), 7.0, 700.0);
        add_event(&mut p, now, &format!("claude{PI_SEP}claude-fable-5"), 3.0, 300.0);
        let codex = take_tagged(&mut p, "codex");
        let claude = take_tagged(&mut p, "claude");
        assert_eq!(codex.hours.get(&(hour, "gpt-5.5".into())), Some(&(7.0, 700.0)));
        assert_eq!(claude.hours.get(&(hour, "claude-fable-5".into())), Some(&(3.0, 300.0)));
        assert!(p.hours.is_empty());
    }

    /// Step Code is the StepFun host: every tag in its files — plan
    /// route, PAYG stepfun, aihubmix, an unmapped route — lands on the
    /// StepFun card once at its own price. Generic pi keeps the tags
    /// separate, and only `step-plan`-tagged rows (a provider that
    /// names the plan route itself) feed the Step Plan month estimate —
    /// never PAYG `stepfun`, the step-model fallback or foreign routes.
    #[test]
    fn step_code_rows_all_fold_to_stepfun_once() {
        // A tagged pool as the scan + per-file cache would produce it:
        // today, so the plan estimate can count it.
        let today = Local::now().date_naive().num_days_from_ce();
        let hour = Utc::now().timestamp().div_euclid(3600);
        let mut step_code = FileData::default();
        for (tag, model, cost) in [
            ("step-plan", "step-5", 2.0),
            ("stepfun", "step-5", 8.0),
            ("aihubmix", "aihubmix/step-5", 1.0),
            ("step-model", "step-3.7-flash", 0.5),
            ("other", "custom-route-model", 0.25),
        ] {
            step_code
                .days
                .insert((today, format!("{tag}{PI_SEP}{model}")), (cost, 100.0));
            step_code
                .hours
                .insert((hour, format!("{tag}{PI_SEP}{model}")), (cost, 100.0));
        }
        let mut generic = FileData::default();
        for (tag, model, cost) in [
            ("claude", "claude-fable-5", 3.0),
            ("step-plan", "step-5", 4.0),
            ("stepfun", "step-5", 7.0),
            ("step-model", "step-3.5-flash", 1.5),
            ("other", "nvidia-model", 9.0),
        ] {
            generic
                .days
                .insert((today, format!("{tag}{PI_SEP}{model}")), (cost, 200.0));
        }

        let (claude, _codex, _mix, stepfun, _minimax, plan) = pi_fold(step_code, generic, true);
        // Step Code: all five rows merged once — including `other`.
        assert_eq!(tokens_sum(&stepfun), 5.0 * 100.0 + 3.0 * 200.0);
        assert!(stepfun.days.keys().any(|(_, m)| m == "step-5"));
        assert!(stepfun.days.keys().any(|(_, m)| m == "aihubmix/step-5"));
        assert!(stepfun.days.keys().any(|(_, m)| m == "custom-route-model"));
        assert!(stepfun.days.keys().any(|(_, m)| m == "step-3.7-flash"));
        assert!(stepfun.days.keys().any(|(_, m)| m == "step-3.5-flash"));
        // Generic pi: the claude tag kept its own card; `other` dropped.
        assert_eq!(tokens_sum(&claude), 200.0);
        assert!(claude.days.keys().all(|(_, m)| m == "claude-fable-5"));
        // Plan estimate: only identified `step-plan` tags — 2.0 + 4.0;
        // the PAYG `stepfun` rows (8.0 + 7.0) display but don't count.
        assert_eq!(plan, 6.0);
    }

    /// The quota-capacity estimate only counts models that look
    /// first-party for the two card families with a weekly quota —
    /// BYOK/foreign traffic stays on the card for spend but is kept out
    /// of capacity.rs's backing totals. Account-scoped ids (`claude@…`)
    /// share the family's rule; other families always pass.
    #[test]
    fn capacity_model_keeps_quota_estimates_first_party() {
        for id in ["claude", "claude@acct123"] {
            assert!(capacity_model(id, "claude-opus-5-5"));
            assert!(capacity_model(id, "anthropic/claude-opus-5-5"));
            assert!(capacity_model(id, "Claude-Fable-5"));
            assert!(!capacity_model(id, "anthropic.claude-3-7"), "Bedrock is foreign");
            assert!(!capacity_model(id, "MiniMax-M3"));
            assert!(!capacity_model(id, "qwen3.8-max"));
            assert!(!capacity_model(id, "step-5"));
        }
        for id in ["codex", "codex@acct123"] {
            assert!(capacity_model(id, "gpt-5.6-sol"));
            assert!(capacity_model(id, "openai/gpt-5"));
            assert!(capacity_model(id, "codex-mini-latest"));
            assert!(capacity_model(id, "o3"));
            assert!(capacity_model(id, "o4-mini"));
            assert!(capacity_model(id, "openai/o1-pro"));
            assert!(!capacity_model(id, "kimi-oauth/k3"));
            assert!(!capacity_model(id, "step-5"));
            assert!(!capacity_model(id, "gpt5"), "needs the dash");
        }
        // Families without a quota estimate keep every model.
        for id in ["opencode", "kimi", "stepfun", "grok@x"] {
            assert!(capacity_model(id, "anything-at-all"));
        }
    }

    /// A mixed-model current-hour fixture: displayed dollars/tokens keep
    /// every model, but the staged hourly backing window_totals (the
    /// capacity estimate) only counts the first-party ones — for the
    /// default card and account-scoped ids alike.
    #[test]
    fn staged_hours_exclude_non_native_models() {
        let now = Utc::now();
        let hour = now.timestamp().div_euclid(3600);
        let mut data = FileData::default();
        add_event(&mut data, now, "claude-fable-5", 1.0, 100.0);
        add_event(&mut data, now, "qwen3.8-max", 2.0, 200.0);
        add_event(&mut data, now, "step-5", 3.0, 300.0);
        let sp = build_spend("claude@testcap", "Claude Test", data);
        // Displayed spend keeps all three models.
        assert_eq!(sp.today.cost, 6.0);
        assert_eq!(sp.today.tokens, 600.0);
        let staged = staged_hours().lock().unwrap();
        let by_hour = staged.get("claude@testcap").expect("staged");
        // Only the native model's 100 tokens made the capacity backing.
        assert_eq!(by_hour.get(&hour), Some(&(1.0, 100.0)));
    }

    /// The Step Plan estimate reads only identified plan-route rows
    /// inside the current local month — `stepfun-step-plan` /
    /// `stepfun-ai-step-plan` providers count (recorded or priced);
    /// PAYG `stepfun`/`stepfun-ai`, vendor-name `step`, `opencode-go`
    /// and step-* models on other providers do not.
    #[test]
    fn opencode_step_plan_estimate_counts_only_identified_plan_rows() {
        let none = providers::opencode::TokenSplit::default();
        let now_ms = Utc::now().timestamp_millis() as f64;
        let last_month_ms = now_ms - 40.0 * 86_400_000.0;
        let (oc, plan) = fold_opencode_data([
            (now_ms, 2.0, 10.0, "step-5".into(), "stepfun-step-plan".into(), none),
            (now_ms, 1.5, 10.0, "custom".into(), "stepfun-ai-step-plan".into(), none),
            // PAYG and vendor routes are not plan billing.
            (now_ms, 5.0, 10.0, "step-5".into(), "stepfun".into(), none),
            (now_ms, 5.0, 10.0, "step-5".into(), "stepfun-ai".into(), none),
            (now_ms, 5.0, 10.0, "step-5".into(), "step".into(), none),
            (now_ms, 3.0, 10.0, "step-5".into(), "opencode-go".into(), none),
            (now_ms, 4.0, 10.0, "step-5".into(), "openrouter".into(), none),
            // Plan route but outside the month → excluded.
            (last_month_ms, 9.0, 10.0, "step-5".into(), "stepfun-step-plan".into(), none),
        ]);
        assert_eq!(cost_sum(&oc), 2.0 + 1.5 + 5.0 + 5.0 + 5.0 + 3.0 + 4.0 + 9.0);
        assert_eq!(plan, 3.5);
    }

    /// window_totals: None before the first completed scan, then sums the
    /// buckets at or after the floored window start. One test owns the
    /// shared static so parallel tests can't interleave with it.
    #[test]
    fn window_totals_sums_hours_from_the_floored_start() {
        reset_recent_hours();
        assert!(window_totals("claude", 0, i64::MAX).is_none(), "no scan yet → None");

        let hour_ms = 3_600_000i64;
        let mut claude = HashMap::new();
        claude.insert(100i64, (10.0, 1_000.0));
        claude.insert(101i64, (20.0, 2_000.0));
        claude.insert(102i64, (30.0, 3_000.0));
        let mut map: HashMap<String, HashMap<i64, (f64, f64)>> = HashMap::new();
        map.insert("claude".into(), claude);
        map.insert("codex".into(), HashMap::from([(101i64, (5.0, 500.0))]));
        publish_test_hours(map, 999, true);
        let wt = |cost, tokens| {
            Some(WindowTotals { cost, tokens, scan_started_ms: 999, complete: true })
        };

        // since_ms mid-hour-101 floors to hour 101 → hours 101+102 count.
        // The stamp tells callers which scan these totals came from.
        assert_eq!(window_totals("claude", 101 * hour_ms + 1_234, i64::MAX), wt(50.0, 5_000.0));
        // until_ms bounds the top end: hour 102 excluded at an exact
        // boundary, included when until lands mid-hour-102 (ceil).
        assert_eq!(window_totals("claude", 0, 102 * hour_ms), wt(30.0, 3_000.0));
        assert_eq!(window_totals("claude", 0, 102 * hour_ms + 1), wt(60.0, 6_000.0));
        assert_eq!(window_totals("codex", 101 * hour_ms, i64::MAX), wt(5.0, 500.0));
        // A card nobody logged into sums to zero once a scan ran.
        assert_eq!(window_totals("grok", 0, i64::MAX), wt(0.0, 0.0));

        reset_recent_hours();
    }

    /// Live probe over this machine's real logs + Cursor export. Prints
    /// aggregates and the CSV header only. Run via
    /// `cargo test --lib spend -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_probe() {
        // Real export data is echoed here — cap every dump at 200 chars.
        let clip = |s: String| s.chars().take(200).collect::<String>();
        let csv = tauri::async_runtime::block_on(crate::providers::cursor::fetch_usage_csv());
        eprintln!("cursor csv: {} bytes", csv.as_deref().map(str::len).unwrap_or(0));
        if let Some(c) = &csv {
            eprintln!("{}", clip(format!("csv header: {}", c.lines().next().unwrap_or(""))));
            for row in c.lines().skip(1).take(3) {
                let cells = super::split_csv_row(row);
                eprintln!(
                    "{}",
                    clip(format!(
                        "row: date={:?} parsed={} model={:?} in={:?} out={:?} total={:?} cost={:?}",
                        cells.first(),
                        cells.first().map(|d| super::parse_csv_date(d).is_some()).unwrap_or(false),
                        cells.get(4),
                        cells.get(6),
                        cells.get(9),
                        cells.get(10),
                        cells.get(11),
                    ))
                );
            }
        }
        for sp in super::collect(csv, true) {
            eprintln!(
                "{}",
                clip(format!(
                    "{}: today=${:.2} 30d=${:.2} tokens30={:.0} unpriced={} {:?}",
                    sp.id, sp.today.cost, sp.last30.cost, sp.last30.tokens, sp.unpriced, sp.unpriced_models
                ))
            );
        }
    }
}

#[cfg(test)]
mod merge_spend_tests {
    use super::*;

    #[test]
    fn a_model_grouped_by_one_source_is_still_counted_by_name() {
        // "shared" is $2 of a $100 CLI window — below the naming
        // threshold there, so the CLI's own list folds it into "Other" —
        // and $8 of a $20 desktop window. The card must show $10.
        let now = Utc::now();
        let mut cli = FileData::default();
        add_event(&mut cli, now, "big", 98.0, 1_000.0);
        add_event(&mut cli, now, "shared", 2.0, 10.0);
        let mut desktop = FileData::default();
        add_event(&mut desktop, now, "other-big", 12.0, 500.0);
        add_event(&mut desktop, now, "shared", 8.0, 40.0);

        let mut card = build_spend("grok", "Grok", cli);
        assert!(
            !card.today.models.iter().any(|m| m.model == "shared"),
            "precondition: the CLI source alone groups it"
        );
        merge_provider_spend(&mut card, build_spend("cursor", "Cursor", desktop));

        let shared = card.today.models.iter().find(|m| m.model == "shared").expect("named row");
        assert!((shared.cost - 10.0).abs() < 1e-9);
        assert!((shared.tokens - 50.0).abs() < 1e-9);
        let total: f64 = card.today.models.iter().map(|m| m.cost).sum();
        assert!((total - 120.0).abs() < 1e-9 && (card.today.cost - 120.0).abs() < 1e-9);
    }

    #[test]
    fn two_sources_add_up_on_one_card() {
        let now = Utc::now();
        let mut cli = FileData::default();
        add_event(&mut cli, now, "grok-4.7", 2.0, 1_000.0);
        let mut desktop = FileData::default();
        add_event(&mut desktop, now, "grok-4.7", 1.0, 500.0);
        add_event(&mut desktop, now, "composer-2.5", 3.0, 2_000.0);
        note_unpriced(&mut desktop, now, "mystery-model", 10.0);

        let mut card = build_spend("grok", "Grok", cli);
        let mut export = build_spend("cursor", "Cursor", desktop);
        export.estimated = true;
        merge_provider_spend(&mut card, export);

        assert_eq!((card.id.as_str(), card.name.as_str()), ("grok", "Grok"));
        assert!((card.today.cost - 6.0).abs() < 1e-9);
        assert!((card.last30.cost - 6.0).abs() < 1e-9);
        assert!((card.last30.tokens - 3_510.0).abs() < 1e-9);
        assert!((card.month_cost - 6.0).abs() < 1e-9);
        assert!((card.trend[TREND_DAYS - 1] - 3_510.0).abs() < 1e-9);
        // Model rows merge by name (the unpriced model's tokens sit in
        // a zero-dollar "Other" row).
        let mut rows: Vec<(&str, f64)> = card
            .today
            .models
            .iter()
            .filter(|m| m.cost > 0.0)
            .map(|m| (m.model.as_str(), m.cost))
            .collect();
        rows.sort_by(|a, b| a.0.cmp(b.0));
        assert_eq!(rows, [("composer-2.5", 3.0), ("grok-4.7", 3.0)]);
        assert_eq!(card.unpriced, 1);
        assert_eq!(card.unpriced_models, ["mystery-model"]);
        assert!(card.estimated);
    }
}

#[cfg(test)]
mod minimax_api_routing_tests {
    use super::*;

    #[test]
    fn what_counts_as_minimax_own_api() {
        // No provider recorded (Claude Code): the vendor's spelling decides.
        assert!(minimax_api_model("MiniMax-M4"));
        assert!(minimax_api_model("minimax/MiniMax-M3.1-Flash"));
        assert!(!minimax_api_model("minimax-m4")); // a reseller's slug
        assert!(!minimax_api_model("claude-opus-5-5"));
        // Provider recorded: the provider's name decides, never the model.
        assert!(minimax_provider("minimax"));
        assert!(minimax_provider("MiniMax-CN"));
        assert!(!minimax_provider("custom"));
        assert!(!minimax_provider("aihubmix"));
        assert!(!minimax_provider("openrouter-ergo"));
        // Hermes also records the URL: MiniMax's hosts only.
        assert!(hermes_minimax_route("minimax-oauth", ""));
        assert!(hermes_minimax_route("custom", "https://api.minimax.io/v1"));
        assert!(!hermes_minimax_route("custom", ""));
        assert!(!hermes_minimax_route("custom", "https://aihubmix.com/v1"));
        assert!(!hermes_minimax_route("minimax", "https://notminimax.io/v1"));
    }

    #[test]
    fn split_moves_day_hour_and_unpriced_rows_together() {
        let now = Utc::now();
        let mut data = FileData::default();
        add_event(&mut data, now, "MiniMax-M4", 3.0, 300.0);
        add_event(&mut data, now, "claude-opus-5-5", 5.0, 500.0);
        add_event(&mut data, now, "minimax-m4", 1.0, 100.0);
        note_unpriced(&mut data, now, "MiniMax-M78", 40.0);
        note_unpriced(&mut data, now, "mystery", 7.0);

        let moved = split_models_by(&mut data, minimax_api_model);
        // Nothing is lost and nothing is on both sides.
        let cost = |d: &FileData| d.days.values().map(|v| v.0).sum::<f64>();
        let tokens = |d: &FileData| d.days.values().map(|v| v.1).sum::<f64>();
        assert_eq!((cost(&moved), tokens(&moved)), (3.0, 340.0));
        assert_eq!((cost(&data), tokens(&data)), (6.0, 607.0));
        assert!(moved.days.keys().all(|(_, m)| m.starts_with("MiniMax-")));
        assert!(!data.days.keys().any(|(_, m)| m.starts_with("MiniMax-")));
        assert!(moved.hours.keys().all(|(_, m)| m.starts_with("MiniMax-")) && !moved.hours.is_empty());
        assert!(!data.hours.keys().any(|(_, m)| m.starts_with("MiniMax-")));
        assert_eq!(moved.unpriced.get("MiniMax-M78"), Some(&1));
        assert_eq!(data.unpriced.get("mystery"), Some(&1));
        assert!(!data.unpriced.contains_key("MiniMax-M78"));
    }

    #[test]
    fn pi_minimax_provider_rows_reach_the_minimax_card() {
        let line = |id: &str, provider: &str, model: &str| {
            serde_json::json!({"type": "message", "id": id, "timestamp": "2026-12-06T10:00:00Z",
                "message": {"role": "assistant", "provider": provider, "model": model,
                    "usage": {"input": 100.0, "output": 50.0, "cacheRead": 0.0, "cacheWrite": 0.0,
                              "totalTokens": 150.0, "cost": {"total": 0.25}}}})
            .to_string()
        };
        let mut seen = HashSet::new();
        let mut generic = FileData::default();
        pi_line(&mut seen, &line("a", "minimax", "MiniMax-M4"), &mut generic);
        pi_line(&mut seen, &line("b", "minimax-cn", "MiniMax-M4"), &mut generic);
        pi_line(&mut seen, &line("c", "aihubmix", "minimax-m4"), &mut generic);
        let mut step_code = FileData::default();
        pi_line(&mut seen, &line("d", "minimax", "MiniMax-M4"), &mut step_code);
        pi_line(&mut seen, &line("e", "stepfun", "step-5"), &mut step_code);

        let tokens = |d: &FileData| d.days.values().map(|v| v.1).sum::<f64>();
        let off = pi_fold(step_code.clone(), generic.clone(), false);
        let (_claude, _codex, aihubmix, stepfun, minimax, _plan) = pi_fold(step_code, generic, true);
        // MiniMax's own API from either pool; the gateway and Step Code's
        // other routes keep theirs.
        assert_eq!(tokens(&minimax), 450.0);
        assert!(minimax.days.keys().all(|(_, m)| m == "MiniMax-M4"));
        assert_eq!(tokens(&aihubmix), 150.0);
        assert_eq!(tokens(&stepfun), 150.0);
        // MiniMax card off: nothing is routed. Step Code's row counts on
        // StepFun like any other route it drives; generic pi has no card
        // for it, as before.
        assert_eq!(tokens(&off.4), 0.0);
        assert_eq!(tokens(&off.3), 300.0);
        assert_eq!(tokens(&off.2), 150.0);
    }

    #[test]
    fn deepseek_app_rows_on_minimax_api_reach_the_minimax_card() {
        let ev = |provider: &str, model: &str| providers::dsh::DshEvent {
            ts_ms: Utc::now().timestamp_millis(),
            provider: provider.into(),
            model: model.into(),
            input: 1_000.0,
            output: 500.0,
            cache_read: 0.0,
            cache_write: 0.0,
        };
        let events = || {
            vec![
                ev("minimax", "MiniMax-M4"),
                ev("custom", "MiniMax-M4"),
                ev("deepseek", "deepseek-flash"),
                ev("aihubmix", "minimax-m4"),
            ]
        };
        let (deepseek, minimax) = deepseek_harness_priced(events(), true);
        let tokens = |d: &FileData| {
            d.days.values().map(|v| v.1).sum::<f64>() + 0.0
        };
        let models = |d: &FileData| {
            let mut m: Vec<String> = d.days.keys().map(|(_, m)| m.clone()).chain(d.unpriced.keys().cloned()).collect();
            m.sort();
            m.dedup();
            m
        };
        // Only the `minimax` provider's turn moves; the same model on a
        // custom provider is that provider's billing and stays.
        assert_eq!(models(&minimax), ["MiniMax-M4"]);
        assert_eq!(tokens(&minimax), 1_500.0);
        assert_eq!(models(&deepseek), ["MiniMax-M4", "deepseek-flash", "minimax-m4"]);
        // MiniMax card switched off: everything stays on the DeepSeek card.
        let (deepseek, minimax) = deepseek_harness_priced(events(), false);
        assert!(models(&minimax).is_empty());
        assert_eq!(models(&deepseek).len(), 3);
    }
}
