use super::{http, http_no_redirect, Metric, ResetCredit, Snapshot};
use chrono::{DateTime, Duration, Utc};
use prost::Message;
use serde_json::Value;
use std::path::PathBuf;

const ID: &str = "grok";
const NAME: &str = "Grok";
const REMAINING_RESETS_URL: &str =
    "https://grok.com/prod_mc_billing.ConsumerUiSvc/GetRemainingResets";
const EMPTY_GRPC_WEB_MESSAGE: [u8; 5] = [0, 0, 0, 0, 0];
const MAX_RESET_CREDITS_BODY: usize = 64 * 1024;
const PROTO_TIMESTAMP_MIN_SECONDS: i64 = -62_135_596_800;
const PROTO_TIMESTAMP_MAX_SECONDS: i64 = 253_402_300_799;
const MAX_AUTH_BYTES: u64 = 64 * 1024;
const DEFAULT_OIDC_ISSUER: &str = "https://auth.x.ai";

fn auth_path() -> PathBuf {
    dirs::home_dir().unwrap_or_default().join(".grok").join("auth.json")
}

/// The refresh token is POSTed to `{issuer}/oauth2/token` — a planted
/// oidc_issuer in auth.json would exfiltrate it. Trust only the vendor
/// host over https; anything else skips the refresh.
fn trusted_oidc_issuer(raw: Option<&str>) -> Option<String> {
    let issuer = raw.unwrap_or(DEFAULT_OIDC_ISSUER).trim_end_matches('/');
    match reqwest::Url::parse(issuer) {
        Ok(u) if u.scheme() == "https" && u.host_str() == Some("auth.x.ai") => {
            Some(issuer.to_string())
        }
        _ => None,
    }
}

fn is_regular_file(path: &std::path::Path) -> bool {
    std::fs::symlink_metadata(path)
        .ok()
        .is_some_and(|m| m.is_file() && !m.file_type().is_symlink())
}

/// Proof the refreshed credential pair can replace the live file BEFORE the
/// rotating token call: any leftover or planted file at the predictable tmp
/// path is removed outright (a symlink or hardlink redirect is never written
/// through), a fresh tmp is created with create_new and owner-locked, and it
/// stays staged until commit so nothing can be planted in the gap. Drop
/// removes the tmp when the refresh never lands.
struct StagedTmp(std::path::PathBuf);

impl StagedTmp {
    fn write(&self, contents: &str) -> std::io::Result<()> {
        std::fs::write(&self.0, contents)
    }
    fn commit(self, live: &std::path::Path) -> std::io::Result<()> {
        std::fs::rename(&self.0, live)?;
        std::mem::forget(self);
        Ok(())
    }
}

impl Drop for StagedTmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn stage_credentials_tmp(path: &std::path::Path) -> Option<StagedTmp> {
    if !is_regular_file(path) {
        return None;
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::symlink_metadata(&tmp).is_ok() && std::fs::remove_file(&tmp).is_err() {
        return None;
    }
    if std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp).is_err() {
        return None;
    }
    if super::onenewapi::store::restrict_owner_only(&tmp).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return None;
    }
    Some(StagedTmp(tmp))
}

/// Keep a copy of the CLI's own file before touching it, so a bad write can
/// never cost the user their login. A planted symlink at the backup path is
/// unlinked first — never write through it.
fn backup_credentials(path: &std::path::Path) {
    let bak = path.with_extension("json.pane-bak");
    if std::fs::symlink_metadata(&bak)
        .ok()
        .is_some_and(|m| m.file_type().is_symlink())
    {
        let _ = std::fs::remove_file(&bak);
    }
    let _ = std::fs::copy(path, &bak);
}

pub async fn snapshot() -> Snapshot {
    match fetch().await {
        Ok(s) => s,
        Err(e) => Snapshot::error(ID, NAME, e),
    }
}

