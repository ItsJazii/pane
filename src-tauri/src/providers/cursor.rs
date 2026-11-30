use super::{http, Metric, Snapshot};
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

const ID: &str = "cursor";
const NAME: &str = "Grok Build";

fn state_db_path() -> Option<PathBuf> {
    let appdata = std::env::var("APPDATA").ok()?;
    let p = PathBuf::from(appdata)
        .join("Cursor")
        .join("User")
        .join("globalStorage")
        .join("state.vscdb");
    p.exists().then_some(p)
}

fn read_pair(conn: &rusqlite::Connection) -> Result<(Option<String>, Option<String>), rusqlite::Error> {
    let get = |key: &str| -> Result<Option<String>, rusqlite::Error> {
        match conn.query_row("SELECT value FROM ItemTable WHERE key = ?1", [key], |r| {
            r.get::<_, String>(0)
        }) {
            Ok(v) => Ok(Some(v)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    };
    Ok((get("cursorAuth/accessToken")?, get("cursorAuth/refreshToken")?))
}

/// Cursor stores its session token in SQLite. Prefer a live read-only
/// open (WAL-safe, no temp file). A copy into `%TEMP%` is the last resort,
/// capped as it is written — a size pre-check would race the copy.
fn read_state_values() -> Result<(Option<String>, Option<String>), String> {
    let Some(db_path) = state_db_path() else {
        return Ok((None, None));
    };

    if let Ok(conn) = super::open_readonly_sqlite(&db_path) {
        if let Ok(pair) = read_pair(&conn) {
            return Ok(pair);
        }
    }

    let uri = format!(
        "file:{}?immutable=1",
        db_path.to_string_lossy().replace('\\', "/")
    );
    match rusqlite::Connection::open_with_flags(
        &uri,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
    )
    .and_then(|conn| read_pair(&conn))
    {
        Ok(pair) => Ok(pair),
        Err(e) => read_state_from_capped_copy(&db_path, e.to_string()),
    }
}

fn read_state_from_capped_copy(
    db_path: &std::path::Path,
    live_err: String,
) -> Result<(Option<String>, Option<String>), String> {
    let tmp = std::env::temp_dir().join(format!(
        "openusage-cursor-{}-{}.vscdb",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    match copy_capped(db_path, &tmp, super::MAX_TEMP_SQLITE_BYTES) {
        Ok(copied) if copied > super::MAX_TEMP_SQLITE_BYTES => Err(format!(
            "read state.vscdb: {live_err}; temp copy refused (file over {} bytes)",
            super::MAX_TEMP_SQLITE_BYTES
        )),
        Ok(_) => {
            let result = rusqlite::Connection::open_with_flags(
                &tmp,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .and_then(|conn| read_pair(&conn));
            let _ = std::fs::remove_file(&tmp);
            result.map_err(|e| format!("read state.vscdb copy: {e}"))
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(format!("read state.vscdb: {live_err}; copy: {e}"))
        }
    }
}

/// `std::fs::copy` with a hard byte ceiling: reads through `take(cap + 1)`
/// so a source that grows — or is swapped — after any size check still
/// cannot write past the cap. A copy that trips the cap is deleted and the
/// returned count (> cap) tells the caller to refuse it.
fn copy_capped(src: &std::path::Path, dst: &std::path::Path, cap: u64) -> std::io::Result<u64> {
    use std::io::Read as _;
    let mut reader = std::io::BufReader::new(std::fs::File::open(src)?).take(cap + 1);
    let mut writer = std::fs::File::create(dst)?;
    let copied = std::io::copy(&mut reader, &mut writer)?;
    if copied > cap {
        // Windows refuses to unlink an open handle.
        drop(writer);
        let _ = std::fs::remove_file(dst);
    }
    Ok(copied)
}

/// Values in ItemTable are sometimes stored as JSON strings ("\"abc\"").
/// Marker Grok Build desktop (Cursor 3.32+) puts in front of a sign-in
/// token it sealed at rest. Older builds store the bare JWT.
const SEALED_MARKER: &str = "cursor-safe-storage:";
const SEALED_V1: &str = "cursor-safe-storage:v1:";
const MAX_LOCAL_STATE_BYTES: u64 = 4 * 1024 * 1024;

fn local_state_path() -> Option<PathBuf> {
    let appdata = std::env::var("APPDATA").ok()?;
    Some(PathBuf::from(appdata).join("Cursor").join("Local State"))
}

/// Windows DPAPI unseal for the calling user. No UI, no entropy — the
/// same call Electron's safeStorage makes for the app's own master key.
fn dpapi_unprotect(sealed: &[u8]) -> Result<Vec<u8>, String> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: sealed.len() as u32,
        pbData: sealed.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|_| "Windows could not unlock the key".to_string())?;
        if output.pbData.is_null() {
            return Err("Windows returned no key".into());
        }
        let plain = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData as *mut core::ffi::c_void)));
        Ok(plain)
    }
}

/// The app's safeStorage master key: `os_crypt.encrypted_key` in
/// `Local State` is base64 of "DPAPI" + a DPAPI blob for this user.
fn safe_storage_key() -> Result<Vec<u8>, String> {
    use base64::Engine;
    let path = local_state_path().ok_or("APPDATA is not set")?;
    let raw = super::read_small_text(&path, MAX_LOCAL_STATE_BYTES, "Local State")?;
    let doc: Value = serde_json::from_str(&raw).map_err(|_| "Local State is not JSON".to_string())?;
    let b64 = doc
        .pointer("/os_crypt/encrypted_key")
        .and_then(Value::as_str)
        .ok_or("Local State has no key")?;
    let blob = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|_| "key is not base64".to_string())?;
    let sealed = blob.strip_prefix(b"DPAPI").ok_or("key is not DPAPI-sealed")?;
    let key = dpapi_unprotect(sealed)?;
    if key.len() != 32 {
        return Err("key has the wrong length".into());
    }
    Ok(key)
}

/// Open one safeStorage value: "v10" + 12-byte nonce + AES-256-GCM
/// ciphertext + 16-byte tag.
fn open_safe_storage(key: &[u8], blob: &[u8]) -> Result<String, String> {
    let body = blob.strip_prefix(b"v10").ok_or("unknown seal version")?;
    if body.len() < 12 + 16 {
        return Err("sealed value is too short".into());
    }
    let (nonce, rest) = body.split_at(12);
    let (ciphertext, tag) = rest.split_at(rest.len() - 16);
    let plain = super::droid::aes_gcm_decrypt(key, nonce, tag, ciphertext)?;
    String::from_utf8(plain).map_err(|_| "unsealed value is not text".to_string())
}

/// A stored sign-in value as the token it holds. Bare tokens (builds
/// before Grok Build sealed them) pass through untouched; sealed ones are
/// opened with the app's own key. Errors never carry token material.
fn unseal(stored: &str) -> Result<String, String> {
    if !stored.starts_with(SEALED_MARKER) {
        return Ok(stored.to_string());
    }
    use base64::Engine;
    let b64 = stored
        .strip_prefix(SEALED_V1)
        .ok_or("this Grok Build version seals its sign-in in a format Pane does not know yet")?;
    let blob = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|_| "sealed sign-in is not base64".to_string())?;
    open_safe_storage(&safe_storage_key()?, &blob)
}

/// The stored access/refresh pair, unquoted and unsealed. A sealed
/// access token that cannot be opened is an error (the card says so
/// instead of asking for a re-login that would not help); an unreadable
/// refresh token only costs the silent refresh.
fn read_login() -> Result<(Option<String>, Option<String>), String> {
    let (access_raw, refresh_raw) = read_state_values()?;
    let access = match access_raw.map(|t| unquote(&t)).filter(|t| !t.is_empty()) {
        Some(stored) => Some(unseal(&stored).map_err(|e| {
            format!("Grok Build's saved sign-in could not be unlocked ({e})")
        })?),
        None => None,
    };
    let refresh = refresh_raw
        .map(|t| unquote(&t))
        .filter(|t| !t.is_empty())
        .and_then(|stored| unseal(&stored).ok());
    Ok((access, refresh))
}

fn unquote(v: &str) -> String {
    v.trim().trim_matches('"').to_string()
}

fn jwt_sub(token: &str) -> Option<String> {
    use base64::Engine;
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    claims.get("sub").and_then(Value::as_str).map(str::to_string)
}

pub async fn snapshot() -> Snapshot {
    match fetch().await {
        Ok(s) => s,
        Err(e) => Snapshot::error(ID, NAME, e),
    }
}

/// One cached export, keyed by the account that fetched it — the cache
/// must never outlive its sign-in or cross accounts.
struct CachedExport {
    subject: String,
    fetched_ms: i64,
    csv: String,
}

/// The cached CSV only when it was fetched for `subject` (and, when
/// `fresh_after` is given, recently enough). A different account or a
/// sign-in that can no longer be read never sees the copy.
fn cached_export(
    cache: &std::sync::Mutex<Option<CachedExport>>,
    subject: &str,
    fresh_after: Option<i64>,
) -> Option<String> {
    let guard = cache.lock().ok()?;
    let c = guard.as_ref()?;
    (c.subject == subject && fresh_after.map_or(true, |since| c.fetched_ms > since))
        .then(|| c.csv.clone())
}

