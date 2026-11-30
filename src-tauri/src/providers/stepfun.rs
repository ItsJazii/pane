use super::{bounded_text, http, json_body, stored_api_key, Metric, Snapshot};
use crate::spend;
use serde_json::Value;
use std::path::{Path, PathBuf};

const ID: &str = "stepfun";
const NAME: &str = "StepFun";
// Wallet/probe JSON is kilobytes; 1 MiB bounds a hostile or broken body.
const MAX_BODY: usize = 1024 * 1024;

// Step Plan pricing rule (platform.stepfun.com/docs/zh/step-plan/overview):
// 1M Credit = ¥1, charged at model list price, pool issued monthly and
// cleared at month end. Our spend is USD and CN list ≈ USD × 7, so
// Credits(M) ≈ month USD × 7.
const CNY_PER_USD: f64 = 7.0;

// One host per region, same paths — api.stepfun.com serves CN keys.
const ACCOUNT_URLS: [&str; 2] = [
    "https://api.stepfun.ai/v1/accounts",
    "https://api.stepfun.com/v1/accounts",
];
// Step Plan keys carry no wallet — the accounts endpoint rejects them.
// /models answers 200 for a valid Step Plan key, which is the only signal
// the API offers: plan quota itself is dashboard-only.
const PLAN_MODELS_URLS: [&str; 2] = [
    "https://api.stepfun.ai/step_plan/v1/models",
    "https://api.stepfun.com/step_plan/v1/models",
];

pub async fn snapshot() -> Snapshot {
    match fetch().await {
        Ok(s) => s,
        Err(e) => Snapshot::error(ID, NAME, e),
    }
}

/// Fingerprint of the effective credential — lets the snapshot cache
/// drop a last-good card minted under a different key (new paste, env
/// change, a different Step Code profile), same mechanism as
/// claude/codex/opencode. Never the raw key.
pub fn default_identity() -> Option<String> {
    stored_api_key(ID, &["STEPFUN_API_KEY", "STEP_API_KEY"])
        .or_else(stepcode_key)
        .map(|k| super::key_fingerprint(&k))
}

/// Region hosts each carry a subset of keys, and any of them can be
/// down: advance to the next on auth rejection (401/403), rate limiting
/// (429), server errors (5xx), and transport failures. A 2xx from any
/// host is authoritative; a non-retry status (404-style) is a real
/// answer the callers interpret themselves.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Try {
    Ok,
    Status(u16),
    Transport,
}

/// What `try_urls` should do once every host answered.
#[derive(Debug, PartialEq)]
enum Pick {
    /// Return this host's response to the caller.
    Use(usize),
    /// Every host auth-rejected → the callers' "key rejected" path
    /// (plan probe, then the paste-a-key error).
    Rejected,
    /// Surface the last non-auth failure — a 5xx/429/transport error
    /// says more than the 401/403 another region returned.
    Fail(usize),
}

fn retryable(s: u16) -> bool {
    s == 401 || s == 403 || s == 429 || s >= 500
}

fn pick_outcome(outcomes: &[Try]) -> Pick {
    let mut last_non_auth = None;
    for (i, o) in outcomes.iter().enumerate() {
        match *o {
            Try::Ok => return Pick::Use(i),
            Try::Status(s) if !retryable(s) => return Pick::Use(i),
            Try::Status(s) => {
                if s != 401 && s != 403 {
                    last_non_auth = Some(i);
                }
            }
            Try::Transport => last_non_auth = Some(i),
        }
    }
    match last_non_auth {
        Some(i) => Pick::Fail(i),
        None => Pick::Rejected,
    }
}

/// GET `urls` in order with the key (.ai first, then .com). Returns the
/// answering url with the first non-retryable response, Err on the most
/// useful failure when every host fell over, or None when every host
/// auth-rejected the key.
async fn try_urls<'u>(
    urls: &[&'u str],
    key: &str,
) -> Result<Option<(&'u str, reqwest::Response)>, String> {
    let mut failures: Vec<(Try, String)> = Vec::new();
    for url in urls {
        match http().get(*url).bearer_auth(key).send().await {
            Err(e) => failures.push((Try::Transport, format!("{url}: {e}"))),
            Ok(resp) => {
                let s = resp.status().as_u16();
                if retryable(s) {
                    failures.push((Try::Status(s), format!("{url}: HTTP {s}")));
                } else {
                    return Ok(Some((*url, resp)));
                }
            }
        }
    }
    let outcomes: Vec<Try> = failures.iter().map(|(t, _)| *t).collect();
    match pick_outcome(&outcomes) {
        Pick::Fail(i) => Err(failures[i].1.clone()),
        // All auth rejections (Use is unreachable — non-retryable
        // statuses return inside the loop).
        Pick::Rejected | Pick::Use(_) => Ok(None),
    }
}