async fn fetch() -> Result<Snapshot, String> {
    let path = auth_path();
    if !path.exists() {
        return Ok(Snapshot::no_credentials(
            ID,
            NAME,
            "Grok CLI sign-in not found (~\\.grok\\auth.json).",
        ));
    }
    let raw = super::read_small_text(&path, MAX_AUTH_BYTES, "auth.json")?;
    let mut doc: Value = serde_json::from_str(&raw).map_err(|e| format!("parse auth.json: {e}"))?;

    // auth.json maps "<issuer>::<account-uuid>" to the account entry.
    let entry_key = doc
        .as_object()
        .and_then(|m| m.keys().next().cloned())
        .ok_or("auth.json is empty")?;
    let entry = doc.get(&entry_key).cloned().unwrap_or(Value::Null);

    let mut token = entry
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let refresh_token = entry
        .get("refresh_token")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let issuer = trusted_oidc_issuer(entry.get("oidc_issuer").and_then(Value::as_str));
    let client_id = entry
        .get("oidc_client_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let expired = entry
        .get("expires_at")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|t| t.with_timezone(&Utc) <= Utc::now() + Duration::seconds(60))
        .unwrap_or(false);

    if token.is_empty() || expired {
        if refresh_token.is_empty() || client_id.is_empty() {
            return Err("Grok token expired — run the Grok CLI once to sign in again".into());
        }
        let Some(issuer) = issuer else {
            eprintln!(
                "[pane] grok: auth.json oidc_issuer is not {DEFAULT_OIDC_ISSUER} — skipping token refresh"
            );
            return Err("Grok token expired — run the Grok CLI once to sign in again".into());
        };
        // Refresh rotates the CLI's token pair. Stage the write-back BEFORE
        // the token call: if the refreshed pair can't replace the live
        // file, the rotation would sign the CLI out from under the user.
        let Some(staged) = stage_credentials_tmp(&path) else {
            return Err(
                "Grok credentials cannot be updated safely — run the Grok CLI once to sign in again".into(),
            );
        };
        let form = [
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token.as_str()),
            ("client_id", client_id.as_str()),
        ];
        // The form carries the refresh token: never follow redirects — a
        // 307/308 re-sends the body to the redirect target cross-origin.
        let mut resp = http_no_redirect()
            .post(format!("{issuer}/oauth2/token"))
            .form(&form)
            .send()
            .await
            .map_err(|e| format!("token refresh: {e}"))?;
        if resp.status().as_u16() == 404 {
            resp = http_no_redirect()
                .post(format!("{issuer}/oauth/token"))
                .form(&form)
                .send()
                .await
                .map_err(|e| format!("token refresh: {e}"))?;
        }
        if !resp.status().is_success() {
            return Err(format!(
                "token refresh failed (HTTP {}) — run the Grok CLI once to sign in again",
                resp.status()
            ));
        }
        let tok: Value = resp.json().await.map_err(|e| format!("token refresh parse: {e}"))?;
        let new_access = tok
            .get("access_token")
            .and_then(Value::as_str)
            .ok_or("refresh response missing access_token")?
            .to_string();
        let expires_in = tok.get("expires_in").and_then(Value::as_i64).unwrap_or(3600);

        token = new_access.clone();

        // Refresh tokens rotate — write the new pair back so the Grok CLI
        // itself stays signed in.
        if let Some(e) = doc.get_mut(&entry_key).filter(|v| v.is_object()) {
            e["key"] = Value::from(new_access);
            if let Some(r) = tok.get("refresh_token").and_then(Value::as_str) {
                e["refresh_token"] = Value::from(r);
            }
            e["expires_at"] = Value::from((Utc::now() + Duration::seconds(expires_in)).to_rfc3339());
            // Keep a copy of the CLI's own file before touching it, so a bad
            // write can never cost the user their login. A planted symlink at
            // the backup path is unlinked first — never write through it.
            backup_credentials(&path);
            // The tmp was created fresh and owner-locked at staging.
            staged
                .write(&serde_json::to_string_pretty(&doc).unwrap_or(raw))
                .map_err(|e| format!("write refreshed auth.json: {e}"))?;
            staged
                .commit(&path)
                .map_err(|e| format!("write refreshed auth.json: {e}"))?;
        }
    }

    let billing_req = http()
        .get("https://cli-chat-proxy.grok.com/v1/billing?format=credits")
        .bearer_auth(&token)
        .send();
    let settings_req = http()
        .get("https://cli-chat-proxy.grok.com/v1/settings")
        .bearer_auth(&token)
        .send();
    let user_req = http()
        .get("https://cli-chat-proxy.grok.com/v1/user?include=subscription")
        .bearer_auth(&token)
        .send();
    let resets_req = remaining_reset_metrics(&token);
    let (billing_resp, settings_resp, user_resp, resets_result) =
        tokio::join!(billing_req, settings_req, user_req, resets_req);

    let billing_resp = billing_resp.map_err(|e| format!("billing request: {e}"))?;
    if billing_resp.status().as_u16() == 401 || billing_resp.status().as_u16() == 403 {
        return Err("Grok session expired — run the Grok CLI once to refresh it".into());
    }
    if !billing_resp.status().is_success() {
        return Err(format!("billing endpoint: HTTP {}", billing_resp.status()));
    }
    let billing: Value = billing_resp.json().await.map_err(|e| format!("billing parse: {e}"))?;

    let mut metrics = Vec::new();
    if let Some(used) = credit_usage_percent(&billing) {
        let (resets_at, period_ms) = current_period_window(&billing);
        metrics.push(
            Metric::progress(pool_label(&billing), used, None).with_reset(resets_at, period_ms),
        );
        metrics.extend(grok_build_metric(&billing));
    } else {
        // Unknown shape: fall back to anything that looks like a meter.
        collect_billing_metrics(&billing, "", &mut metrics);
    }
    if metrics.is_empty() {
        // Log field names (never values) so unknown shapes are debuggable.
        if let Some(map) = billing.as_object() {
            eprintln!(
                "[pane] grok billing keys: {:?}",
                map.keys().collect::<Vec<_>>()
            );
        }
        return Err("unexpected billing response shape".into());
    }
    metrics.truncate(4);

    // Pay-as-you-go cap badge. proto3-as-JSON omits zero fields, so a
    // missing onDemandCap simply means overage is disabled.
    let cap = billing
        .pointer("/config/onDemandCap/val")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    metrics.push(Metric::text(
        "Extra usage",
        if cap > 0.0 { format!("{} cap", cents_as_dollars(cap)) } else { "Disabled".to_string() },
    ));
    // Prepaid credit (top-ups) left on the account, in the same cents.
    if let Some(left) = billing
        .pointer("/config/prepaidBalance/val")
        .and_then(Value::as_f64)
        .filter(|c| *c > 0.0)
    {
        metrics.push(Metric::text("Credits", cents_as_dollars(left)));
    }
    metrics.extend(product_split_metric(&billing));
    match resets_result {
        Ok(credits) => metrics.extend(credits),
        Err(err) => eprintln!("[pane] grok reset credits: {}", err.category()),
    }

    let settings = match settings_resp {
        Ok(resp) if resp.status().is_success() => resp.json::<Value>().await.ok(),
        _ => None,
    };
    let user = match user_resp {
        Ok(resp) if resp.status().is_success() => resp.json::<Value>().await.ok(),
        _ => None,
    };

    let plan = resolve_subscription_plan(settings.as_ref(), user.as_ref());

    Ok(Snapshot::ok(ID, NAME, plan, metrics))
}