/// Serving any cache needs a readable *current* sign-in for the same
/// account — the identity check happens before the warm-cache short
/// circuit, and missing or unreadable identity fails closed instead of
/// serving another user's rows. The stale fallback only applies to that
/// same signed-in account after a failed refetch: stale spend still
/// beats a card that loses its rows on one bad fetch.
async fn fetch_usage_csv_for<Fut: std::future::Future<Output = Option<String>>>(
    stored: Option<String>,
    refreshed: Option<String>,
    cache: &std::sync::Mutex<Option<CachedExport>>,
    download: impl FnOnce(String) -> Fut,
) -> Option<String> {
    let stored = stored?;
    let sub = jwt_sub(&stored)?;
    let now = chrono::Utc::now().timestamp_millis();
    if let Some(csv) = cached_export(cache, &sub, Some(now - 300_000)) {
        return Some(csv);
    }
    // Prefer a token refreshed by fetch() this run — the stored one may
    // have expired since the app last wrote it — but only when it names
    // the same account the sign-in on disk does.
    let token = refreshed
        .filter(|t| jwt_sub(t).as_deref() == Some(sub.as_str()))
        .unwrap_or(stored);
    let user_id = sub.split('|').next_back().unwrap_or(&sub).to_string();
    let cookie = format!("WorkosCursorSessionToken={user_id}%3A%3A{token}");

    let Some(body) = download(cookie).await.filter(|s| !s.trim().is_empty()) else {
        return cached_export(cache, &sub, None);
    };
    if let Ok(mut c) = cache.lock() {
        *c = Some(CachedExport {
            subject: sub,
            fetched_ms: now,
            csv: body.clone(),
        });
    }
    Some(body)
}

/// GET the 31-day usage-events CSV. The export answers 200-with-empty
/// unless it's given an explicit range; strategy=tokens yields the
/// per-model token columns the spend parser prices (same query the
/// dashboard sends). Empty bodies are the caller's to handle.
async fn download_usage_csv(cookie: String) -> Option<String> {
    let end = chrono::Utc::now().timestamp_millis();
    let start = end - 31 * 24 * 3_600_000;
    let resp = http()
        .get(format!(
            "https://cursor.com/api/dashboard/export-usage-events-csv?startDate={start}&endDate={end}&strategy=tokens"
        ))
        .header("Cookie", &cookie)
        .header("Accept", "text/csv")
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        eprintln!("[pane] cursor csv: HTTP {}", resp.status());
        return None;
    }
    resp.text().await.ok()
}

/// The dashboard's usage-events CSV export — the raw material for the
/// card's spend tiles. Cached briefly so live usage shows up within
/// minutes like every other spend source (the 31-day export is only a
/// few KB); a failed refetch serves the last good copy for the same
/// signed-in account instead of blanking the spend rows.
pub async fn fetch_usage_csv() -> Option<String> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Option<CachedExport>>> =
        std::sync::OnceLock::new();
    let stored = read_login().ok()?.0;
    let refreshed = refreshed_token().lock().ok().and_then(|t| t.clone());
    fetch_usage_csv_for(
        stored,
        refreshed,
        CACHE.get_or_init(Default::default),
        download_usage_csv,
    )
    .await
}

/// OAuth client id Cursor's own dashboard uses for token refreshes
/// (research credit: robinebers/openusage's Cursor provider).
const CLIENT_ID: &str = "KbZUR41cY7W6zRSdpSUJ7I7mLYBKOCmB";

/// Access token refreshed via the OAuth endpoint this app run. Kept in
/// memory only — Cursor's own state.vscdb is never written to.
fn refreshed_token() -> &'static std::sync::Mutex<Option<String>> {
    static T: std::sync::OnceLock<std::sync::Mutex<Option<String>>> = std::sync::OnceLock::new();
    T.get_or_init(|| std::sync::Mutex::new(None))
}

/// Connect-RPC failure split by cause: `Transport` means the host never
/// answered (DNS/TLS/timeout) — callers use it to decide whether another
/// same-host RPC is worth attempting. `Other` covers non-2xx statuses
/// and body parse failures.
enum RpcError {
    Transport(String),
    Other(String),
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            RpcError::Transport(m) | RpcError::Other(m) => m,
        })
    }
}

impl From<RpcError> for String {
    fn from(e: RpcError) -> String {
        match e {
            RpcError::Transport(m) | RpcError::Other(m) => m,
        }
    }
}

/// Connect-RPC POST to Cursor's dashboard service. Returns Ok(None) on
/// 401/403 so the caller can refresh and retry.
async fn connect_post(method: &str, token: &str) -> Result<Option<Value>, RpcError> {
    let resp = http()
        .post(format!("https://api2.cursor.sh/aiserver.v1.DashboardService/{method}"))
        .bearer_auth(token)
        .header("Content-Type", "application/json")
        .header("Connect-Protocol-Version", "1")
        .body("{}")
        .send()
        .await
        .map_err(|e| RpcError::Transport(format!("{method}: {e}")))?;
    match resp.status().as_u16() {
        401 | 403 => Ok(None),
        s if !(200..300).contains(&(s as i32)) => {
            Err(RpcError::Other(format!("{method}: HTTP {s}")))
        }
        _ => resp
            .json::<Value>()
            .await
            .map(Some)
            .map_err(|e| RpcError::Other(format!("{method} parse: {e}"))),
    }
}

async fn refresh_access_token(refresh: &str) -> Option<String> {
    let resp = http()
        .post("https://api2.cursor.sh/oauth/token")
        .header("Content-Type", "application/json")
        .json(&serde_json::json!({
            "grant_type": "refresh_token",
            "client_id": CLIENT_ID,
            "refresh_token": refresh,
        }))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        eprintln!("[pane] cursor token refresh: HTTP {}", resp.status());
        return None;
    }
    let v: Value = resp.json().await.ok()?;
    let token = v.get("access_token")?.as_str()?.to_string();
    if let Ok(mut t) = refreshed_token().lock() {
        *t = Some(token.clone());
    }
    Some(token)
}

fn num(v: Option<&Value>) -> Option<f64> {
    v.and_then(|x| x.as_f64().or_else(|| x.as_str().and_then(|s| s.parse().ok())))
}

fn dollars(cents: f64) -> String {
    if cents >= 10_000.0 {
        format!("${:.0}", cents / 100.0)
    } else {
        format!("${:.2}", cents / 100.0)
    }
}

/// Promo / grant balance from `GetCreditGrantsBalance`. Live shape
/// (2026-08): `{hasCreditGrants, creditBalanceCents, totalCents,
/// usedCents}` with cents as strings or numbers. Returns None when
/// there is nothing to show — never a 0% bar for a missing pool.
fn credit_grants_metric(grants: &Value) -> Option<Metric> {
    let has = grants.get("hasCreditGrants").and_then(Value::as_bool);
    let total = num(grants.get("totalCents")).unwrap_or(0.0);
    let used = num(grants.get("usedCents")).unwrap_or(0.0);
    let remaining = num(grants.get("creditBalanceCents"))
        .unwrap_or_else(|| (total - used).max(0.0));
    // Explicit false wins even if leftover totals are still on the payload
    // (expired grant). A 100% bar from that would also trip Almost Out.
    if has == Some(false) {
        return None;
    }
    if total <= 0.0 && remaining <= 0.0 {
        if has == Some(true) {
            eprintln!(
                "[pane] cursor credit grants: hasCreditGrants but no totalCents/creditBalanceCents"
            );
        }
        return None;
    }
    if total > 0.0 {
        let pct = ((total - remaining) / total * 100.0).clamp(0.0, 100.0);
        Some(Metric::progress(
            "Credits",
            pct,
            Some(format!("{} left of {}", dollars(remaining), dollars(total))),
        ))
    } else {
        Some(Metric::text("Credits", dollars(remaining)))
    }
}

/// Cursor's sponsored / gifted bonus pool (`planUsage.bonusSpend`) — free
/// usage model providers cover beyond the plan, not money the user owes.
/// Shown as a text row (tucked behind Show more like other balances), not
/// a bar: the RPC never names the pool size, so the ceiling would have to
/// be derived from `totalPercentUsed` (`totalSpend / pct - includedSpend`)
/// — Cursor's percent fields have contradicted each other before (the
/// bucket-era 0% bug, `remainingBonus:false` against a 36% total), so the
/// derived number rides along as context when it's sane, never as a meter.
fn bonus_metric(plan_usage: &Value, total_pct: Option<f64>) -> Option<Metric> {
    let bonus_spend = num(plan_usage.get("bonusSpend")).filter(|v| *v > 0.0)?;
    let included = num(plan_usage.get("includedSpend")).unwrap_or(0.0);
    let bonus_pool = match (num(plan_usage.get("totalSpend")), total_pct) {
        (Some(spent), Some(pct)) if pct >= 1.0 && spent > 0.0 => {
            (spent / pct * 100.0 - included).max(0.0)
        }
        _ => 0.0,
    };
    Some(if bonus_pool >= bonus_spend && bonus_pool > 0.0 {
        Metric::text(
            "Bonus",
            format!("{} of {} used", dollars(bonus_spend), dollars(bonus_pool)),
        )
    } else {
        Metric::text("Bonus", format!("{} used", dollars(bonus_spend)))
    })
}