/// Step Code (StepFun's official CLI) stores its credential as
/// `{"step": {"type","access","profile",…}}` — its docs put it at
/// ~/.stepcode/agent/auth.json but real installs also use
/// ~/.stepcode/auth.json, so both are tried (plus $STEP_CODING_AGENT_DIR).
/// For `platform_*` profiles `access` is a plain StepFun API key — the
/// same key this card asks for — so a signed-in Step Code user needs
/// no Settings entry. `step_plan*` profiles hold a browser OAuth token
/// for the plan endpoint instead, which /v1/accounts can't use; those
/// are ignored, as are missing or garbled files. Never logged.
fn stepcode_api_key(auth_json: &str) -> Option<String> {
    let step = serde_json::from_str::<Value>(auth_json).ok()?.get("step")?.clone();
    let profile = step.get("profile").and_then(Value::as_str)?;
    if !profile.starts_with("platform_") {
        return None;
    }
    step.get("access")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(str::to_string)
}

/// Step Code auth.json candidates, tried in order: the agent-dir
/// override, the docs' agent/auth.json, then the root auth.json real
/// installs use. An empty/whitespace env var means unset.
fn stepcode_auth_candidates(agent_env: Option<&str>, home: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(dir) = agent_env.map(str::trim).filter(|s| !s.is_empty()) {
        out.push(Path::new(dir).join("auth.json"));
    }
    out.push(home.join(".stepcode").join("agent").join("auth.json"));
    out.push(home.join(".stepcode").join("auth.json"));
    out
}