fn resolve_subscription_plan(settings: Option<&Value>, user: Option<&Value>) -> Option<String> {
    settings
        .and_then(|doc| {
            doc.get("subscription_tier_display")
                .or_else(|| doc.get("subscriptionTierDisplay"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        })
        .or_else(|| {
            user.and_then(|doc| {
                doc.get("subscriptionTier")
                    .or_else(|| doc.get("subscription_tier"))
                    .and_then(Value::as_str)
                    .and_then(display_from_subscription_code)
            })
        })
}

fn display_from_subscription_code(code: &str) -> Option<String> {
    let code = code.trim();
    if code.is_empty() {
        return None;
    }

    let normalized = code.to_ascii_lowercase().replace(['_', ' ', '-'], "");
    match normalized.as_str() {
        "supergrokpro" | "supergrokheavy" | "heavy" => Some("SuperGrok Heavy".into()),
        "supergrok" | "supergroklite" | "grokpro" => Some("SuperGrok".into()),
        "xpremiumplus" | "premiumplus" => Some("X Premium+".into()),
        "xpremium" | "premium" => Some("X Premium".into()),
        "free" | "basic" | "none" | "null" | "anonymous" => None,
        _ => Some(code.into()),
    }
}

/// Usage percent for the current billing window. proto3-as-JSON omits
/// zero-valued fields, so a fresh window reports 0% used by *omitting*
/// creditUsagePercent entirely — with a currentPeriod present, that absence
/// is an explicit "nothing used yet", not an unknown response shape.
fn credit_usage_percent(billing: &Value) -> Option<f64> {
    billing
        .pointer("/config/creditUsagePercent")
        .and_then(Value::as_f64)
        .or_else(|| billing.pointer("/config/currentPeriod").map(|_| 0.0))
}

/// The aggregate quota resets at the end of the provider-reported current
/// period. A missing/invalid start only disables pacing; it does not hide the
/// explicit reset time.
fn current_period_window(billing: &Value) -> (Option<i64>, Option<i64>) {
    let period = billing.pointer("/config/currentPeriod");
    let parse = |field: &str| {
        period
            .and_then(|p| p.get(field))
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|t| t.timestamp_millis())
    };
    let start = parse("start");
    let end = parse("end");
    let period_ms = match (start, end) {
        (Some(start), Some(end)) if end > start => Some(end - start),
        _ => None,
    };
    (end, period_ms)
}

/// xAI reports money in cents (`onDemandCap.val: 2500` is a $25 cap —
/// upstream OpenUsage #1657). Whole dollars drop the decimals.
fn cents_as_dollars(cents: f64) -> String {
    let dollars = cents / 100.0;
    if (dollars - dollars.round()).abs() < 0.005 {
        format!("${dollars:.0}")
    } else {
        format!("${dollars:.2}")
    }
}

/// The subscription pool's row is named for its window — "Weekly" on
/// The X Subscription and SuperGrok, like the other cards' weekly bars.
/// An unknown period type keeps the plain "Usage".
fn pool_label(billing: &Value) -> &'static str {
    match billing.pointer("/config/currentPeriod/type").and_then(Value::as_str) {
        Some("USAGE_PERIOD_TYPE_WEEKLY") => "Weekly",
        Some("USAGE_PERIOD_TYPE_MONTHLY") => "Monthly",
        _ => "Usage",
    }
}

/// Product code of the coding product (desktop app, TUI, cloud agents)
/// in `config.productUsage`.
const BUILD_PRODUCT: &str = "GrokBuild";

/// The pool is shared by every product on the subscription;
/// `config.productUsage` splits the used percent by product. Coding is
/// what this card is watched for, so **Grok Build** gets its own bar —
/// its share of the pool — whenever the account lists the product (0%
/// when nothing is used; proto3 omits zeros). It is a share row, not a
/// quota: Chat can empty the pool while Build's share stays small, so
/// "left", pacing and alerts stay on the pool bar alone.
fn grok_build_metric(billing: &Value) -> Option<Metric> {
    let build = billing
        .pointer("/config/productUsage")?
        .as_array()?
        .iter()
        .find(|p| p.get("product").and_then(Value::as_str) == Some(BUILD_PRODUCT))?;
    let used = build.get("usagePercent").and_then(Value::as_f64).unwrap_or(0.0);
    Some(Metric::share("Grok Build", used))
}

/// The rest of the split is one text row behind Show more — "Grok Chat
/// 3% · Grok Bot <1%" — listing the other products that used some of the
/// pool. No row while none did.
fn product_split_metric(billing: &Value) -> Option<Metric> {
    let products = billing.pointer("/config/productUsage")?.as_array()?;
    let parts: Vec<String> = products
        .iter()
        .filter_map(|p| {
            let code = p.get("product").and_then(Value::as_str)?;
            if code == BUILD_PRODUCT {
                return None;
            }
            let label = product_label(code)?;
            let used = p.get("usagePercent").and_then(Value::as_f64).filter(|u| *u > 0.0)?;
            let shown = if used < 1.0 {
                "<1%".to_string()
            } else {
                format!("{:.0}%", used.min(100.0))
            };
            Some(format!("{label} {shown}"))
        })
        .take(4)
        .collect();
    (!parts.is_empty()).then(|| Metric::text("Used by", parts.join(" · ")))
}

/// `GrokBuild` → "Grok Build". Only plain CamelCase ASCII product codes
/// become labels; anything else is skipped rather than shown raw.
fn product_label(code: &str) -> Option<String> {
    if code.is_empty() || code.len() > 32 || !code.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let mut label = String::with_capacity(code.len() + 4);
    for (i, c) in code.chars().enumerate() {
        if i > 0 && c.is_ascii_uppercase() {
            label.push(' ');
        }
        label.push(c);
    }
    Some(label)
}