/// Grok Bot is Cursor's "Sand" product, with its own weekly allowance and
/// reset window. Pooled enterprise accounts and accounts without an
/// included allowance have no separate personal meter.
fn grok_bot_metric(usage: &Value) -> Option<Metric> {
    if usage.get("usesPooledEnterpriseAllowance").and_then(Value::as_bool) == Some(true)
        || usage.get("hasNonZeroIncludedLimit").and_then(Value::as_bool) == Some(false)
        || usage.get("includedLimitZero").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    let pct = num(usage.get("usagePercent")).filter(|p| *p >= 0.0)?;
    let resets_at = iso_ms(usage.get("nextResetTimestampUtc"));
    let start = iso_ms(usage.get("currentPeriodStart"));
    const WEEK_MS: i64 = 7 * 24 * 3_600_000;
    let period_ms = match (start, resets_at) {
        (Some(s), Some(r)) if r > s => r - s,
        _ => WEEK_MS,
    };
    Some(
        Metric::progress("Grok Bot", pct.clamp(0.0, 100.0), None)
            .with_reset(resets_at, Some(period_ms)),
    )
}

/// Separate RPC, separate failure domain: Grok Bot must never cost the
/// card its plan bars.
async fn fetch_grok_bot(token: &str) -> Option<Metric> {
    match connect_post("GetSandUsageStatus", token).await {
        Ok(Some(usage)) => grok_bot_metric(&usage),
        Ok(None) => None,
        Err(e) => {
            eprintln!("[pane] cursor grok bot: {e}");
            None
        }
    }
}

/// Summary-path snapshots come back whole: slot the Grok Bot bar right
/// after the "Other Models" bucket bar, or at the end without it.
fn push_grok_bot(snap: &mut Snapshot, metric: Metric) {
    let pos = snap
        .metrics
        .iter()
        .position(|m| m.label == "Other Models")
        .map(|i| i + 1)
        .unwrap_or(snap.metrics.len());
    snap.metrics.insert(pos, metric);
}

/// Optional bar: once the summary succeeded, wait briefly for the
/// in-flight fetch — never long enough to matter — and abort it when
/// it outlives the grace.
async fn attach_grok(s: &mut Snapshot, mut grok: tokio::task::JoinHandle<Option<Metric>>) {
    match tokio::time::timeout(Duration::from_secs(2), &mut grok).await {
        Ok(Ok(Some(m))) => push_grok_bot(s, m),
        Ok(_) => {}
        Err(_) => grok.abort(),
    }
}

/// Plan label from a `membershipType` code. Unified accounts report
/// `unified_<tier>` ("unified_ultra"); the tier is the plan.
fn membership_plan(code: &str) -> String {
    title_case(code.strip_prefix("unified_").unwrap_or(code))
}