/// The Step Code credential file, if it holds a platform API key.
fn stepcode_key() -> Option<String> {
    let home = dirs::home_dir()?;
    for path in stepcode_auth_candidates(
        std::env::var("STEP_CODING_AGENT_DIR").ok().as_deref(),
        &home,
    ) {
        // auth.json is a few hundred bytes — size-gate before reading so
        // a swapped or corrupt file can't be slurped wholesale.
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.len() > 64 * 1024 {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Some(key) = stepcode_api_key(&raw) {
            return Some(key);
        }
    }
    None
}

async fn fetch() -> Result<Snapshot, String> {
    let Some(key) = stored_api_key("stepfun", &["STEPFUN_API_KEY", "STEP_API_KEY"])
        .or_else(stepcode_key)
    else {
        return Ok(Snapshot::no_credentials(
            ID,
            NAME,
            "Paste a StepFun API key in Settings (gear icon).",
        ));
    };

    match try_urls(&ACCOUNT_URLS, &key).await? {
        Some((url, resp)) => {
            if !resp.status().is_success() {
                return Err(format!("accounts endpoint: HTTP {}", resp.status()));
            }
            let doc = json_body(resp, MAX_BODY, "accounts").await?;
            // .com accounts are billed in CNY.
            let sign = if url.contains("stepfun.com") { "¥" } else { "$" };
            // A Step Plan subscription can't be detected over the API —
            // /step_plan/v1/models answers 200 for any valid key, and
            // probing a real plan endpoint would spend the user's money —
            // so a wallet key shows the wallet card.
            let (plan, metrics) = parse_account(&doc, sign, Some("Credits used"), Some(&key))?;
            Ok(Snapshot::ok(ID, NAME, plan, metrics))
        }
        None => {
            // Both wallet endpoints rejected the key — it may be a Step
            // Plan key, which only exists on the plan surface. A 200 on
            // /models proves the key is real rather than a typo.
            let plan_probe = try_urls(&PLAN_MODELS_URLS, &key).await?;
            if let Some((_, resp)) = plan_probe {
                if !resp.status().is_success() {
                    return Err("key was rejected — paste a fresh key in Settings (gear icon)".into());
                }
                // The probe only needs the status, but still bound the
                // body — no unbounded reads anywhere on this card.
                let _ = bounded_text(resp, MAX_BODY).await;
                let (chip, metrics) = plan_metrics(spend::step_plan_month_cost());
                return Ok(Snapshot::ok(ID, NAME, chip, metrics));
            }
            Err("key was rejected — paste a fresh key in Settings (gear icon)".into())
        }
    }
}

/// Step Plan rows for a plan-only key (one the wallet endpoints rejected
/// outright): this month's "Plan Credits" estimated from local spend, as
/// text — the plan's pool size isn't readable, and a bar against an
/// unknown pool would lie. The estimate only counts log rows on an
/// identified plan route (`stepfun-step-plan`/`stepfun-ai-step-plan`
/// providers in Step Code/pi/OpenCode logs) — PAYG `stepfun*` routes,
/// `step`-named vendors, inferred step-* model names and foreign routes
/// are left out rather than guessed. `Some(0)` means a completed scan
/// found none — it doesn't prove the account itself was quiet.
fn plan_metrics(month_cost_usd: Option<f64>) -> (Option<String>, Vec<Metric>) {
    let estimate = match month_cost_usd {
        Some(usd) if usd > 0.0 => {
            format!("≈{:.0}M Credits this month · est. from identified plan routes", usd * CNY_PER_USD)
        }
        Some(_) => "No identified Step Plan spend in local logs".into(),
        None => "Estimating…".into(),
    };
    (Some("Step Plan".to_string()), vec![Metric::text("Plan Credits", estimate)])
}

/// `GET /v1/accounts` body: `{object:"account", type:"prepaid"|"postpaid",
/// balance, total_cash_balance, total_voucher_balance}`. `sign` is the
/// region's currency ($ on .ai, ¥ on .com). `meter_label` is the wallet
/// bar's row label — `Some("Credits used")` for a plain wallet key,
/// `Some("Wallet")` when a Step Plan sits beside it (pay-as-you-go
/// clients on /v1 still drain the wallet), `None` for no meter at all.
/// `identity_key` binds the meter's high-water mark to the effective
/// credential so a key swap can't inherit the old account's baseline.
fn parse_account(
    doc: &Value,
    sign: &str,
    meter_label: Option<&str>,
    identity_key: Option<&str>,
) -> Result<(Option<String>, Vec<Metric>), String> {
    parse_account_in(&super::config_dir(), doc, sign, meter_label, identity_key)
}

/// `parse_account` against a caller-chosen config dir so tests never
/// touch the real `credit_baselines.json` high-water marks.
fn parse_account_in(
    dir: &Path,
    doc: &Value,
    sign: &str,
    meter_label: Option<&str>,
    identity_key: Option<&str>,
) -> Result<(Option<String>, Vec<Metric>), String> {
    let balance = doc
        .get("balance")
        .and_then(Value::as_f64)
        .ok_or_else(|| "account response has no balance".to_string())?;

    let mut metrics = Vec::new();
    // Credits-used meter against the highest balance seen locally —
    // top-ups raise it (feeds the Almost Out notification).
    if let Some(label) = meter_label {
        if let Some(meter) = super::credit_meter_labeled_identity_in(
            dir,
            ID,
            sign,
            balance,
            label,
            "",
            identity_key,
        ) {
            metrics.push(meter);
        }
    }
    metrics.push(Metric::text("Balance", format!("{sign}{balance:.2}")));
    let vouchers = doc
        .get("total_voucher_balance")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    // A balance that is all vouchers would repeat the same number twice —
    // the Vouchers row only appears when it says something Balance doesn't.
    if vouchers > 0.0 && (balance - vouchers).abs() >= 0.005 {
        metrics.push(Metric::text("Vouchers", format!("{sign}{vouchers:.2}")));
    }

    let plan = doc.get("type").and_then(Value::as_str).and_then(|t| match t {
        "prepaid" => Some("Prepaid".to_string()),
        "postpaid" => Some("Postpaid".to_string()),
        _ => None,
    });
    Ok((plan, metrics))
}

#[cfg(test)]
mod tests {
    use super::{
        parse_account_in, pick_outcome, plan_metrics, stepcode_api_key,
        stepcode_auth_candidates, Metric, Pick, Try,
    };
    use std::path::Path;
    use serde_json::json;
    use std::path::PathBuf;

    fn text_row<'a>(metrics: &'a [Metric], label: &str) -> Option<&'a Metric> {
        metrics.iter().find(|m| m.kind == "text" && m.label == label)
    }

    // A fresh dir per test: credit_meter_labeled_in persists
    // credit_baselines.json, and the real config dir's high-water marks
    // must never see test balances.
    fn tmpdir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pane-stepfun-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn prepaid_with_vouchers_shows_plan_balance_and_vouchers() {
        let dir = tmpdir("prepaid");
        let (plan, metrics) = parse_account_in(&dir, &json!({
            "object": "account",
            "type": "prepaid",
            "balance": 12.345,
            "total_cash_balance": 10.0,
            "total_voucher_balance": 2.345,
        }), "$", Some("Credits used"), None)
        .unwrap();
        assert_eq!(plan.as_deref(), Some("Prepaid"));
        assert_eq!(
            text_row(&metrics, "Balance").and_then(|m| m.value.as_deref()),
            Some("$12.35")
        );
        assert_eq!(
            text_row(&metrics, "Vouchers").and_then(|m| m.value.as_deref()),
            Some("$2.35")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cn_accounts_show_yuan() {
        // .com accounts bill in CNY — same body, ¥ sign.
        let dir = tmpdir("cn");
        let (plan, metrics) = parse_account_in(&dir, &json!({
            "object": "account",
            "type": "prepaid",
            "balance": 99.08,
            "total_cash_balance": 100.0,
            "total_voucher_balance": 0.0,
        }), "¥", Some("Credits used"), None)
        .unwrap();
        assert_eq!(plan.as_deref(), Some("Prepaid"));
        assert_eq!(
            text_row(&metrics, "Balance").and_then(|m| m.value.as_deref()),
            Some("¥99.08")
        );
        assert!(text_row(&metrics, "Vouchers").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn all_voucher_balance_shows_one_row() {
        let dir = tmpdir("allvoucher");
        let (_, metrics) = parse_account_in(&dir, &json!({
            "object": "account", "type": "prepaid", "balance": 44.25,
            "total_cash_balance": 0.0,
            "total_voucher_balance": 44.25,
        }), "$", Some("Credits used"), None)
        .unwrap();
        assert_eq!(
            text_row(&metrics, "Balance").and_then(|m| m.value.as_deref()),
            Some("$44.25")
        );
        assert!(text_row(&metrics, "Vouchers").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn postpaid_without_vouchers_hides_the_voucher_row() {
        let dir = tmpdir("postpaid");
        let (plan, metrics) = parse_account_in(&dir, &json!({
            "object": "account",
            "type": "postpaid",
            "balance": 4.0,
            "total_cash_balance": 4.0,
            "total_voucher_balance": 0.0,
        }), "$", Some("Credits used"), None)
        .unwrap();
        assert_eq!(plan.as_deref(), Some("Postpaid"));
        assert_eq!(
            text_row(&metrics, "Balance").and_then(|m| m.value.as_deref()),
            Some("$4.00")
        );
        assert!(text_row(&metrics, "Vouchers").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_key_keeps_a_wallet_bar_beside_balance() {
        // omp-style clients bill the pay-as-you-go wallet directly via
        // /v1 — a Step Plan key still needs the API-authoritative meter.
        let dir = tmpdir("wallet-bar");
        let (plan, metrics) = parse_account_in(&dir, &json!({
            "object": "account",
            "type": "prepaid",
            "balance": 43.40,
            "total_cash_balance": 43.40,
            "total_voucher_balance": 0.0,
        }), "¥", Some("Wallet"), None)
        .unwrap();
        assert_eq!(plan.as_deref(), Some("Prepaid"));
        assert_eq!(metrics[0].kind, "progress");
        assert_eq!(metrics[0].label, "Wallet");
        assert!(
            metrics[0].detail.as_deref().is_some_and(|d| d.contains("¥43.40")),
            "detail={:?}", metrics[0].detail
        );
        assert_eq!(
            text_row(&metrics, "Balance").and_then(|m| m.value.as_deref()),
            Some("¥43.40")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The wallet baseline binds to the effective credential: a legacy
    /// bare number is adopted under the first identity that sees it
    /// (upgrade must not wipe the high-water mark), a stored fingerprint
    /// that differs resets, and no identity keeps the legacy
    /// bare-number behaviour. The raw key never reaches the file.
    #[test]
    fn credit_meter_baseline_follows_the_effective_key() {
        let dir = tmpdir("baseline-key");
        let doc = |b: f64| json!({"object": "account", "type": "prepaid", "balance": b});
        let label = Some("Credits used");
        // Legacy bare-number baseline, as written before fingerprints.
        let (_, m) = parse_account_in(&dir, &doc(100.0), "$", label, None).unwrap();
        assert_eq!(m[0].used_percent, Some(0.0));
        // Identity A adopts it: $50 of the adopted $100 is 50% used, and
        // the entry is rewritten with A's fingerprint.
        let (_, m) = parse_account_in(&dir, &doc(50.0), "$", label, Some("sk-a")).unwrap();
        assert_eq!(m[0].used_percent, Some(50.0));
        let entry = || {
            serde_json::from_str::<serde_json::Value>(
                &std::fs::read_to_string(dir.join("credit_baselines.json")).unwrap(),
            )
            .unwrap()["stepfun"]
                .clone()
        };
        assert_eq!(entry()["b"].as_f64(), Some(100.0));
        assert_eq!(
            entry()["fp"].as_str(),
            Some(crate::providers::key_fingerprint("sk-a").as_str())
        );
        // Key B: a new $90 wallet resets to its own baseline — 0% used,
        // not 90% of A's adopted $100 pot.
        let (_, m) = parse_account_in(&dir, &doc(90.0), "$", label, Some("sk-b")).unwrap();
        assert_eq!(m[0].used_percent, Some(0.0));
        assert_eq!(m[0].detail.as_deref(), Some("$90.00 of $90.00 left"));
        // Back to A at 50: the single-entry file now holds B's
        // fingerprint, so A reads as another swap — the adopted $100
        // high-water is gone for good. One entry = one owner.
        let (_, m) = parse_account_in(&dir, &doc(50.0), "$", label, Some("sk-a")).unwrap();
        assert_eq!(m[0].used_percent, Some(0.0));
        assert_eq!(entry()["b"].as_f64(), Some(50.0));
        let raw = std::fs::read_to_string(dir.join("credit_baselines.json")).unwrap();
        assert!(!raw.contains("sk-"), "baseline file holds a raw key: {raw}");
        let _ = std::fs::remove_dir_all(&dir);

        let dir2 = tmpdir("baseline-none");
        let (_, m) = parse_account_in(&dir2, &doc(100.0), "$", label, None).unwrap();
        assert_eq!(m[0].used_percent, Some(0.0));
        let (_, m) = parse_account_in(&dir2, &doc(50.0), "$", label, None).unwrap();
        assert_eq!(m[0].used_percent, Some(50.0));
        let raw = std::fs::read_to_string(dir2.join("credit_baselines.json")).unwrap();
        assert!(
            serde_json::from_str::<serde_json::Value>(&raw).unwrap()["stepfun"].is_number(),
            "no-identity baselines stay bare numbers: {raw}"
        );
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn missing_balance_is_an_error() {
        let dir = tmpdir("missing");
        assert!(
            parse_account_in(&dir, &json!({"object": "account", "type": "prepaid"}), "$", Some("Credits used"), None).is_err()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_metrics_is_a_text_estimate() {
        let (chip, metrics) = plan_metrics(Some(4.35));
        assert_eq!(chip.as_deref(), Some("Step Plan"));
        assert_eq!(metrics.len(), 1);
        let m = &metrics[0];
        assert_eq!(m.kind, "text");
        assert_eq!(m.label, "Plan Credits");
        // $4.35 × 7 ≈ 30M Credits.
        assert!(
            m.value.as_deref().is_some_and(|v| v.contains("≈30M Credits")),
            "value={:?}", m.value
        );
        // A finished scan with no identified plan rows says so — no
        // bar, and unknown/PAYG traffic isn't evidence of a quiet plan.
        let (_, metrics) = plan_metrics(Some(0.0));
        assert_eq!(
            metrics[0].value.as_deref(),
            Some("No identified Step Plan spend in local logs")
        );
        // Before the first spend scan: just "Estimating…".
        let (_, metrics) = plan_metrics(None);
        assert_eq!(metrics[0].value.as_deref(), Some("Estimating…"));
    }

    /// Step Code's auth.json only lends its key for platform_*
    /// profiles — a step_plan OAuth token can't call /v1/accounts.
    #[test]
    fn stepcode_key_only_for_platform_profiles() {
        let platform = r#"{"step": {"type": "api_key", "access": "sk-test-123",
            "refresh": "r", "expires": 0, "profile": "platform_oversea"}}"#;
        assert_eq!(stepcode_api_key(platform).as_deref(), Some("sk-test-123"));
        let cn = platform.replace("platform_oversea", "platform_cn");
        assert_eq!(stepcode_api_key(&cn).as_deref(), Some("sk-test-123"));
        // Step Plan profiles carry an OAuth token, not an API key.
        let plan = platform.replace("platform_oversea", "step_plan_oversea");
        assert_eq!(stepcode_api_key(&plan), None);
        let plan2 = platform.replace("platform_oversea", "step_plan");
        assert_eq!(stepcode_api_key(&plan2), None);
        // Missing step/access, empty access, garbled JSON → nothing.
        assert_eq!(stepcode_api_key(r#"{"other": {}}"#), None);
        assert_eq!(stepcode_api_key(r#"{"step": {"profile": "platform_cn"}}"#), None);
        assert_eq!(
            stepcode_api_key(r#"{"step": {"profile": "platform_cn", "access": "  "}}"#),
            None
        );
        assert_eq!(stepcode_api_key("not json"), None);
    }

    /// Auth.json candidates: agent-dir env first, then the docs'
    /// agent/auth.json, then the root auth.json installs actually use.
    #[test]
    fn stepcode_auth_candidates_order_env_then_docs_then_root() {
        let home = Path::new("/h");
        let agent = home.join(".stepcode").join("agent").join("auth.json");
        let root = home.join(".stepcode").join("auth.json");
        assert_eq!(stepcode_auth_candidates(None, home), vec![agent.clone(), root.clone()]);
        assert_eq!(
            stepcode_auth_candidates(Some("/opt/step"), home),
            vec![Path::new("/opt/step").join("auth.json"), agent.clone(), root.clone()]
        );
        // Empty/whitespace env counts as unset.
        assert_eq!(stepcode_auth_candidates(Some("  "), home), vec![agent, root]);
    }

    #[test]
    fn pick_outcome_uses_the_first_real_answer() {
        // A down/limited/rejecting host falls through to the next; any
        // real answer (2xx or a non-retryable status) wins immediately.
        assert_eq!(pick_outcome(&[Try::Status(503), Try::Ok]), Pick::Use(1));
        assert_eq!(pick_outcome(&[Try::Status(401), Try::Ok]), Pick::Use(1));
        assert_eq!(pick_outcome(&[Try::Transport, Try::Ok]), Pick::Use(1));
        assert_eq!(pick_outcome(&[Try::Status(403), Try::Status(404)]), Pick::Use(1));
        assert_eq!(pick_outcome(&[Try::Ok, Try::Status(503)]), Pick::Use(0));
        assert_eq!(pick_outcome(&[Try::Status(429), Try::Ok]), Pick::Use(1));
    }

    #[test]
    fn pick_outcome_prefers_a_non_auth_error() {
        // All hosts down: a 5xx/429/transport says more than another
        // region's 401. All-auth stays Rejected → the callers' None
        // path (plan probe / paste-a-key error).
        assert_eq!(
            pick_outcome(&[Try::Status(503), Try::Status(401)]),
            Pick::Fail(0)
        );
        assert_eq!(
            pick_outcome(&[Try::Status(401), Try::Transport]),
            Pick::Fail(1)
        );
        assert_eq!(
            pick_outcome(&[Try::Status(401), Try::Status(429), Try::Status(500)]),
            Pick::Fail(2)
        );
        assert_eq!(
            pick_outcome(&[Try::Status(401), Try::Status(401)]),
            Pick::Rejected
        );
        assert_eq!(
            pick_outcome(&[Try::Status(401), Try::Status(403)]),
            Pick::Rejected
        );
    }
}