/// Undocumented endpoint — collect anything that looks like a usage percent
/// or a credit balance.
fn collect_billing_metrics(node: &Value, parent_key: &str, metrics: &mut Vec<Metric>) {
    match node {
        Value::Array(items) => {
            for item in items {
                collect_billing_metrics(item, parent_key, metrics);
            }
        }
        Value::Object(map) => {
            for (key, value) in map {
                let lower = key.to_lowercase();
                if let Some(n) = value.as_f64() {
                    if lower.contains("percent") {
                        let label = if lower.contains("week") || parent_key.to_lowercase().contains("week") {
                            "Weekly"
                        } else {
                            "Usage"
                        };
                        // The undocumented payload repeats the same percent
                        // under several keys/nestings — one row per label.
                        if !metrics.iter().any(|m| m.label == label) {
                            metrics.push(Metric::progress(label, n, None));
                        }
                    } else if lower.contains("credit") || lower.contains("balance") {
                        metrics.push(Metric::text(key, format!("{n:.2}")));
                    }
                } else {
                    collect_billing_metrics(value, key, metrics);
                }
            }
        }
        _ => {}
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResetCreditError {
    Transport,
    HttpStatus,
    Oversized,
    Framing,
    TrailerStatus,
    Decode,
}

impl ResetCreditError {
    fn category(self) -> &'static str {
        match self {
            Self::Transport => "transport",
            Self::HttpStatus => "HTTP status",
            Self::Oversized => "oversized body",
            Self::Framing => "framing",
            Self::TrailerStatus => "trailer status",
            Self::Decode => "protobuf decode",
        }
    }
}

#[derive(Clone, PartialEq, Message)]
struct RemainingResets {
    #[prost(message, repeated, tag = "10")]
    tokens: Vec<ResetToken>,
}

#[derive(Clone, PartialEq, Message)]
struct ResetToken {
    #[prost(message, optional, tag = "30")]
    validity_end: Option<ProtoTimestamp>,
}

#[derive(Clone, PartialEq, Message)]
struct ProtoTimestamp {
    #[prost(int64, tag = "1")]
    seconds: i64,
    #[prost(int32, tag = "2")]
    nanos: i32,
}

async fn remaining_reset_metrics(token: &str) -> Result<Vec<Metric>, ResetCreditError> {
    let resp = http()
        .post(REMAINING_RESETS_URL)
        .bearer_auth(token)
        .header("Content-Type", "application/grpc-web+proto")
        .header("X-Grpc-Web", "1")
        .header("Origin", "https://grok.com")
        .body(EMPTY_GRPC_WEB_MESSAGE.to_vec())
        .send()
        .await
        .map_err(|_| ResetCreditError::Transport)?;
    if !resp.status().is_success() {
        return Err(ResetCreditError::HttpStatus);
    }
    let body = limited_response_body(resp).await?;
    reset_credit_metrics(&body)
}

/// Cap the read itself — Content-Length alone does not bound a chunked
/// or lying response (same approach as the pricing catalog fetch).
async fn limited_response_body(mut resp: reqwest::Response) -> Result<Vec<u8>, ResetCreditError> {
    if let Some(content_length) = resp.content_length() {
        ensure_reset_credit_body_size(content_length)?;
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|_| ResetCreditError::Transport)? {
        accept_reset_credit_chunk(&mut body, &chunk)?;
    }
    Ok(body)
}

fn accept_reset_credit_chunk(body: &mut Vec<u8>, chunk: &[u8]) -> Result<(), ResetCreditError> {
    if body.len().saturating_add(chunk.len()) > MAX_RESET_CREDITS_BODY {
        return Err(ResetCreditError::Oversized);
    }
    body.extend_from_slice(chunk);
    Ok(())
}

fn ensure_reset_credit_body_size(size: u64) -> Result<(), ResetCreditError> {
    if size > MAX_RESET_CREDITS_BODY as u64 {
        return Err(ResetCreditError::Oversized);
    }
    Ok(())
}

fn reset_credit_metrics(body: &[u8]) -> Result<Vec<Metric>, ResetCreditError> {
    ensure_reset_credit_body_size(body.len() as u64)?;
    let payload = parse_unary_grpc_web(body)?;
    let decoded = RemainingResets::decode(payload).map_err(|_| ResetCreditError::Decode)?;
    Ok(metrics_from_tokens(decoded.tokens))
}

fn parse_unary_grpc_web(body: &[u8]) -> Result<&[u8], ResetCreditError> {
    let mut offset = 0;
    let mut data: Option<&[u8]> = None;
    let mut saw_trailer = false;
    while offset < body.len() {
        if saw_trailer {
            return Err(ResetCreditError::Framing);
        }
        if body.len() - offset < 5 {
            return Err(ResetCreditError::Framing);
        }
        let flags = body[offset];
        let frame_len = u32::from_be_bytes([
            body[offset + 1],
            body[offset + 2],
            body[offset + 3],
            body[offset + 4],
        ]) as usize;
        offset += 5;
        if body.len() - offset < frame_len {
            return Err(ResetCreditError::Framing);
        }
        let payload = &body[offset..offset + frame_len];
        offset += frame_len;

        const COMPRESSED: u8 = 0x01;
        const TRAILER: u8 = 0x80;
        if flags & !(COMPRESSED | TRAILER) != 0 || flags & COMPRESSED != 0 {
            return Err(ResetCreditError::Framing);
        }
        if flags & TRAILER != 0 {
            if data.is_none() {
                return Err(ResetCreditError::Framing);
            }
            if grpc_trailer_status(payload)? != 0 {
                return Err(ResetCreditError::TrailerStatus);
            }
            saw_trailer = true;
        } else if data.is_some() {
            return Err(ResetCreditError::Framing);
        } else {
            data = Some(payload);
        }
    }
    data.ok_or(ResetCreditError::Framing)
}

fn grpc_trailer_status(payload: &[u8]) -> Result<i32, ResetCreditError> {
    let text = std::str::from_utf8(payload).map_err(|_| ResetCreditError::Framing)?;
    let mut status = None;
    for line in text.split('\n') {
        let line = line.trim_end_matches('\r').trim();
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(ResetCreditError::Framing);
        };
        if name.eq_ignore_ascii_case("grpc-status") {
            if status.is_some() {
                return Err(ResetCreditError::TrailerStatus);
            }
            status = Some(
                value
                    .trim()
                    .parse::<i32>()
                    .map_err(|_| ResetCreditError::TrailerStatus)?,
            );
        }
    }
    status.ok_or(ResetCreditError::TrailerStatus)
}

fn proto_timestamp_millis(ts: &ProtoTimestamp) -> Option<i64> {
    if !(PROTO_TIMESTAMP_MIN_SECONDS..=PROTO_TIMESTAMP_MAX_SECONDS).contains(&ts.seconds)
        || !(0..1_000_000_000).contains(&ts.nanos)
    {
        return None;
    }
    let nanos_ms = i64::from(ts.nanos / 1_000_000);
    ts.seconds.checked_mul(1000)?.checked_add(nanos_ms)
}