fn title_case(s: &str) -> String {
    s.split_whitespace()
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

async fn fetch() -> Result<Snapshot, String> {
    let (access, refresh) = read_login()?;
    let Some(stored) = access else {
        return Ok(Snapshot::no_credentials(
            ID,
            NAME,
            "Grok Build sign-in not found. Open Grok Build and sign in.",
        ));
    };

    // Prefer a token we refreshed ourselves this run; the stored one may
    // be stale if Cursor hasn't been opened in a while.
    let mut token = refreshed_token()
        .lock()
        .ok()
        .and_then(|t| t.clone())
        .unwrap_or_else(|| stored.clone());

    // Current-generation usage: percent of the plan's included usage,
    // via the same dashboard RPCs Cursor's web dashboard calls.
    // A transient failure of the new API must not strand legacy-plan
    // users whose data lives behind the old endpoint — try that before
    // giving up. But on bucket-era accounts the old endpoint still
    // answers, with `numRequests: 0` and no cap: an "ok" card holding only
    // "Requests this cycle 0" would replace the real bars until the next
    // successful call (no last-good restore, since the status is ok). So
    // only a legacy answer with a real request quota counts; otherwise the
    // original error surfaces and the last-good cache keeps the bars.
    // Outdated only after the three-minute stale grace — one failed
    // refresh still looks like the previous card, unmarked.
    //
    // api2.cursor.sh is a different host from cursor.com, and on some
    // networks its TLS handshake times out for minutes while cursor.com
    // keeps answering. The dashboard's REST usage-summary carries the same
    // plan figures (what upstream OpenUsage reads for Enterprise), so it
    // is tried first: the card stays live rather than stale.
    let mut usage = match connect_post("GetCurrentPeriodUsage", &token).await {
        Ok(u) => u,
        Err(e) => {
            if !matches!(e, RpcError::Transport(_)) {
                // The host answered, so GetSandUsageStatus is still worth
                // a shot — but the optional bar must never delay the
                // summary→legacy fallback. Start it now, don't gate on
                // it: a 2 s grace once the summary lands, abort if the
                // summary itself fails.
                let grok = tokio::spawn({
                    let token = token.clone();
                    async move { fetch_grok_bot(&token).await }
                });
                match summary_fetch(&token).await {
                    Ok(mut s) => {
                        attach_grok(&mut s, grok).await;
                        return Ok(s);
                    }
                    Err(_) => grok.abort(),
                }
            } else if let Ok(s) = summary_fetch(&token).await {
                // Transport failure means api2.cursor.sh is unreachable —
                // GetSandUsageStatus rides the same host, so it is skipped.
                return Ok(s);
            }
            return match legacy_fetch(&token).await {
                Ok(s) => Ok(s),
                Err(_) => Err(e.into()),
            };
        }
    };
    if usage.is_none() {
        if let Some(fresh) = match &refresh {
            Some(r) => refresh_access_token(r).await,
            None => None,
        } {
            token = fresh;
            usage = connect_post("GetCurrentPeriodUsage", &token).await?;
        }
    }
    let Some(usage) = usage else {
        return Err("Grok Build session expired — open Grok Build once to refresh it".into());
    };

    let enabled = usage.get("enabled").and_then(Value::as_bool) != Some(false);
    let plan_usage = usage.get("planUsage").filter(|v| v.is_object());
    let limit = plan_usage.and_then(|p| num(p.get("limit")));
    let total_pct = plan_usage.and_then(|p| num(p.get("totalPercentUsed")));

    // Legacy request-quota accounts (and team/enterprise plans that hide
    // dollar pools) still answer the old REST endpoint. Use the effective
    // token — the stored one may be the stale token we just replaced.
    // usage-summary goes first: Enterprise/team accounts that hide
    // planUsage from the RPC still report percentages there.
    if !enabled || plan_usage.is_none() || (limit.is_none() && total_pct.is_none()) {
        // The optional Grok Bot RPC must never delay the summary→legacy
        // fallback: start it now, don't gate on it — a 2 s grace once
        // the summary lands, abort if the summary itself fails.
        let grok = tokio::spawn({
            let token = token.clone();
            async move { fetch_grok_bot(&token).await }
        });
        match summary_fetch(&token).await {
            Ok(mut s) => {
                attach_grok(&mut s, grok).await;
                return Ok(s);
            }
            Err(_) => grok.abort(),
        }
        return legacy_fetch(&token).await;
    }
    let plan_usage = plan_usage.unwrap();

    let plan_req = connect_post("GetPlanInfo", &token);
    let credits_req = connect_post("GetCreditGrantsBalance", &token);
    let (plan_info, credit_grants, grok) =
        tokio::join!(plan_req, credits_req, fetch_grok_bot(&token));

    let plan_doc = plan_info.ok().flatten();
    // `isMerged`: the account is unified under The X Subscription.
    let is_merged = plan_doc
        .as_ref()
        .and_then(|p| p.get("isMerged"))
        .and_then(Value::as_bool)
        == Some(true);
    let mut plan = plan_doc
        .as_ref()
        .and_then(|p| p.pointer("/planInfo/planName").or_else(|| p.get("planName")))
        .and_then(Value::as_str)
        .map(title_case)
        .filter(|p| !p.is_empty());
    // Some accounts answer GetPlanInfo without a name — the Stripe
    // membership endpoint still knows ("pro", "ultra", ...).
    if plan.is_none() {
        if let Some(sub) = jwt_sub(&token) {
            let user_id = sub.split('|').next_back().unwrap_or(&sub).to_string();
            let cookie = format!("WorkosCursorSessionToken={user_id}%3A%3A{token}");
            if let Ok(r) = http()
                .get("https://cursor.com/api/auth/stripe")
                .header("Cookie", &cookie)
                .send()
                .await
            {
                if r.status().is_success() {
                    if let Ok(v) = r.json::<Value>().await {
                        plan = v
                            .get("membershipType")
                            .and_then(Value::as_str)
                            .map(membership_plan)
                            .filter(|p| !p.is_empty());
                    }
                }
            }
        }
    }

    // Billing cycle bounds (epoch ms) drive the pace projection.
    let cycle_start = num(usage.get("billingCycleStart"));
    let cycle_end = num(usage.get("billingCycleEnd"));
    const MONTH_MS: i64 = 30 * 24 * 3_600_000;
    let (resets_at, period_ms) = match (cycle_start, cycle_end) {
        (Some(s), Some(e)) if e > s => (Some(e as i64), (e - s) as i64),
        (_, Some(e)) => (Some(e as i64), MONTH_MS),
        _ => (None, MONTH_MS),
    };

    if is_merged {
        let (balance, status) =
            tokio::join!(connect_post("GetComplatCreditBalance", &token), usage_status(&token));
        let metrics = unified_metrics(
            plan_usage,
            cycle_start.zip(cycle_end),
            balance.ok().flatten().as_ref(),
            status.as_ref(),
        );
        if metrics.is_empty() {
            return Err("Grok Build reported no usage for this unified account".into());
        }
        return Ok(Snapshot::ok(ID, NAME, plan, metrics));
    }

    let mut metrics = Vec::new();

    // Unexpired credit grants — money that gets burned before the plan
    // pool does. Cursor reports the pool size (`totalCents`) so this is
    // a real used/total bar like Codex Extra credits, not a high-water
    // guess. Cents often arrive as strings; `num()` accepts both.
    match credit_grants {
        Ok(Some(grants)) => {
            if let Some(row) = credit_grants_metric(&grants) {
                metrics.push(row);
            }
        }
        Ok(None) => {}
        Err(e) => eprintln!("[pane] cursor credit grants: {e}"),
    }

    let spend_limit = usage.get("spendLimitUsage").filter(|v| v.is_object());
    let spend_type = spend_limit
        .and_then(|s| s.get("limitType").and_then(Value::as_str))
        .map(str::to_lowercase);
    let pooled_limit = spend_limit.and_then(|s| num(s.get("pooledLimit"))).unwrap_or(0.0);
    let is_team = plan.as_deref().map(|p| p.eq_ignore_ascii_case("team")) == Some(true)
        || spend_type.as_deref() == Some("team")
        || pooled_limit > 0.0;

    // Spend is only KNOWN when Cursor actually reports it: totalSpend,
    // else limit-remaining when BOTH exist. Defaulting a missing
    // `remaining` to 0 made used == limit — a 100% bar, "Limit reached",
    // and run-out notifications for an account whose planUsage carries
    // only the limit (Devin's find on the untestable pre-bucket path).
    let used_cents_opt = num(plan_usage.get("totalSpend")).or_else(|| {
        match (limit, num(plan_usage.get("remaining"))) {
            (Some(l), Some(r)) => Some((l - r).max(0.0)),
            _ => None,
        }
    });
    let used_cents = used_cents_opt.unwrap_or(0.0);

    // The per-bucket bars mirror Cursor's own Plan & Usage page — "Cursor
    // Models" (the auto bucket: Composer, Cursor Grok, …) and "Other
    // Models" — and render for EVERY account shape that reports them,
    // team included (they always did; a restructure briefly scoped them
    // to non-team accounts and Devin caught the regression).
    let auto_pct = num(plan_usage.get("autoPercentUsed"));
    let api_pct = num(plan_usage.get("apiPercentUsed"));
    if let Some(auto) = auto_pct {
        metrics.push(
            Metric::progress("First-party Models", auto.clamp(0.0, 100.0), None)
                .with_reset(resets_at, Some(period_ms)),
        );
    }
    if let Some(api) = api_pct {
        metrics.push(
            Metric::progress("Other Models", api.clamp(0.0, 100.0), None)
                .with_reset(resets_at, Some(period_ms)),
        );
    }

    if let Some(m) = grok {
        metrics.push(m);
    }

    if let Some(row) = bonus_metric(plan_usage, total_pct) {
        metrics.push(row);
    }

    if is_team {
        // Team-shaped accounts sometimes omit the plan limit (or report
        // zero, which would divide to NaN); the legacy request endpoint
        // is what still describes them (same fallback upstream uses).
        let limit_cents = match limit {
            Some(l) if l > 0.0 => l,
            _ => return legacy_fetch(&token).await,
        };
        metrics.push(
            Metric::progress(
                "Total usage",
                (used_cents / limit_cents * 100.0).clamp(0.0, 100.0),
                Some(format!("{} / {} this cycle", dollars(used_cents), dollars(limit_cents))),
            )
            .with_reset(resets_at, Some(period_ms)),
        );
    } else if auto_pct.is_some() || api_pct.is_some() {
        // Bucket-era personal plans: Cursor's page shows the two bars and
        // NO total bar. There is no honest total percent here: the $20
        // "limit" is only the Other-Models/API floor, totalPercentUsed
        // measures against included+bonus pools (~$345 live), and the
        // API's own displayMessage does spend/$20 math — three Cursor
        // numbers that all contradict the dashboard. Dollars spent stay
        // visible as a text row; only the misleading percent is gone.
        // The cycle reset stays visible on the bars above; the text row's
        // with_reset rides along for local-API consumers only.
        if let Some(u) = used_cents_opt {
            metrics.push(
                Metric::text("Total usage", format!("{} this cycle", dollars(u)))
                    .with_reset(resets_at, Some(period_ms)),
            );
        }
    } else {
        // Pre-bucket accounts: the classic included-pool bar — computed
        // spend/limit so the bar always matches its own caption, but ONLY
        // when spend is actually reported; otherwise fall back to the
        // API's own percent rather than fabricating one.
        let pct = match (used_cents_opt, limit) {
            (Some(u), Some(l)) if l > 0.0 => u / l * 100.0,
            _ => total_pct.unwrap_or(0.0),
        };
        let detail = match (used_cents_opt, limit) {
            (Some(u), Some(l)) => Some(format!("{} of {} included", dollars(u), dollars(l))),
            _ => None,
        };
        metrics.push(
            Metric::progress("Total usage", pct.clamp(0.0, 100.0), detail)
                .with_reset(resets_at, Some(period_ms)),
        );
    }

    if let Some(s) = spend_limit {
        let od_limit = num(s.get("individualLimit")).or(num(s.get("pooledLimit"))).unwrap_or(0.0);
        let od_remaining =
            num(s.get("individualRemaining")).or(num(s.get("pooledRemaining"))).unwrap_or(0.0);
        let od_spent = [
            num(s.get("individualUsed")),
            num(s.get("pooledUsed")),
            num(s.get("totalSpend")),
        ]
        .into_iter()
        .flatten()
        .find(|v| *v > 0.0)
        .unwrap_or_else(|| (od_limit - od_remaining).max(0.0));
        if od_limit > 0.0 {
            metrics.push(Metric::progress(
                "On-demand",
                (od_spent / od_limit * 100.0).clamp(0.0, 100.0),
                Some(format!("{} / {}", dollars(od_spent), dollars(od_limit))),
            ));
        } else if od_spent > 0.0 {
            metrics.push(Metric::text("On-demand", dollars(od_spent)));
        }
    }

    Ok(Snapshot::ok(ID, NAME, plan, metrics))
}

/// Cursor's web session cookie is "<user_id>::<jwt>"; the user id is the
/// part of the JWT `sub` claim after the "auth0|" prefix.
/// The dashboard's Additional usage card for a unified account — this
/// month's spend past the weekly pool and its limit. Optional: any
/// failure just leaves the row off.
async fn usage_status(token: &str) -> Option<Value> {
    let (_, cookie) = session_cookie(token)?;
    let resp = http()
        .get("https://cursor.com/api/dashboard/v2/usage-status?scope=user")
        .header("Cookie", &cookie)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<Value>().await.ok()
}

/// Rows for an account unified under The X Subscription (Cursor, X and
/// Grok merged — `GetPlanInfo.isMerged`). It has one weekly included
/// pool instead of the two monthly ones, prepaid credits instead of
/// grants, and "additional usage" instead of on-demand; Grok Bot draws
/// from the same pool, so it has no row of its own. Shapes and rules
/// follow upstream OpenUsage (robinebers/openusage#1693).
///
/// - **Weekly**: `planUsage.totalPercentUsed`, in the cycle the usage
///   call reports (the weekly window on these accounts).
/// - **Credits**: `GetComplatCreditBalance.usdRemainingCents`, when any
///   is left (Connect JSON omits a zero balance).
/// - **On-demand**: `usage-status.monthlyUsage` — against `limitCents`
///   when there is one, the bare amount when there is none; off when
///   the vendor says so or the limit is $0.
fn unified_metrics(
    plan_usage: &Value,
    cycle: Option<(f64, f64)>,
    credit_balance: Option<&Value>,
    usage_status: Option<&Value>,
) -> Vec<Metric> {
    const WEEK_MS: i64 = 7 * 24 * 3_600_000;
    let mut metrics = Vec::new();
    if let Some(used) = num(plan_usage.get("totalPercentUsed"))
        .or_else(|| num(plan_usage.get("autoPercentUsed")))
    {
        let (resets_at, period_ms) = match cycle {
            Some((s, e)) if e > s => (Some(e as i64), (e - s) as i64),
            Some((_, e)) => (Some(e as i64), WEEK_MS),
            None => (None, WEEK_MS),
        };
        metrics.push(
            Metric::progress("Weekly", used.clamp(0.0, 100.0), None)
                .with_reset(resets_at, Some(period_ms)),
        );
    }
    if let Some(left) = credit_balance
        .and_then(|b| num(b.get("usdRemainingCents")))
        .filter(|c| *c > 0.0)
    {
        metrics.push(Metric::text("Credits", dollars(left)));
    }
    let monthly = usage_status
        .filter(|s| s.get("availability").and_then(Value::as_str).unwrap_or("available") == "available")
        .and_then(|s| s.get("monthlyUsage"))
        .filter(|m| m.get("additionalUsageOff").and_then(Value::as_bool) != Some(true));
    if let Some(m) = monthly {
        let used = num(m.get("usedCents")).unwrap_or(0.0).max(0.0);
        match num(m.get("limitCents")) {
            Some(limit) if limit > 0.0 => {
                let resets_at = iso_ms(m.get("resetsAt"));
                let period_ms = match (iso_ms(m.get("periodStart")), resets_at) {
                    (Some(s), Some(r)) if r > s => r - s,
                    _ => 30 * 24 * 3_600_000,
                };
                metrics.push(
                    Metric::progress(
                        "On-demand",
                        (used / limit * 100.0).clamp(0.0, 100.0),
                        Some(format!("{} / {}", dollars(used), dollars(limit))),
                    )
                    .with_reset(resets_at, Some(period_ms)),
                );
            }
            // A $0 limit is the vendor's "off".
            Some(_) => {}
            None if used > 0.0 => metrics.push(Metric::text("On-demand", dollars(used))),
            None => {}
        }
    }
    metrics
}

fn session_cookie(token: &str) -> Option<(String, String)> {
    let sub = jwt_sub(token)?;
    let user_id = sub.split('|').next_back().unwrap_or(&sub).to_string();
    let cookie = format!("WorkosCursorSessionToken={user_id}%3A%3A{token}");
    Some((user_id, cookie))
}

fn iso_ms(v: Option<&Value>) -> Option<i64> {
    let s = v?.as_str()?;
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.timestamp_millis())
}