/// Grok's credits are read-only (no `id` — the token ids must never reach
/// the wire or the UI), so they share Codex's resets row without its Use
/// flow. An empty collection emits no row at all: unlike Codex, Grok has
/// no empty-state to reach.
fn metrics_from_tokens(tokens: Vec<ResetToken>) -> Vec<Metric> {
    if tokens.is_empty() {
        return vec![];
    }
    vec![Metric::resets(
        tokens.len(),
        Some(
            tokens
                .into_iter()
                .map(|token| ResetCredit {
                    id: None,
                    expires_at: token.validity_end.as_ref().and_then(proto_timestamp_millis),
                })
                .collect(),
        ),
    )]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staging_discards_leftover_tmp_and_cleans_up() {
        let dir = std::env::temp_dir().join(format!("pane-grok-stage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let live = dir.join("auth.json");
        std::fs::write(&live, "{}").unwrap();

        // No live credential file → no staging.
        assert!(stage_credentials_tmp(&dir.join("missing.json")).is_none());

        // A stale leftover (writable or not) at the predictable tmp path is
        // removed outright — never reused, never written through.
        let tmp = live.with_extension("json.tmp");
        std::fs::write(&tmp, b"unrelated data").unwrap();
        let staged = stage_credentials_tmp(&live).expect("staging must succeed");
        assert_eq!(std::fs::read_to_string(&tmp).unwrap(), "");
        staged.write("{\"new\":1}").unwrap();
        staged.commit(&live).unwrap();
        assert_eq!(std::fs::read_to_string(&live).unwrap(), "{\"new\":1}");

        // A staged tmp whose refresh never lands is cleaned up on drop.
        let staged = stage_credentials_tmp(&live).unwrap();
        drop(staged);
        assert!(!tmp.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The exact shape xAI returns right after a weekly rollover (captured
    /// live 2026-07-19): zero usage means creditUsagePercent is omitted.
    fn rollover_billing() -> Value {
        serde_json::json!({
            "config": {
                "currentPeriod": {
                    "type": "USAGE_PERIOD_TYPE_WEEKLY",
                    "start": "2026-07-19T11:17:21.044357+00:00",
                    "end": "2026-07-26T11:17:21.044357+00:00"
                },
                "onDemandCap": { "val": 0 },
                "onDemandUsed": { "val": 0 },
                "isUnifiedBillingUser": true,
                "prepaidBalance": { "val": 0 },
                "billingPeriodStart": "2026-07-19T11:17:21.044357+00:00",
                "billingPeriodEnd": "2026-07-26T11:17:21.044357+00:00"
            }
        })
    }

    #[test]
    fn omitted_percent_with_period_is_zero_usage() {
        assert_eq!(credit_usage_percent(&rollover_billing()), Some(0.0));
    }

    #[test]
    fn explicit_percent_wins() {
        let mut billing = rollover_billing();
        billing["config"]["creditUsagePercent"] = Value::from(37.5);
        assert_eq!(credit_usage_percent(&billing), Some(37.5));
    }

    #[test]
    fn no_config_stays_unknown_shape() {
        assert_eq!(credit_usage_percent(&serde_json::json!({})), None);
        assert_eq!(credit_usage_percent(&serde_json::json!({ "config": {} })), None);
    }

    #[test]
    fn rollover_still_reports_reset_window() {
        let (resets_at, period_ms) = current_period_window(&rollover_billing());
        assert!(resets_at.is_some());
        assert_eq!(period_ms, Some(7 * 24 * 3_600_000));
    }

    #[test]
    fn grok_build_gets_its_own_bar_and_the_rest_one_text_row() {
        let mut billing = rollover_billing();
        billing["config"]["productUsage"] = serde_json::json!([
            { "product": "GrokBuild", "usagePercent": 9.4 },
            { "product": "GrokChat", "usagePercent": 3.0 },
            { "product": "GrokImagine" },
            { "product": "GrokBot", "usagePercent": 0.3 },
            { "product": "not a code!", "usagePercent": 5.0 },
        ]);
        let bar = grok_build_metric(&billing).expect("bar");
        // A share of the pool, not a second quota: no window of its own,
        // and a kind that alerts, pacing and the tray never read.
        assert_eq!((bar.label.as_str(), bar.kind.as_str()), ("Grok Build", "share"));
        assert_eq!(bar.used_percent, Some(9.4));
        assert_eq!(bar.value.as_deref(), Some("9% of the pool"));
        assert_eq!((bar.resets_at, bar.period_ms), (None, None));

        let row = product_split_metric(&billing).expect("row");
        assert_eq!((row.label.as_str(), row.kind.as_str()), ("Used by", "text"));
        assert_eq!(row.value.as_deref(), Some("Grok Chat 3% · Grok Bot <1%"));
    }

    #[test]
    fn an_unused_pool_keeps_the_build_bar_at_zero_and_no_split_row() {
        let mut billing = rollover_billing();
        // The account does not list products at all: no bar, no row.
        assert!(grok_build_metric(&billing).is_none());
        assert!(product_split_metric(&billing).is_none());
        billing["config"]["productUsage"] =
            serde_json::json!([{ "product": "GrokBuild" }, { "product": "GrokChat" }]);
        assert_eq!(grok_build_metric(&billing).unwrap().used_percent, Some(0.0));
        assert!(product_split_metric(&billing).is_none());
        // Only Build used the pool: its bar says so, the row stays away.
        billing["config"]["productUsage"][0]["usagePercent"] = Value::from(4.0);
        assert!(product_split_metric(&billing).is_none());
    }

    #[test]
    fn money_arrives_in_cents() {
        assert_eq!(cents_as_dollars(2500.0), "$25");
        assert_eq!(cents_as_dollars(2550.0), "$25.50");
        assert_eq!(cents_as_dollars(5.0), "$0.05");
        assert_eq!(cents_as_dollars(581_149.0), "$5811.49");
    }

    #[test]
    fn the_pool_row_is_named_for_its_window() {
        let mut billing = rollover_billing();
        assert_eq!(pool_label(&billing), "Weekly");
        billing["config"]["currentPeriod"]["type"] = Value::from("USAGE_PERIOD_TYPE_MONTHLY");
        assert_eq!(pool_label(&billing), "Monthly");
        billing["config"]["currentPeriod"]["type"] = Value::from("USAGE_PERIOD_TYPE_SOMETHING_NEW");
        assert_eq!(pool_label(&billing), "Usage");
        assert_eq!(pool_label(&serde_json::json!({ "config": {} })), "Usage");
    }

    #[test]
    fn settings_display_name_takes_priority_over_user_tier() {
        let settings = serde_json::json!({
            "subscription_tier_display": "SuperGrok Heavy"
        });
        let user = serde_json::json!({ "subscriptionTier": "SuperGrok" });

        assert_eq!(
            resolve_subscription_plan(Some(&settings), Some(&user)).as_deref(),
            Some("SuperGrok Heavy")
        );
    }

    #[test]
    fn user_tier_is_mapped_when_settings_has_no_display_name() {
        let settings = serde_json::json!({});
        let user = serde_json::json!({ "subscriptionTier": "SuperGrokPro" });

        assert_eq!(
            resolve_subscription_plan(Some(&settings), Some(&user)).as_deref(),
            Some("SuperGrok Heavy")
        );
    }

    #[test]
    fn free_tier_is_hidden_and_unknown_tier_is_preserved() {
        let free = serde_json::json!({ "subscriptionTier": "free" });
        let unknown = serde_json::json!({ "subscriptionTier": "SuperGrokUltra" });

        assert_eq!(resolve_subscription_plan(None, Some(&free)), None);
        assert_eq!(
            resolve_subscription_plan(None, Some(&unknown)).as_deref(),
            Some("SuperGrokUltra")
        );
    }

    #[test]
    fn missing_subscription_fields_returns_no_plan() {
        let settings = serde_json::json!({});
        let user = serde_json::json!({});

        assert_eq!(
            resolve_subscription_plan(Some(&settings), Some(&user)),
            None
        );
    }

    const TOKEN_ID: &str = "secret-reset-token-xyz";
    const EARLIER_SECS: i64 = 1_777_000_000;
    const FUTURE_SECS: i64 = 1_777_086_400;

    fn varint(mut n: u64) -> Vec<u8> {
        let mut out = Vec::new();
        while n >= 0x80 {
            out.push((n as u8) | 0x80);
            n >>= 7;
        }
        out.push(n as u8);
        out
    }

    fn key(field: u32, wire: u32) -> Vec<u8> {
        varint(((field << 3) | wire) as u64)
    }

    fn delimited(field: u32, payload: &[u8]) -> Vec<u8> {
        let mut out = key(field, 2);
        out.extend(varint(payload.len() as u64));
        out.extend_from_slice(payload);
        out
    }

    fn timestamp(seconds: i64, nanos: i32) -> Vec<u8> {
        let mut out = key(1, 0);
        out.extend(varint(seconds as u64));
        if nanos != 0 {
            out.extend(key(2, 0));
            out.extend(varint(nanos as u64));
        }
        out
    }

    fn reset_token(id: &str, end: Option<(i64, i32)>) -> Vec<u8> {
        let mut tok = delimited(10, id.as_bytes());
        if let Some((seconds, nanos)) = end {
            tok.extend(delimited(30, &timestamp(seconds, nanos)));
        }
        tok
    }

    fn remaining_resets_proto(tokens: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        for token in tokens {
            out.extend(delimited(10, token));
        }
        out
    }

    fn grpc_web_frame(flags: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(5 + payload.len());
        out.push(flags);
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(payload);
        out
    }

    fn grpc_web_unary(payload: &[u8], trailer_status: Option<i32>) -> Vec<u8> {
        let mut out = grpc_web_frame(0x00, payload);
        if let Some(status) = trailer_status {
            let trailers = format!("grpc-status: {status}\r\n");
            out.extend(grpc_web_frame(0x80, trailers.as_bytes()));
        }
        out
    }

    /// The per-credit list inside a resets row's detail JSON.
    fn detail_credits(metric: &Metric) -> Vec<ResetCredit> {
        serde_json::from_str(metric.detail.as_deref().expect("resets detail")).unwrap()
    }

    #[test]
    fn one_future_token_becomes_single_resets_row() {
        let proto = remaining_resets_proto(&[reset_token(TOKEN_ID, Some((FUTURE_SECS, 5_000_000)))]);
        let body = grpc_web_unary(&proto, Some(0));

        let metrics = reset_credit_metrics(&body).expect("one future credit");
        assert_eq!(metrics.len(), 1);
        let metric = &metrics[0];
        assert_eq!(metric.label, "Rate Limit Resets");
        assert_eq!(metric.kind, "resets");
        assert_eq!(metric.value.as_deref(), Some("1"));
        assert_eq!(metric.resets_at, Some(FUTURE_SECS * 1000 + 5));
        assert_eq!(metric.period_ms, None);

        let credits = detail_credits(metric);
        assert_eq!(
            credits,
            vec![ResetCredit {
                id: None,
                expires_at: Some(FUTURE_SECS * 1000 + 5)
            }]
        );
        let serialized = serde_json::to_string(metric).unwrap();
        assert!(!serialized.contains(TOKEN_ID), "token id leaked: {serialized}");
        // Read-only: no redeem id may ride the row.
        assert!(!serialized.contains("\"id\""), "redeem id leaked: {serialized}");
    }

    fn assert_no_token_ids(metrics: &[Metric], ids: &[&str]) {
        let serialized = serde_json::to_string(metrics).unwrap();
        for id in ids {
            assert!(!serialized.contains(id), "token id leaked: {serialized}");
        }
        for metric in metrics {
            assert_eq!(metric.kind, "resets");
            for credit in detail_credits(metric) {
                assert_eq!(credit.id, None, "redeem id leaked");
            }
            assert!(!metric.label.contains("Usage"));
        }
    }

    #[test]
    fn multiple_future_tokens_sort_earliest_first_in_one_row() {
        let proto = remaining_resets_proto(&[
            reset_token("tok-late", Some((FUTURE_SECS + 86_400, 0))),
            reset_token("tok-soon", Some((FUTURE_SECS, 0))),
        ]);
        let metrics = reset_credit_metrics(&grpc_web_unary(&proto, Some(0)))
            .expect("two future credits");
        assert_eq!(metrics.len(), 1);
        let metric = &metrics[0];
        assert_eq!(metric.value.as_deref(), Some("2"));
        assert_eq!(metric.resets_at, Some(FUTURE_SECS * 1000));
        assert_eq!(
            detail_credits(metric)
                .iter()
                .map(|c| c.expires_at)
                .collect::<Vec<_>>(),
            vec![Some(FUTURE_SECS * 1000), Some((FUTURE_SECS + 86_400) * 1000)]
        );
        assert_no_token_ids(&metrics, &["tok-late", "tok-soon"]);
    }

    #[test]
    fn endpoint_tokens_are_not_filtered_by_local_expiry() {
        let proto = remaining_resets_proto(&[
            reset_token("tok-past", Some((EARLIER_SECS - 1, 0))),
            reset_token("tok-earlier", Some((EARLIER_SECS, 0))),
            reset_token("tok-future", Some((FUTURE_SECS, 0))),
        ]);
        let metrics = reset_credit_metrics(&grpc_web_unary(&proto, Some(0)))
            .expect("trust endpoint collection");
        assert_eq!(metrics.len(), 1);
        let metric = &metrics[0];
        assert_eq!(metric.value.as_deref(), Some("3"));
        assert_eq!(metric.resets_at, Some((EARLIER_SECS - 1) * 1000));
        assert_eq!(
            detail_credits(metric)
                .iter()
                .map(|c| c.expires_at)
                .collect::<Vec<_>>(),
            vec![
                Some((EARLIER_SECS - 1) * 1000),
                Some(EARLIER_SECS * 1000),
                Some(FUTURE_SECS * 1000),
            ]
        );
        assert_no_token_ids(&metrics, &["tok-past", "tok-earlier", "tok-future"]);
    }

    #[test]
    fn empty_collection_emits_no_metrics_but_past_dated_token_remains() {
        let empty = reset_credit_metrics(&grpc_web_unary(
            &remaining_resets_proto(&[]),
            Some(0),
        ))
        .expect("empty");
        assert!(empty.is_empty());

        let past_dated =
            remaining_resets_proto(&[reset_token("tok-old", Some((EARLIER_SECS, 0)))]);
        let metrics = reset_credit_metrics(&grpc_web_unary(&past_dated, Some(0)))
            .expect("past-dated token");
        assert_eq!(metrics.len(), 1);
        assert_eq!(metrics[0].label, "Rate Limit Resets");
        assert_eq!(metrics[0].resets_at, Some(EARLIER_SECS * 1000));
        let serialized = serde_json::to_string(&metrics).unwrap();
        assert!(!serialized.contains("tok-old"));
    }

    #[test]
    fn undated_and_invalid_expiry_stay_available_after_dated() {
        let proto = remaining_resets_proto(&[
            reset_token("tok-undated", None),
            reset_token("tok-overflow", Some((i64::MAX, 0))),
            reset_token("tok-negative-nanos", Some((FUTURE_SECS, -1))),
            reset_token("tok-large-nanos", Some((FUTURE_SECS, 1_000_000_000))),
            reset_token("tok-before-min", Some((-62_135_596_801, 0))),
            reset_token("tok-after-max", Some((253_402_300_800, 0))),
            reset_token("tok-dated", Some((FUTURE_SECS, 0))),
            reset_token("tok-undated-2", None),
        ]);
        let metrics = reset_credit_metrics(&grpc_web_unary(&proto, Some(0)))
            .expect("undated credits");
        assert_eq!(metrics.len(), 1);
        let metric = &metrics[0];
        assert_eq!(metric.value.as_deref(), Some("8"));
        let credits = detail_credits(metric);
        assert_eq!(credits.len(), 8);
        // The one valid timestamp heads the list; the rest trail undated.
        assert_eq!(credits[0].expires_at, Some(FUTURE_SECS * 1000));
        for credit in credits.iter().skip(1) {
            assert_eq!(credit.expires_at, None);
        }
        assert_eq!(metric.resets_at, Some(FUTURE_SECS * 1000));
        assert_no_token_ids(
            &metrics,
            &[
                "tok-undated",
                "tok-overflow",
                "tok-negative-nanos",
                "tok-large-nanos",
                "tok-before-min",
                "tok-after-max",
                "tok-dated",
                "tok-undated-2",
            ],
        );
    }

    #[test]
    fn equal_expiry_preserves_protobuf_order() {
        let proto = remaining_resets_proto(&[
            reset_token("tok-a", Some((FUTURE_SECS, 0))),
            reset_token("tok-b", Some((FUTURE_SECS, 0))),
        ]);
        let metrics = reset_credit_metrics(&grpc_web_unary(&proto, Some(0)))
            .expect("equal expiry");
        assert_eq!(metrics.len(), 1);
        assert_eq!(metrics[0].value.as_deref(), Some("2"));
        assert_eq!(
            detail_credits(&metrics[0])
                .iter()
                .map(|c| c.expires_at)
                .collect::<Vec<_>>(),
            vec![Some(FUTURE_SECS * 1000), Some(FUTURE_SECS * 1000)]
        );
        assert_no_token_ids(&metrics, &["tok-a", "tok-b"]);
    }

    fn future_proto() -> Vec<u8> {
        remaining_resets_proto(&[reset_token(TOKEN_ID, Some((FUTURE_SECS, 0)))])
    }

    fn assert_category(body: &[u8], want: ResetCreditError) {
        match reset_credit_metrics(body) {
            Err(err) => {
                assert_eq!(err, want);
                assert_eq!(err.category(), want.category());
                assert!(!err.category().contains(TOKEN_ID));
                assert!(!err.category().contains("Bearer"));
            }
            Ok(_) => panic!("expected {want:?}, got metrics"),
        }
    }

    #[test]
    fn unary_parser_accepts_data_with_or_without_successful_trailer() {
        let proto = future_proto();
        let with_trailer = reset_credit_metrics(&grpc_web_unary(&proto, Some(0)))
            .expect("data + trailer");
        let without = reset_credit_metrics(&grpc_web_unary(&proto, None))
            .expect("data only");
        assert_eq!(with_trailer.len(), 1);
        assert_eq!(without.len(), 1);
        assert_eq!(with_trailer[0].resets_at, without[0].resets_at);
    }

    #[test]
    fn unknown_protobuf_fields_do_not_block_known_credits() {
        let mut token = reset_token(TOKEN_ID, Some((FUTURE_SECS, 0)));
        token.extend(delimited(11, b"unknown-token-field"));
        let mut proto = delimited(1, b"unknown-envelope-field");
        proto.extend(delimited(10, &token));
        let metrics = reset_credit_metrics(&grpc_web_unary(&proto, Some(0)))
            .expect("unknown fields");
        assert_eq!(metrics.len(), 1);
        assert_eq!(metrics[0].label, "Rate Limit Resets");
        assert_eq!(metrics[0].resets_at, Some(FUTURE_SECS * 1000));
        assert_no_token_ids(&metrics, &[TOKEN_ID, "unknown-token-field"]);
    }

    #[test]
    fn truncated_header_is_framing() {
        assert_category(&[0, 0, 0, 0], ResetCreditError::Framing);
        let trailers = b"grpc-status: 0\r\n";
        assert_category(&grpc_web_frame(0x80, trailers), ResetCreditError::Framing);
    }

    #[test]
    fn mismatched_frame_length_is_framing() {
        let mut body = vec![0, 0, 0, 0, 20];
        body.extend_from_slice(&[1, 2, 3]);
        assert_category(&body, ResetCreditError::Framing);
    }

    #[test]
    fn unsupported_flags_are_framing() {
        let proto = future_proto();
        assert_category(&grpc_web_frame(0x01, &proto), ResetCreditError::Framing);
        assert_category(&grpc_web_frame(0x02, &proto), ResetCreditError::Framing);
        assert_category(&grpc_web_frame(0x81, &proto), ResetCreditError::Framing);
    }

    #[test]
    fn duplicate_data_frames_are_framing() {
        let frame = grpc_web_frame(0x00, &future_proto());
        let mut body = frame.clone();
        body.extend_from_slice(&frame);
        assert_category(&body, ResetCreditError::Framing);
    }

    #[test]
    fn extra_bytes_after_trailer_are_framing() {
        let mut body = grpc_web_unary(&future_proto(), Some(0));
        body.push(0);
        assert_category(&body, ResetCreditError::Framing);
    }

    #[test]
    fn non_zero_trailer_status_is_rejected() {
        assert_category(
            &grpc_web_unary(&future_proto(), Some(2)),
            ResetCreditError::TrailerStatus,
        );
    }

    #[test]
    fn trailer_requires_exactly_one_grpc_status() {
        let mut missing = grpc_web_frame(0x00, &future_proto());
        missing.extend(grpc_web_frame(0x80, b"grpc-message: ok\r\n"));
        assert_category(&missing, ResetCreditError::TrailerStatus);

        let mut duplicate = grpc_web_frame(0x00, &future_proto());
        duplicate.extend(grpc_web_frame(
            0x80,
            b"grpc-status: 2\r\ngrpc-status: 0\r\n",
        ));
        assert_category(&duplicate, ResetCreditError::TrailerStatus);
    }

    #[test]
    fn malformed_protobuf_payload_is_decode() {
        let mut bad = key(10, 2);
        bad.extend(varint(10));
        bad.push(0x01);
        assert_category(&grpc_web_unary(&bad, Some(0)), ResetCreditError::Decode);
    }

    #[test]
    fn body_over_64kib_is_oversized() {
        assert_category(
            &vec![0; MAX_RESET_CREDITS_BODY + 1],
            ResetCreditError::Oversized,
        );
        assert_eq!(
            ensure_reset_credit_body_size((MAX_RESET_CREDITS_BODY as u64) + 1),
            Err(ResetCreditError::Oversized)
        );
        let proto = future_proto();
        let body = grpc_web_unary(&proto, Some(0));
        assert!(body.len() <= MAX_RESET_CREDITS_BODY);
        ensure_reset_credit_body_size(MAX_RESET_CREDITS_BODY as u64).expect("at-limit length");
        reset_credit_metrics(&body).expect("at-limit body");
    }

    #[test]
    fn streamed_chunks_stop_at_64kib() {
        let mut body = vec![0; MAX_RESET_CREDITS_BODY];
        assert_eq!(
            accept_reset_credit_chunk(&mut body, &[0]),
            Err(ResetCreditError::Oversized)
        );
        assert_eq!(body.len(), MAX_RESET_CREDITS_BODY);

        let mut under = vec![0; MAX_RESET_CREDITS_BODY - 1];
        accept_reset_credit_chunk(&mut under, &[0]).expect("exact cap");
        assert_eq!(under.len(), MAX_RESET_CREDITS_BODY);
    }

    #[test]
    fn failure_categories_never_include_sensitive_values() {
        for err in [
            ResetCreditError::Transport,
            ResetCreditError::HttpStatus,
            ResetCreditError::Oversized,
            ResetCreditError::Framing,
            ResetCreditError::TrailerStatus,
            ResetCreditError::Decode,
        ] {
            let category = err.category();
            assert!(!category.is_empty());
            assert!(!category.contains(TOKEN_ID));
            assert!(!category.contains("Bearer"));
            assert!(!category.contains("authorization"));
            assert!(!category.contains("grpc-status"));
        }
        assert_eq!(ResetCreditError::Transport.category(), "transport");
        assert_eq!(ResetCreditError::HttpStatus.category(), "HTTP status");
        assert_eq!(ResetCreditError::Oversized.category(), "oversized body");
        assert_eq!(ResetCreditError::Framing.category(), "framing");
        assert_eq!(ResetCreditError::TrailerStatus.category(), "trailer status");
        assert_eq!(ResetCreditError::Decode.category(), "protobuf decode");
    }
}