/// The dashboard's REST usage report ΓÇö the plan figures the Connect RPC
/// carries, served from cursor.com instead of api2.cursor.sh. Live shape
/// (Ultra, 2026-09): `individualUsage.plan.{used,limit,remaining,
/// autoPercentUsed,apiPercentUsed,totalPercentUsed}`,
/// `individualUsage.onDemand.{enabled,used,limit,remaining}`,
/// `membershipType`, `limitType`, ISO `billingCycleStart/End`. Enterprise
/// accounts add `teamUsage.{pooled,onDemand}`. Credits and bonus rows live
/// only behind the RPC, so this card is the plan bars alone.
async fn summary_fetch(token: &str) -> Result<Snapshot, String> {
    let (_, cookie) = session_cookie(token).ok_or("could not decode Grok Build session token")?;
    let resp = http()
        .get("https://cursor.com/api/usage-summary")
        .header("Cookie", &cookie)
        .send()
        .await
        .map_err(|e| format!("usage-summary request: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("usage-summary: HTTP {}", resp.status()));
    }
    let doc: Value = resp
        .json()
        .await
        .map_err(|e| format!("usage-summary parse: {e}"))?;
    summary_snapshot(&doc).ok_or_else(|| "usage-summary had no plan figures".into())
}

fn summary_snapshot(doc: &Value) -> Option<Snapshot> {
    // A unified account's weekly pool is not in this report (its plan
    // block is the monthly dollar budget). Building the legacy rows from
    // it would show pools the account does not have — no card from here;
    // the RPC error surfaces and the last good card stays.
    if doc
        .get("membershipType")
        .and_then(Value::as_str)
        .is_some_and(|m| m.starts_with("unified_"))
    {
        return None;
    }
    let individual = doc.get("individualUsage").filter(|v| v.is_object());
    let team = doc.get("teamUsage").filter(|v| v.is_object());
    // A disabled individual plan is "no personal meter", not "no card".
    // Enterprise reports that placeholder next to a real team pool.
    let plan_usage = individual
        .and_then(|i| i.get("plan"))
        .filter(|v| v.is_object())
        .filter(|p| p.get("enabled").and_then(Value::as_bool) != Some(false));

    const MONTH_MS: i64 = 30 * 24 * 3_600_000;
    let cycle_start = iso_ms(doc.get("billingCycleStart"));
    let cycle_end = iso_ms(doc.get("billingCycleEnd"));
    let (resets_at, period_ms) = match (cycle_start, cycle_end) {
        (Some(s), Some(e)) if e > s => (Some(e), e - s),
        (_, Some(e)) => (Some(e), MONTH_MS),
        _ => (None, MONTH_MS),
    };

    let plan = doc
        .get("membershipType")
        .and_then(Value::as_str)
        .map(membership_plan)
        .filter(|p| !p.is_empty());
    let limit_type = doc
        .get("limitType")
        .and_then(Value::as_str)
        .map(str::to_lowercase);
    let is_team = limit_type.as_deref() == Some("team")
        || plan.as_deref().map(|p| p.eq_ignore_ascii_case("team")) == Some(true);

    let auto_pct = plan_usage.and_then(|p| num(p.get("autoPercentUsed")));
    let api_pct = plan_usage.and_then(|p| num(p.get("apiPercentUsed")));
    let total_pct = plan_usage.and_then(|p| num(p.get("totalPercentUsed")));
    let limit = plan_usage
        .and_then(|p| num(p.get("limit")))
        .filter(|l| *l > 0.0);
    let used_cents_opt = plan_usage.and_then(|p| {
        num(p.get("used")).or_else(|| match (limit, num(p.get("remaining"))) {
            (Some(l), Some(r)) => Some((l - r).max(0.0)),
            _ => None,
        })
    });

    let mut metrics = Vec::new();
    if let Some(auto) = auto_pct {
        metrics.push(
            Metric::progress("First-party Models", auto.clamp(0.0, 100.0), None)
                .with_reset(resets_at, Some(period_ms)),
        );
    }
    if let Some(api) = api_pct {
        metrics.push(
            Metric::progress("Other Models", api.clamp(0.0, 100.0), None)
                .with_reset(resets_at, Some(period_ms)),
        );
    }

    // Same total-row rules as the RPC path: team accounts get the dollar
    // pool bar (individual, else pooled), bucket-era personal plans a text
    // row (Cursor's page shows no total bar), pre-bucket plans the classic
    // included-pool bar.
    let pooled = team
        .and_then(|t| t.get("pooled"))
        .filter(|v| v.is_object())
        .filter(|p| p.get("enabled").and_then(Value::as_bool) != Some(false));
    let pooled_limit = pooled
        .and_then(|p| num(p.get("limit")))
        .filter(|l| *l > 0.0);
    if is_team || pooled_limit.is_some() {
        // No individual limit and no pooled cap is the live Enterprise
        // shape: keep Cursor Models / Other Models / On-demand and skip
        // the Total usage dollar bar instead of discarding the card.
        let dollar_pool = match (used_cents_opt, limit) {
            (Some(u), Some(l)) => Some((u, l)),
            _ => match (pooled_limit, pooled) {
                (Some(l), Some(p)) => {
                    let used = num(p.get("used"))
                        .filter(|u| *u > 0.0)
                        .or_else(|| num(p.get("remaining")).map(|r| (l - r).max(0.0)))
                        .unwrap_or(0.0);
                    Some((used, l))
                }
                _ => None,
            },
        };
        if let Some((used, cap)) = dollar_pool {
            metrics.push(
                Metric::progress(
                    "Total usage",
                    (used / cap * 100.0).clamp(0.0, 100.0),
                    Some(format!("{} / {} this cycle", dollars(used), dollars(cap))),
                )
                .with_reset(resets_at, Some(period_ms)),
            );
        }
    } else if auto_pct.is_some() || api_pct.is_some() {
        if let Some(u) = used_cents_opt {
            metrics.push(
                Metric::text("Total usage", format!("{} this cycle", dollars(u)))
                    .with_reset(resets_at, Some(period_ms)),
            );
        }
    } else {
        let pct = match (used_cents_opt, limit) {
            (Some(u), Some(l)) => u / l * 100.0,
            _ => total_pct?,
        };
        let detail = match (used_cents_opt, limit) {
            (Some(u), Some(l)) => Some(format!("{} of {} included", dollars(u), dollars(l))),
            _ => None,
        };
        metrics.push(
            Metric::progress("Total usage", pct.clamp(0.0, 100.0), detail)
                .with_reset(resets_at, Some(period_ms)),
        );
    }

    // The headline On-demand card is user-scoped; the team aggregate only
    // when Cursor omits the individual bucket (placeholder buckets come
    // with `enabled: false` or no limit and must not block the fallback).
    let od = [individual, team]
        .into_iter()
        .flatten()
        .filter_map(|scope| scope.get("onDemand").filter(|v| v.is_object()))
        .find(|b| {
            b.get("enabled").and_then(Value::as_bool) != Some(false)
                && (num(b.get("limit")).is_some_and(|l| l > 0.0)
                    || num(b.get("used")).is_some_and(|u| u > 0.0))
        });
    if let Some(b) = od {
        let od_limit = num(b.get("limit")).unwrap_or(0.0);
        let od_spent = num(b.get("used"))
            .filter(|u| *u > 0.0)
            .or_else(|| num(b.get("remaining")).map(|r| (od_limit - r).max(0.0)))
            .unwrap_or(0.0);
        if od_limit > 0.0 {
            metrics.push(Metric::progress(
                "On-demand",
                (od_spent / od_limit * 100.0).clamp(0.0, 100.0),
                Some(format!("{} / {}", dollars(od_spent), dollars(od_limit))),
            ));
        } else if od_spent > 0.0 {
            metrics.push(Metric::text("On-demand", dollars(od_spent)));
        }
    }

    if metrics.iter().all(|m| m.kind != "progress") {
        return None;
    }
    Some(Snapshot::ok(ID, NAME, plan, metrics))
}

/// Pre-2025 request-quota accounts: the old REST endpoint with the web
/// session cookie, counting requests instead of dollars.
async fn legacy_fetch(token: &str) -> Result<Snapshot, String> {
    let (user_id, cookie) = session_cookie(token).ok_or("could not decode Grok Build session token")?;

    let usage_req = http()
        .get(format!("https://cursor.com/api/usage?user={user_id}"))
        .header("Cookie", &cookie)
        .send();
    let plan_req = http()
        .get("https://cursor.com/api/auth/stripe")
        .header("Cookie", &cookie)
        .send();
    let (usage_resp, plan_resp) = tokio::join!(usage_req, plan_req);

    let usage_resp = usage_resp.map_err(|e| format!("usage request: {e}"))?;
    if usage_resp.status().as_u16() == 401 || usage_resp.status().as_u16() == 403 {
        return Err("Grok Build session expired — open Grok Build once to refresh it".into());
    }
    if !usage_resp.status().is_success() {
        return Err(format!("usage endpoint: HTTP {}", usage_resp.status()));
    }
    let usage: Value = usage_resp.json().await.map_err(|e| format!("usage parse: {e}"))?;

    let mut plan: Option<String> = None;
    if let Ok(r) = plan_resp {
        if r.status().is_success() {
            if let Ok(v) = r.json::<Value>().await {
                plan = v
                    .get("membershipType")
                    .and_then(Value::as_str)
                    .map(membership_plan);
            }
        }
    }

    legacy_snapshot(&usage, plan)
}

/// A request cap, or a non-zero count. Capless `numRequests: 0` is the
/// empty answer bucket-era accounts get from the old endpoint — not a card.
fn legacy_snapshot(usage: &Value, plan: Option<String>) -> Result<Snapshot, String> {
    let mut metrics = Vec::new();
    if let Some(gpt4) = usage.get("gpt-4") {
        let used = gpt4.get("numRequests").and_then(Value::as_f64).unwrap_or(0.0);
        match gpt4.get("maxRequestUsage").and_then(Value::as_f64) {
            Some(max) if max > 0.0 => {
                metrics.push(Metric::progress(
                    "Requests",
                    used / max * 100.0,
                    Some(format!("{used:.0} / {max:.0} this cycle")),
                ));
            }
            _ if used > 0.0 => {
                metrics.push(Metric::text("Requests this cycle", format!("{used:.0}")));
            }
            _ => {}
        }
    }
    if metrics.is_empty() {
        return Err("usage response had no recognizable data".into());
    }
    Ok(Snapshot::ok(ID, NAME, plan, metrics))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn credit_grants_string_cents_become_a_bar() {
        let grants = json!({
            "hasCreditGrants": true,
            "creditBalanceCents": "228",
            "totalCents": "2500",
            "usedCents": "2272"
        });
        let m = credit_grants_metric(&grants).expect("row");
        assert_eq!(m.kind, "progress");
        assert_eq!(m.label, "Credits");
        assert!((m.used_percent.unwrap() - 90.88).abs() < 0.02);
        assert_eq!(m.detail.as_deref(), Some("$2.28 left of $25.00"));
    }

    #[test]
    fn credit_grants_numeric_cents_also_parse() {
        let grants = json!({
            "hasCreditGrants": true,
            "totalCents": 20000,
            "usedCents": 0,
            "creditBalanceCents": 20000
        });
        let m = credit_grants_metric(&grants).expect("row");
        assert_eq!(m.used_percent, Some(0.0));
        assert_eq!(m.detail.as_deref(), Some("$200 left of $200"));
    }

    #[test]
    fn summary_ultra_shape_builds_the_bucket_card() {
        // Live 2026-09 Ultra response, identifiers omitted.
        let doc = json!({
            "billingCycleStart": "2026-08-20T15:30:39.000Z",
            "billingCycleEnd": "2026-09-20T15:30:39.000Z",
            "membershipType": "ultra",
            "limitType": "user",
            "individualUsage": {
                "plan": {
                    "enabled": true, "used": 33090, "limit": 40000, "remaining": 6910,
                    "autoPercentUsed": 3.497, "apiPercentUsed": 45.196, "totalPercentUsed": 9.454
                },
                "onDemand": { "enabled": false, "used": 0, "limit": null, "remaining": null }
            },
            "teamUsage": {}
        });
        let snap = summary_snapshot(&doc).expect("card");
        assert_eq!(snap.plan.as_deref(), Some("Ultra"));
        let labels: Vec<_> = snap
            .metrics
            .iter()
            .map(|m| (m.kind.as_str(), m.label.as_str()))
            .collect();
        assert_eq!(
            labels,
            [
                ("progress", "First-party Models"),
                ("progress", "Other Models"),
                ("text", "Total usage")
            ]
        );
        assert_eq!(snap.metrics[2].value.as_deref(), Some("$331 this cycle"));
        assert_eq!(snap.metrics[0].resets_at, Some(1789918239000));
        assert_eq!(snap.metrics[0].period_ms, Some(31 * 24 * 3_600_000));
    }

    #[test]
    fn summary_team_pool_and_individual_on_demand() {
        let doc = json!({
            "membershipType": "enterprise",
            "limitType": "team",
            "individualUsage": {
                "plan": { "autoPercentUsed": 10.0, "apiPercentUsed": 20.0 },
                "onDemand": { "enabled": true, "used": 1500, "limit": 5000, "remaining": 3500 }
            },
            "teamUsage": {
                "pooled": { "enabled": true, "used": 0, "limit": 200000, "remaining": 150000 },
                "onDemand": { "enabled": true, "used": 99999, "limit": 1000000 }
            }
        });
        let snap = summary_snapshot(&doc).expect("card");
        let total = snap
            .metrics
            .iter()
            .find(|m| m.label == "Total usage")
            .expect("pool bar");
        assert_eq!(total.kind, "progress");
        assert_eq!(total.detail.as_deref(), Some("$500 / $2000 this cycle"));
        assert_eq!(total.used_percent, Some(25.0));
        let od = snap
            .metrics
            .iter()
            .find(|m| m.label == "On-demand")
            .expect("on-demand");
        assert_eq!(od.detail.as_deref(), Some("$15.00 / $50.00"));
    }

    #[test]
    fn summary_team_without_pool_keeps_percentages() {
        // Live Enterprise shape from upstream research: limitType=team,
        // Auto/API percents + individual on-demand, no pooled cap.
        let doc = json!({
            "membershipType": "enterprise",
            "limitType": "team",
            "individualUsage": {
                "plan": { "autoPercentUsed": 10.0, "apiPercentUsed": 20.0 },
                "onDemand": { "enabled": true, "used": 1500, "limit": 5000, "remaining": 3500 }
            },
            "teamUsage": {}
        });
        let snap = summary_snapshot(&doc).expect("card");
        let labels: Vec<_> = snap
            .metrics
            .iter()
            .map(|m| (m.kind.as_str(), m.label.as_str()))
            .collect();
        assert_eq!(
            labels,
            [
                ("progress", "First-party Models"),
                ("progress", "Other Models"),
                ("progress", "On-demand")
            ]
        );
    }

    #[test]
    fn summary_without_figures_is_no_card() {
        assert!(summary_snapshot(&json!({})).is_none());
        assert!(
            summary_snapshot(&json!({ "individualUsage": { "plan": { "enabled": false } } }))
                .is_none()
        );
        // Only a spend figure, no percentages or limit — nothing to draw a bar from.
        assert!(
            summary_snapshot(&json!({ "individualUsage": { "plan": { "used": 12 } } })).is_none()
        );
    }

    #[test]
    fn summary_disabled_individual_plan_still_uses_team() {
        let doc = json!({
            "membershipType": "enterprise",
            "limitType": "team",
            "individualUsage": {
                "plan": { "enabled": false, "autoPercentUsed": 10.0 }
            },
            "teamUsage": {
                "pooled": { "enabled": true, "used": 50000, "limit": 200000, "remaining": 150000 }
            }
        });
        let snap = summary_snapshot(&doc).expect("team card");
        let total = snap
            .metrics
            .iter()
            .find(|m| m.label == "Total usage")
            .expect("pool bar");
        assert_eq!(total.kind, "progress");
        assert_eq!(total.detail.as_deref(), Some("$500 / $2000 this cycle"));
        assert!(snap.metrics.iter().all(|m| m.label != "First-party Models"));
    }

    #[test]
    fn summary_disabled_team_pool_is_not_a_card() {
        let doc = json!({
            "membershipType": "enterprise",
            "limitType": "team",
            "individualUsage": {
                "plan": { "enabled": false }
            },
            "teamUsage": {
                "pooled": {
                    "enabled": false, "used": 50000, "limit": 200000, "remaining": 150000
                }
            }
        });
        assert!(summary_snapshot(&doc).is_none());
    }

    #[test]
    fn legacy_zero_requests_without_cap_is_not_a_real_quota() {
        let noise = json!({ "gpt-4": { "numRequests": 0, "maxRequestUsage": null } });
        assert!(legacy_snapshot(&noise, None).is_err());
        let counted = json!({ "gpt-4": { "numRequests": 37 } });
        let snap = legacy_snapshot(&counted, None).expect("count");
        assert_eq!(snap.metrics[0].kind, "text");
        assert_eq!(snap.metrics[0].value.as_deref(), Some("37"));
        let capped = json!({ "gpt-4": { "numRequests": 60, "maxRequestUsage": 500 } });
        let snap = legacy_snapshot(&capped, None).expect("cap");
        assert_eq!(snap.metrics[0].kind, "progress");
        assert_eq!(snap.metrics[0].detail.as_deref(), Some("60 / 500 this cycle"));
        assert!(legacy_snapshot(&json!({}), None).is_err());
    }

    #[test]
    fn credit_grants_absent_or_empty_hide() {
        assert!(credit_grants_metric(&json!({"hasCreditGrants": false})).is_none());
        assert!(credit_grants_metric(&json!({})).is_none());
        assert!(credit_grants_metric(&json!({"hasCreditGrants": true})).is_none());
    }

    #[test]
    fn credit_grants_false_hides_even_with_leftover_totals() {
        let grants = json!({
            "hasCreditGrants": false,
            "totalCents": "2500",
            "usedCents": "2500",
            "creditBalanceCents": "0"
        });
        assert!(credit_grants_metric(&grants).is_none());
        let leftover = json!({
            "hasCreditGrants": false,
            "totalCents": 20000,
            "creditBalanceCents": 228
        });
        assert!(credit_grants_metric(&leftover).is_none());
    }

    #[test]
    fn credit_grants_balance_only_is_text() {
        let grants = json!({
            "hasCreditGrants": true,
            "creditBalanceCents": "1500"
        });
        let m = credit_grants_metric(&grants).expect("row");
        assert_eq!(m.kind, "text");
        assert_eq!(m.value.as_deref(), Some("$15.00"));
    }

    #[test]
    fn bonus_is_a_text_row_with_pool_context() {
        // Live 2026-08 shape: $122.51 spent, 35.51% of included+bonus,
        // $20 included, $102.51 bonus spend → bonus pool ≈ $325.
        let plan = json!({
            "totalSpend": 12251,
            "includedSpend": 2000,
            "bonusSpend": 10251,
        });
        let m = bonus_metric(&plan, Some(35.51014492753623)).expect("row");
        assert_eq!(m.kind, "text");
        assert_eq!(m.label, "Bonus");
        // dollars() rounds ≥$100 to whole dollars: 10251¢ → $103, pool $325.
        assert_eq!(m.value.as_deref(), Some("$103 of $325 used"));
    }

    #[test]
    fn bonus_tiny_percent_drops_the_derived_pool() {
        let plan = json!({ "bonusSpend": 500, "totalSpend": 500, "includedSpend": 0 });
        let m = bonus_metric(&plan, Some(0.2)).expect("row");
        assert_eq!(m.kind, "text");
        assert_eq!(m.value.as_deref(), Some("$5.00 used"));
    }

    #[test]
    fn bonus_zero_hides() {
        assert!(bonus_metric(&json!({"bonusSpend": 0}), Some(10.0)).is_none());
        assert!(bonus_metric(&json!({}), Some(10.0)).is_none());
    }

    #[test]
    fn capped_copy_stops_at_the_cap_and_cleans_up() {
        let pid = std::process::id();
        let src = std::env::temp_dir().join(format!("pane-cursor-cap-src-{pid}.bin"));
        let dst = std::env::temp_dir().join(format!("pane-cursor-cap-dst-{pid}.bin"));
        std::fs::write(&src, vec![7u8; 4096]).unwrap();

        // Over the cap: the reader stops at cap + 1 and the partial copy
        // is deleted.
        let copied = copy_capped(&src, &dst, 1024).unwrap();
        assert_eq!(copied, 1025);
        assert!(!dst.exists(), "over-cap temp copy must be removed");

        // Under the cap: a byte-exact copy.
        let copied = copy_capped(&src, &dst, 8192).unwrap();
        assert_eq!(copied, 4096);
        assert_eq!(std::fs::read(&dst).unwrap(), vec![7u8; 4096]);

        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&dst);
    }

    #[test]
    fn temp_copy_fallback_reads_a_real_state_db() {
        let src = std::env::temp_dir().join(format!(
            "pane-cursor-state-test-{}.vscdb",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&src);
        let conn = rusqlite::Connection::open(&src).unwrap();
        conn.execute_batch(
            "CREATE TABLE ItemTable (key TEXT PRIMARY KEY, value TEXT);
             INSERT INTO ItemTable VALUES
                ('cursorAuth/accessToken', 'acc'),
                ('cursorAuth/refreshToken', 'ref');",
        )
        .unwrap();
        drop(conn);

        let (access, refresh) =
            read_state_from_capped_copy(&src, "live open failed".into()).expect("copy reads");
        assert_eq!(access.as_deref(), Some("acc"));
        assert_eq!(refresh.as_deref(), Some("ref"));
        let _ = std::fs::remove_file(&src);
    }

    #[test]
    fn grok_bot_full_shape_is_a_weekly_bar() {
        let usage = json!({
            "usagePercent": 2,
            "nextResetTimestampUtc": "2026-09-17T00:00:00Z",
            "currentPeriodStart": "2026-09-10T00:00:00Z",
            "hasNonZeroIncludedLimit": true
        });
        let m = grok_bot_metric(&usage).expect("row");
        assert_eq!(m.kind, "progress");
        assert_eq!(m.label, "Grok Bot");
        assert_eq!(m.used_percent, Some(2.0));
        let reset = chrono::DateTime::parse_from_rfc3339("2026-09-17T00:00:00Z")
            .unwrap()
            .timestamp_millis();
        assert_eq!(m.resets_at, Some(reset));
        assert_eq!(m.period_ms, Some(7 * 24 * 3_600_000));
    }

    #[test]
    fn grok_bot_pooled_enterprise_hides() {
        let usage = json!({
            "usagePercent": 2,
            "usesPooledEnterpriseAllowance": true
        });
        assert!(grok_bot_metric(&usage).is_none());
    }

    #[test]
    fn grok_bot_zero_included_limit_hides() {
        let usage = json!({
            "usagePercent": 2,
            "hasNonZeroIncludedLimit": false
        });
        assert!(grok_bot_metric(&usage).is_none());
        let usage = json!({
            "usagePercent": 2,
            "includedLimitZero": true
        });
        assert!(grok_bot_metric(&usage).is_none());
    }

    #[test]
    fn grok_bot_missing_percent_hides() {
        assert!(grok_bot_metric(&json!({ "hasNonZeroIncludedLimit": true })).is_none());
        assert!(grok_bot_metric(&json!({ "usagePercent": -1 })).is_none());
    }

    #[test]
    fn grok_bot_without_period_start_defaults_to_a_week() {
        let usage = json!({
            "usagePercent": "2",
            "nextResetTimestampUtc": "2026-09-17T00:00:00Z"
        });
        let m = grok_bot_metric(&usage).expect("row");
        assert_eq!(m.used_percent, Some(2.0));
        assert_eq!(m.period_ms, Some(7 * 24 * 3_600_000));
    }

    /// Any request that reaches the network in these tests is a bug —
    /// the fixture asserts no HTTP call is ever made.
    fn unexpected_download(_: String) -> std::future::Ready<Option<String>> {
        panic!("unexpected export request")
    }

    /// The CSV cache is keyed by the signed-in account's JWT sub: a
    /// warm or stale copy is only ever served to that same account, and
    /// no readable sign-in fails closed before any cache or network.
    #[tokio::test]
    async fn csv_cache_never_serves_without_the_same_sign_in() {
        let cache: std::sync::Mutex<Option<CachedExport>> =
            std::sync::Mutex::new(None);
        let now = chrono::Utc::now().timestamp_millis();
        let csv = "id,model,tokens\n1,m,3\n";
        *cache.lock().unwrap() = Some(CachedExport {
            subject: "a".into(),
            fetched_ms: now,
            csv: csv.into(),
        });

        // Warm cache but no readable sign-in → fail closed, no fetch.
        assert!(fetch_usage_csv_for(None, None, &cache, unexpected_download)
            .await
            .is_none());
        // Stale copy, still no sign-in → fail closed again.
        cache.lock().unwrap().as_mut().unwrap().fetched_ms = 0;
        assert!(fetch_usage_csv_for(None, None, &cache, unexpected_download)
            .await
            .is_none());

        // The same account's warm copy serves without any fetch.
        cache.lock().unwrap().as_mut().unwrap().fetched_ms = now;
        let stored = "e30.eyJzdWIiOiJhIn0.x".to_string(); // {"sub":"a"}
        assert_eq!(
            fetch_usage_csv_for(Some(stored), None, &cache, unexpected_download)
                .await
                .as_deref(),
            Some(csv)
        );
    }

    /// An account switch must fetch for the NEW account's sub — a warm
    /// copy of the previous account's export is never served, the
    /// in-memory refreshed token is only trusted when it names the same
    /// account as the sign-in on disk, and a failed fetch falls back to
    /// that account's own last-good export.
    #[tokio::test]
    async fn csv_fetch_follows_the_signed_in_account_only() {
        let cache: std::sync::Mutex<Option<CachedExport>> =
            std::sync::Mutex::new(None);
        let now = chrono::Utc::now().timestamp_millis();
        let a = "e30.eyJzdWIiOiJhIn0.old"; // {"sub":"a"}
        let b = "e30.eyJzdWIiOiJiIn0.disk"; // {"sub":"b"}
        let b_new = "e30.eyJzdWIiOiJiIn0.fresh";
        *cache.lock().unwrap() = Some(CachedExport {
            subject: "a".into(),
            fetched_ms: now,
            csv: "a export".into(),
        });

        // Signed in as B with A's warm CSV and a stale refreshed token
        // still naming A: the cookie must carry B's stored token, the
        // download fails → none of A's export leaks out.
        assert!(
            fetch_usage_csv_for(
                Some(b.into()),
                Some(a.into()),
                &cache,
                |cookie| {
                    assert_eq!(
                        cookie,
                        format!("WorkosCursorSessionToken=b%3A%3A{b}")
                    );
                    std::future::ready(None)
                },
            )
            .await
            .is_none()
        );

        // Same request, download succeeds → B's copy is now cached.
        let got = fetch_usage_csv_for(
            Some(b.into()),
            Some(a.into()),
            &cache,
            |cookie| {
                assert_eq!(cookie, format!("WorkosCursorSessionToken=b%3A%3A{b}"));
                std::future::ready(Some("b export".to_string()))
            },
        )
        .await;
        assert_eq!(got.as_deref(), Some("b export"));
        // And a warm B lookup serves it without touching the network.
        assert_eq!(
            fetch_usage_csv_for(Some(b.into()), None, &cache, unexpected_download)
                .await
                .as_deref(),
            Some("b export")
        );

        // Cache expired: a refreshed token for the SAME account is
        // trusted — the cookie carries b_new — and a failed or blank
        // fetch serves B's last-good export without replacing it.
        cache.lock().unwrap().as_mut().unwrap().fetched_ms = 0;
        for response in [None, Some(String::new()), Some(" \r\n\t".to_owned())] {
            let got = fetch_usage_csv_for(
                Some(b.into()),
                Some(b_new.into()),
                &cache,
                |cookie| {
                    assert_eq!(
                        cookie,
                        format!("WorkosCursorSessionToken=b%3A%3A{b_new}")
                    );
                    std::future::ready(response)
                },
            )
            .await;
            assert_eq!(got.as_deref(), Some("b export"));
            let guard = cache.lock().unwrap();
            let entry = guard.as_ref().unwrap();
            assert_eq!((entry.csv.as_str(), entry.fetched_ms), ("b export", 0));
        }
    }
}


#[cfg(test)]
mod sealed_login_tests {
    use super::{open_safe_storage, unseal};

    #[test]
    fn a_bare_token_passes_through() {
        assert_eq!(unseal("eyJhbGciOi.payload.sig").unwrap(), "eyJhbGciOi.payload.sig");
    }

    #[test]
    fn an_unknown_seal_version_is_an_error_not_a_token() {
        let err = unseal("cursor-safe-storage:v9:AAAA").unwrap_err();
        assert!(err.contains("does not know"), "{err}");
        assert!(!err.contains("AAAA"), "errors must not echo the stored value");
    }

    #[test]
    fn a_sealed_value_opens_with_its_key() {
        let key = [7u8; 32];
        let nonce = [3u8; 12];
        let (ciphertext, tag) =
            crate::providers::droid::aes_gcm_encrypt(&key, &nonce, b"header.payload.signature").unwrap();
        let mut blob = b"v10".to_vec();
        blob.extend_from_slice(&nonce);
        blob.extend_from_slice(&ciphertext);
        blob.extend_from_slice(&tag);
        assert_eq!(open_safe_storage(&key, &blob).unwrap(), "header.payload.signature");

        // Wrong key, a flipped byte, a foreign prefix and a short blob
        // all fail closed.
        assert!(open_safe_storage(&[8u8; 32], &blob).is_err());
        let mut tampered = blob.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert!(open_safe_storage(&key, &tampered).is_err());
        let mut foreign = blob.clone();
        foreign[2] = b'9';
        assert!(open_safe_storage(&key, &foreign).is_err());
        assert!(open_safe_storage(&key, b"v10short").is_err());
    }
}

#[cfg(test)]
mod unified_account_tests {
    use super::{membership_plan, unified_metrics};
    use serde_json::json;

    // Shapes from upstream OpenUsage's CursorUnifiedAccountTests
    // (robinebers/openusage#1693).
    fn plan_usage() -> serde_json::Value {
        json!({ "autoPercentUsed": 0.1083130246412131, "bonusTooltip": "x", "totalPercentUsed": 0.1083130246412131 })
    }
    const CYCLE: Option<(f64, f64)> = Some((1_794_728_276_119.0, 1_795_333_076_119.0));

    fn status(monthly: serde_json::Value) -> serde_json::Value {
        let mut m = monthly;
        m["periodStart"] = json!("2026-11-01T00:00:00.000Z");
        m["resetsAt"] = json!("2026-12-01T00:00:00.000Z");
        json!({ "availability": "available", "monthlyUsage": m })
    }

    #[test]
    fn one_weekly_pool_with_credits_and_no_cap() {
        let balance = json!({ "cursorCreditPendingCents": "0", "usdRemainingCents": "581149" });
        let status = status(json!({ "additionalUsageOff": false, "limitCents": null, "usedCents": 0 }));
        let rows = unified_metrics(&plan_usage(), CYCLE, Some(&balance), Some(&status));
        let labels: Vec<&str> = rows.iter().map(|m| m.label.as_str()).collect();
        // Nothing spent past the pool and no limit: no On-demand row.
        assert_eq!(labels, ["Weekly", "Credits"]);
        assert!((rows[0].used_percent.unwrap() - 0.1083).abs() < 0.0001);
        assert_eq!(rows[0].resets_at, Some(1_795_333_076_119));
        assert_eq!(rows[0].period_ms, Some(7 * 24 * 3_600_000));
        assert_eq!(rows[1].value.as_deref(), Some("$5811"));
    }

    #[test]
    fn additional_usage_against_a_monthly_limit() {
        let status = status(json!({ "additionalUsageOff": false, "limitCents": 10000, "usedCents": 2500 }));
        let rows = unified_metrics(&plan_usage(), CYCLE, Some(&json!({})), Some(&status));
        let labels: Vec<&str> = rows.iter().map(|m| m.label.as_str()).collect();
        // Connect JSON omits a zero balance: no Credits row.
        assert_eq!(labels, ["Weekly", "On-demand"]);
        let od = &rows[1];
        assert_eq!(od.used_percent, Some(25.0));
        assert_eq!(od.detail.as_deref(), Some("$25.00 / $100"));
        assert_eq!(od.period_ms, Some(30 * 24 * 3_600_000));
        assert!(od.resets_at.is_some());
    }

    #[test]
    fn additional_usage_without_a_limit_shows_what_was_spent() {
        let status = status(json!({ "limitCents": null, "usedCents": 1234 }));
        let rows = unified_metrics(&plan_usage(), CYCLE, None, Some(&status));
        assert_eq!(rows[1].label, "On-demand");
        assert_eq!((rows[1].kind.as_str(), rows[1].value.as_deref()), ("text", Some("$12.34")));
    }

    #[test]
    fn additional_usage_that_is_off_has_no_row() {
        for monthly in [
            json!({ "additionalUsageOff": true, "limitCents": null, "usedCents": 500 }),
            json!({ "limitCents": 0, "usedCents": 0 }),
        ] {
            let rows = unified_metrics(&plan_usage(), CYCLE, None, Some(&status(monthly.clone())));
            assert_eq!(rows.len(), 1, "{monthly}");
        }
        let mut unavailable = status(json!({ "limitCents": 10000, "usedCents": 2500 }));
        unavailable["availability"] = json!("unavailable");
        assert_eq!(unified_metrics(&plan_usage(), CYCLE, None, Some(&unavailable)).len(), 1);
        // The optional calls failing leaves the pool bar alone.
        assert_eq!(unified_metrics(&plan_usage(), CYCLE, None, None).len(), 1);
        // No percent at all: nothing to show.
        assert!(unified_metrics(&json!({}), CYCLE, None, None).is_empty());
    }

    #[test]
    fn the_rest_fallback_paints_no_legacy_rows_for_a_unified_account() {
        // Upstream's unified usage-summary fixture: a monthly dollar
        // budget, no weekly pool.
        let doc = json!({
            "billingCycleEnd": "2026-12-01T00:00:00.000Z", "billingCycleStart": "2026-11-01T00:00:00.000Z",
            "isUnlimited": false,
            "individualUsage": {
                "onDemand": { "enabled": false, "limit": null, "remaining": null, "used": 0 },
                "plan": { "enabled": true, "limit": 55395, "remaining": 55395, "used": 0 }
            },
            "limitType": "user", "membershipType": "unified_ultra", "teamUsage": {}
        });
        assert!(super::summary_snapshot(&doc).is_none());
        // The same report for a legacy plan still builds its card.
        let mut legacy = doc;
        legacy["membershipType"] = json!("ultra");
        legacy["individualUsage"]["plan"]["autoPercentUsed"] = json!(10.0);
        assert!(super::summary_snapshot(&legacy).is_some());
    }

    #[test]
    fn unified_membership_codes_read_as_the_tier() {
        assert_eq!(membership_plan("unified_ultra"), "Ultra");
        assert_eq!(membership_plan("pro"), "Pro");
        assert_eq!(membership_plan("free"), "Free");
    }
}
