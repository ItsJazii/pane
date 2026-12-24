mod alerts;
mod capacity;
mod httpapi;
mod i18n;
mod pricing;
mod providers;
mod spend;
mod telemetry;
mod tray_projection;
mod widget;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Emitter, Manager, WindowEvent,
};

/// Last-good snapshots older than this are too misleading to show or to
/// use as a stand-in for a live Moonshot card.
const SNAPSHOT_CACHE_MS: i64 = 24 * 60 * 60 * 1000;
/// One failed cycle isn't "Outdated": vendors hiccup routinely.
const STALE_GRACE_MS: i64 = 3 * 60 * 1000;

// ---------------------------------------------------------------------------
// App settings, stored at %APPDATA%\Pane\config.json
// ---------------------------------------------------------------------------

fn config_path_in(dir: &Path) -> PathBuf {
    dir.join("config.json")
}

/// A parse failure here once silently reset all settings to defaults, so
/// failures are now logged durably and the last good copy is used instead.
fn note_config_error(context: &str) {
    eprintln!("[pane] {context}");
    // Tests run against temp dirs; they must never append into the
    // developer's real config-error.log.
    if cfg!(test) {
        return;
    }
    let line = format!(
        "{} {}\r\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
        context
    );
    let path = providers::config_dir().join("config-error.log");
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = f.write_all(line.as_bytes());
    }
}

fn parse_config_file(path: &PathBuf) -> Result<Value, String> {
    let raw = std::fs::read_to_string(path).map_err(|e| format!("read: {e}"))?;
    // Tolerate a UTF-8 BOM (Notepad and PowerShell 5.1 both write one).
    let value: Value =
        serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|e| format!("parse: {e}"))?;
    // `[]` / `null` / `"x"` parse, but Pane's contract is an object.
    // Treating those as unreadable lets load fall back to the backup
    // and stops a save from copying junk over the last good copy.
    if !value.is_object() {
        return Err("not an object".into());
    }
    Ok(value)
}

fn load_config() -> Value {
    load_config_from(&providers::config_dir())
}

fn load_config_from(dir: &Path) -> Value {
    let path = config_path_in(dir);
    if !path.exists() {
        return json!({});
    }
    match parse_config_file(&path) {
        Ok(cfg) => cfg,
        Err(e) => {
            note_config_error(&format!("config.json unreadable ({e}) — trying backup"));
            let backup = dir.join("config.json.bak");
            match parse_config_file(&backup) {
                Ok(cfg) => cfg,
                Err(e2) => {
                    note_config_error(&format!("config.json.bak also failed ({e2}) — defaults"));
                    json!({})
                }
            }
        }
    }
}

fn config_with_defaults(mut cfg: Value) -> Value {
    if !cfg.is_object() {
        cfg = json!({});
    }
    let obj = cfg.as_object_mut().unwrap();
    // Out-of-the-box experience: 1-min refresh, pacing always visible,
    // all three quota alerts on, dark + compact. (Autostart defaults on
    // in setup; tray icon defaults to Auto via pinned = null.)
    obj.entry("refreshMinutes").or_insert(json!(1));
    obj.entry("disabled").or_insert(json!([]));
    obj.entry("pinned").or_insert(Value::Null);
    obj.entry("trayProviders").or_insert(json!([]));
    obj.entry("pacingAlways").or_insert(json!(true));
    obj.entry("notifyAlmostOut").or_insert(json!(true));
    obj.entry("notifyCuttingClose").or_insert(json!(true));
    obj.entry("notifyWillRunOut").or_insert(json!(true));
    obj.entry("notifyReset").or_insert(json!(true));
    obj.entry("spendTab").or_insert(json!("today"));
    obj.entry("spendMetric").or_insert(json!("cost"));
    obj.entry("showUsed").or_insert(json!(false));
    obj.entry("resetExact").or_insert(json!(false));
    obj.entry("timeFormat").or_insert(json!("auto"));
    obj.entry("layout").or_insert(Value::Null);
    obj.entry("appearance").or_insert(json!("dark"));
    obj.entry("density").or_insert(json!("compact"));
    obj.entry("minimal").or_insert(json!(false));
    obj.entry("glassEffects").or_insert(json!(true));
    obj.entry("shortcut").or_insert(json!(""));
    obj.entry("proxy")
        .or_insert(json!({ "enabled": false, "url": "" }));
    obj.entry("showTotalSpend").or_insert(json!(true));
    obj.entry("welcomeDismissed").or_insert(json!(false));
    // Empty = "never recorded": the frontend uses it to tell a fresh
    // install (no What's-new popup) from an update (popup with the notes).
    obj.entry("lastSeenVersion").or_insert(json!(""));
    // Star-prompt bookkeeping: firstSeenMs is stamped by the frontend on
    // the first config load that finds it 0, so it doubles as the install
    // age; on upgrades it stamps at the first launch of the version that
    // introduced it, so the first ask lands a few days after updating —
    // intended, since a just-installed build should earn the ask. The
    // rest rate-limit and retire the prompt.
    obj.entry("firstSeenMs").or_insert(json!(0));
    obj.entry("starPromptDone").or_insert(json!(false));
    obj.entry("starPromptDay").or_insert(json!(""));
    obj.entry("starPromptDayCount").or_insert(json!(0));
    obj.entry("starPromptLastMs").or_insert(json!(0));
    obj.entry("reduceAnimations").or_insert(json!(false));
    obj.entry("seasonalThemes").or_insert(json!(true));
    obj.entry("snowfall").or_insert(json!(true));
    obj.entry("seasonShown").or_insert(json!(""));
    obj.entry("configRev").or_insert(json!(0));
    obj.entry("appearanceBeforeSeason").or_insert(json!(""));
    obj.entry("locale").or_insert(json!("auto"));
    obj.entry("widgetMode").or_insert(json!(false));
    obj.entry("widgetCollapsed").or_insert(json!(false));
    obj.entry("widgetLocked").or_insert(json!(false));
    // Extra Codex session folders the user synced in from other machines.
    obj.entry("codexExtraDirs").or_insert(json!([]));
    fold_cursor_config(obj);
    cfg
}

/// Cursor became the Grok Build desktop app and shares one card with
/// Grok. Carry the retired Cursor card's saved choices — on/off, slot,
/// row order, hidden rows, stars, the tray pin — over to the Grok card.
/// Idempotent: once no `cursor` reference is left this changes nothing,
/// so it can run on every config load.
fn fold_cursor_config(obj: &mut serde_json::Map<String, Value>) {
    fn has(list: Option<&Value>, id: &str) -> bool {
        list.and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(id)))
    }
    let layout = obj.get("layout");
    let layout_has_cursor = layout
        .and_then(|l| l.pointer("/providers/cursor"))
        .is_some()
        || has(layout.and_then(|l| l.get("providerOrder")), "cursor");
    // A card counts as "was on" only if it was ever shown (it has a
    // layout slot) and is not switched off — a first-run config lists
    // every provider as off before any layout exists.
    let cursor_was_on = layout_has_cursor && !has(obj.get("disabled"), "cursor");
    let grok_was_off = has(obj.get("disabled"), "grok");
    // The merged card takes over the Cursor card's saved rows first when
    // that was the only one of the two in use.
    let cursor_first = cursor_was_on && grok_was_off;

    if let Some(disabled) = obj.get_mut("disabled").and_then(Value::as_array_mut) {
        disabled.retain(|v| v.as_str() != Some("cursor"));
        if cursor_was_on {
            disabled.retain(|v| v.as_str() != Some("grok"));
        }
    }

    if let Some(layout) = obj.get_mut("layout").and_then(Value::as_object_mut) {
        if let Some(order) = layout.get_mut("providerOrder").and_then(Value::as_array_mut) {
            let at = |order: &Vec<Value>, id: &str| {
                order.iter().position(|v| v.as_str() == Some(id))
            };
            if let Some(c) = at(order, "cursor") {
                match at(order, "grok") {
                    // The card lands in the Cursor card's slot only when
                    // that card was on and sat earlier in the list.
                    Some(g) if cursor_was_on && c < g => {
                        order[c] = json!("grok");
                        order.remove(g);
                    }
                    Some(_) => {
                        order.remove(c);
                    }
                    None => order[c] = json!("grok"),
                }
            }
        }
        if let Some(providers) = layout.get_mut("providers").and_then(Value::as_object_mut) {
            if let Some(old) = providers.remove("cursor") {
                match providers.get_mut("grok") {
                    Some(grok) => merge_card_layout(grok, &old, cursor_first),
                    None => {
                        providers.insert("grok".into(), old);
                    }
                }
            }
        }
    }

    if obj
        .get("pinned")
        .and_then(|p| p.get("provider"))
        .and_then(Value::as_str)
        == Some("cursor")
    {
        obj["pinned"]["provider"] = json!("grok");
    }
    if let Some(tray) = obj.get_mut("trayProviders").and_then(Value::as_array_mut) {
        if tray.iter().any(|v| v.as_str() == Some("cursor")) {
            if tray.iter().any(|v| v.as_str() == Some("grok")) {
                tray.retain(|v| v.as_str() != Some("cursor"));
            } else {
                for v in tray.iter_mut().filter(|v| v.as_str() == Some("cursor")) {
                    *v = json!("grok");
                }
            }
        }
    }
}

/// Union the retired Cursor card's saved layout into the Grok card's:
/// one card's rows lead, the other's unseen rows follow. Stars stay
/// capped at the tray strip's two.
fn merge_card_layout(grok: &mut Value, cursor: &Value, cursor_first: bool) {
    let list = |v: &Value, key: &str| -> Vec<Value> {
        v.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
    };
    let (lead, tail) = if cursor_first {
        (cursor.clone(), grok.clone())
    } else {
        (grok.clone(), cursor.clone())
    };
    // Rows the leading card already places keep that card's choices
    // (visible / behind Show more / hidden) — both cards share the spend
    // rows, and the other card's default must not undo a row the user
    // moved. The trailing card only decides for rows it alone brings.
    let lead_rows = list(&lead, "metricOrder");
    for key in ["metricOrder", "onDemand", "hidden", "starred"] {
        let mut merged = list(&lead, key);
        for label in list(&tail, key) {
            let lead_decides = matches!(key, "onDemand" | "hidden") && lead_rows.contains(&label);
            if !lead_decides && !merged.contains(&label) {
                merged.push(label);
            }
        }
        if key == "starred" {
            merged.truncate(2);
        }
        grok[key] = Value::Array(merged);
    }
    if cursor_first {
        if let Some(expanded) = cursor.get("expanded") {
            grok["expanded"] = expanded.clone();
        }
    }
    if let Some(tucked) = cursor.get("tuckedBonus") {
        grok["tuckedBonus"] = tucked.clone();
    }
}

#[tauri::command]
fn system_ui_locale() -> &'static str {
    i18n::system_ui_locale()
}

#[tauri::command]
fn get_config() -> Value {
    config_with_defaults(load_config())
}

/// Every key config.json may hold — the same set config_with_defaults seeds.
/// set_config drops anything else so a compromised frontend can't stash
/// arbitrary data in the config file.
const CONFIG_KEYS: &[&str] = &[
    // Not seeded by config_with_defaults (the autostart plugin is the
    // source of truth at runtime) but persisted here so setup() can apply
    // the user's choice on launch.
    "autostart",
    "refreshMinutes",
    "disabled",
    "pinned",
    "trayProviders",
    "pacingAlways",
    "notifyAlmostOut",
    "notifyCuttingClose",
    "notifyWillRunOut",
    "notifyReset",
    "spendMetric",
    "spendTab",
    "showUsed",
    "resetExact",
    "timeFormat",
    "layout",
    "appearance",
    "density",
    "minimal",
    "glassEffects",
    "shortcut",
    "seasonalThemes",
    "snowfall",
    "seasonShown",
    "configRev",
    "appearanceBeforeSeason",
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
    "locale",
    "widgetMode",
    "widgetCollapsed",
    "widgetLocked",
    "codexExtraDirs",
];

static CONFIG_WRITE: Mutex<()> = Mutex::new(());
static CONFIG_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn apply_config_patch(cfg: &mut Value, patch: &Value) {
    if let (Some(target), Some(source)) = (cfg.as_object_mut(), patch.as_object()) {
        for (k, v) in source {
            if CONFIG_KEYS.contains(&k.as_str()) {
                if k == "locale" {
                    let ok = matches!(v.as_str(), Some("auto" | "en" | "zh" | "ru"));
                    target.insert(k.clone(), if ok { v.clone() } else { json!("auto") });
                } else {
                    target.insert(k.clone(), v.clone());
                }
            } else {
                eprintln!("[pane] set_config: ignoring unknown key '{k}'");
            }
        }
    }
}

/// Injectable filesystem operations for config persistence, so failure
/// paths (disk full, locked file, failed replace) are repeatable tests
/// instead of best-effort permission games.
#[derive(Clone, Copy)]
struct ConfigPersistIo {
    write_tmp: fn(&Path, &str) -> std::io::Result<()>,
    replace: fn(&Path, &Path) -> std::io::Result<()>,
}

impl ConfigPersistIo {
    fn real() -> Self {
        Self {
            write_tmp: |path, raw| std::fs::write(path, raw),
            // std::fs::rename replaces an existing destination on Windows
            // (MoveFileEx REPLACE_EXISTING), so the swap is atomic-ish.
            replace: |tmp, path| std::fs::rename(tmp, path),
        }
    }
}

/// Commit order for one config save (callers hold CONFIG_WRITE):
///   1. write the new config to a unique temp file — failure cleans the
///      temp and leaves the main file and backup untouched;
///   2. refresh the backup from the main file, but ONLY while the main
///      file still parses — a corrupt main must never clobber the last
///      good backup, because that backup is the only thing a corrupt
///      main recovers from;
///   3. replace the main file with the temp — failure removes the temp
///      and both old files survive.
///
/// After every step at least one parseable config exists: the old main,
/// the backup, or (once step 1 succeeded) the temp itself.
fn persist_config_at(dir: &Path, cfg: &Value, io: ConfigPersistIo) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("create config dir: {e}"))?;
    let path = config_path_in(dir);
    let backup = dir.join("config.json.bak");
    let tmp = dir.join(format!(
        "config.{}.{}.tmp",
        std::process::id(),
        CONFIG_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let raw = serde_json::to_string_pretty(cfg).unwrap_or_default();
    if let Err(e) = (io.write_tmp)(&tmp, &raw) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("write config: {e}"));
    }
    if path.exists() && parse_config_file(&path).is_ok() {
        // Copy into a temp, then rename over the backup. A failed
        // mid-copy must not truncate the last good .bak in place.
        let bak_tmp = dir.join(format!(
            "config.bak.{}.{}.tmp",
            std::process::id(),
            CONFIG_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let refresh = (|| {
            std::fs::copy(&path, &bak_tmp)?;
            std::fs::rename(&bak_tmp, &backup)
        })();
        if let Err(e) = refresh {
            let _ = std::fs::remove_file(&bak_tmp);
            // Not fatal: the new config is already in `tmp`, and the
            // previous backup (if any) is still intact.
            note_config_error(&format!("config backup refresh failed ({e})"));
        }
    }
    if let Err(e) = (io.replace)(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("replace config: {e}"));
    }
    Ok(())
}

fn persist_config_in(dir: &Path, cfg: &Value) -> Result<(), String> {
    persist_config_at(dir, cfg, ConfigPersistIo::real())
}

fn set_config_in(dir: &Path, patch: Value) -> Result<Value, String> {
    let _guard = CONFIG_WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut cfg = config_with_defaults(load_config_from(dir));
    apply_config_patch(&mut cfg, &patch);
    persist_config_in(dir, &cfg)?;
    Ok(cfg)
}

fn set_config_inner(patch: Value) -> Result<Value, String> {
    let cfg = set_config_in(&providers::config_dir(), patch)?;
    let disabled = cfg.get("disabled").and_then(Value::as_array)
        .map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_string).collect::<Vec<_>>())
        .unwrap_or_default();
    httpapi::forget_disabled_snapshots(&disabled);
    Ok(cfg)
}

#[tauri::command]
fn set_config(app: tauri::AppHandle, patch: Value) -> Result<Value, String> {
    let _publication = KEY_CARD_PUBLICATION.lock().unwrap_or_else(|e| e.into_inner());
    let cfg = set_config_inner(patch)?;
    apply_tray_locale(&app, &cfg);
    Ok(cfg)
}

fn apply_tray_locale(app: &tauri::AppHandle, cfg: &Value) {
    let next = i18n::resolved_locale(cfg);
    static LAST: Mutex<Option<&'static str>> = Mutex::new(None);
    let Ok(mut last) = LAST.lock() else {
        return;
    };
    if *last == Some(next) {
        return;
    }
    *last = Some(next);
    drop(last);
    let Ok(quit) = MenuItem::with_id(app, "quit", i18n::quit_label(cfg), true, None::<&str>) else {
        return;
    };
    let Ok(menu) = Menu::with_items(app, &[&quit]) else {
        return;
    };
    if let Some(tray) = app.tray_by_id("tray") {
        let _ = tray.set_menu(Some(menu));
    }
}

/// Settings validation for "Codex session folders": the path must be
/// absolute and point at a directory that exists.
#[tauri::command]
fn check_dir(path: String) -> Result<(), String> {
    let dir = Path::new(path.trim());
    if !dir.is_absolute() {
        return Err("not an absolute path".into());
    }
    if !dir.is_dir() {
        return Err("folder does not exist".into());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Start with Windows
// ---------------------------------------------------------------------------

#[tauri::command]
fn get_autostart(app: tauri::AppHandle) -> bool {
    use tauri_plugin_autostart::ManagerExt;
    app.autolaunch().is_enabled().unwrap_or(false)
}

#[tauri::command]
fn set_autostart(app: tauri::AppHandle, enabled: bool) -> Result<(), String> {
    use tauri_plugin_autostart::ManagerExt;
    // Remember the choice so startup knows whether to re-assert it.
    let _ = set_config_inner(json!({ "autostart": enabled }));
    let manager = app.autolaunch();
    if enabled {
        manager.enable().map_err(|e| e.to_string())
    } else {
        manager.disable().map_err(|e| e.to_string())
    }
}

// ---------------------------------------------------------------------------
// Tray icon with the pinned metric drawn onto it
// ---------------------------------------------------------------------------

// 4x6 pixel digit font, one nibble per row (bit 3 = leftmost pixel).
const DIGIT_FONT: [[u8; 6]; 10] = [
    [0x6, 0x9, 0x9, 0x9, 0x9, 0x6], // 0
    [0x2, 0x6, 0x2, 0x2, 0x2, 0x7], // 1
    [0x6, 0x9, 0x1, 0x2, 0x4, 0xF], // 2
    [0xE, 0x1, 0x6, 0x1, 0x9, 0x6], // 3
    [0x2, 0x6, 0xA, 0xF, 0x2, 0x2], // 4
    [0xF, 0x8, 0xE, 0x1, 0x9, 0x6], // 5
    [0x6, 0x8, 0xE, 0x9, 0x9, 0x6], // 6
    [0xF, 0x1, 0x2, 0x2, 0x4, 0x4], // 7
    [0x6, 0x9, 0x6, 0x9, 0x9, 0x6], // 8
    [0x6, 0x9, 0x9, 0x7, 0x1, 0x6], // 9
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TrayInk {
    foreground: [u8; 4],
    outline: [u8; 4],
}

const TRAY_INK_LIGHT: TrayInk = TrayInk {
    foreground: [20, 24, 33, 255],
    outline: [255, 255, 255, 220],
};
const TRAY_INK_DARK: TrayInk = TrayInk {
    foreground: [255, 255, 255, 255],
    outline: [0, 0, 0, 200],
};
const TRAY_INK_FALLBACK: TrayInk = TrayInk {
    foreground: [255, 255, 255, 255],
    outline: [0, 0, 0, 230],
};

fn tray_ink_for_theme(light: Option<u32>) -> TrayInk {
    match light {
        Some(1) => TRAY_INK_LIGHT,
        Some(0) => TRAY_INK_DARK,
        _ => TRAY_INK_FALLBACK,
    }
}

#[cfg(windows)]
fn system_uses_light_theme() -> Option<u32> {
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
        REG_DWORD, REG_VALUE_TYPE,
    };

    // Read once per redraw; a successful open always has one matching close.
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            windows_core::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            None,
            KEY_READ,
            &mut key,
        ) != ERROR_SUCCESS
        {
            return None;
        }
        let mut kind = REG_VALUE_TYPE::default();
        let mut bytes = [0u8; 4];
        let mut len = bytes.len() as u32;
        let result = RegQueryValueExW(
            key,
            windows_core::w!("SystemUsesLightTheme"),
            None,
            Some(&mut kind),
            Some(bytes.as_mut_ptr()),
            Some(&mut len),
        );
        let _ = RegCloseKey(key);
        (result == ERROR_SUCCESS && kind == REG_DWORD && len == 4)
            .then(|| u32::from_le_bytes(bytes))
    }
}

#[cfg(not(windows))]
fn system_uses_light_theme() -> Option<u32> {
    None
}

/// Renders one or two numbers (0-100) on a 32x32 RGBA tray icon.
fn draw_tray_numbers_with(values: &[u32], ink: TrayInk) -> Vec<u8> {
    const SIZE: usize = 32;
    let scale = 2usize;
    let glyph_w = 4 * scale;
    let gap = scale;

    let mut mask = [false; SIZE * SIZE];
    let rows: &[usize] = if values.len() >= 2 { &[1, 18] } else { &[10] };

    for (value, y0) in values.iter().zip(rows) {
        let digits: Vec<usize> = value
            .to_string()
            .chars()
            .filter_map(|c| c.to_digit(10).map(|d| d as usize))
            .collect();
        let text_w = digits.len() * glyph_w + digits.len().saturating_sub(1) * gap;
        let x0 = (SIZE.saturating_sub(text_w)) / 2;

        for (i, d) in digits.iter().enumerate() {
            let gx = x0 + i * (glyph_w + gap);
            for (row, bits) in DIGIT_FONT[*d].iter().enumerate() {
                for col in 0..4 {
                    if bits & (0x8 >> col) != 0 {
                        for sy in 0..scale {
                            for sx in 0..scale {
                                let x = gx + col * scale + sx;
                                let y = y0 + row * scale + sy;
                                if x < SIZE && y < SIZE {
                                    mask[y * SIZE + x] = true;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let mut rgba = vec![0u8; SIZE * SIZE * 4];
    // Outline anywhere adjacent to a text pixel.
    for y in 0..SIZE {
        for x in 0..SIZE {
            if mask[y * SIZE + x] {
                continue;
            }
            let near = (-1i32..=1).any(|dy| {
                (-1i32..=1).any(|dx| {
                    let nx = x as i32 + dx;
                    let ny = y as i32 + dy;
                    nx >= 0
                        && ny >= 0
                        && (nx as usize) < SIZE
                        && (ny as usize) < SIZE
                        && mask[ny as usize * SIZE + nx as usize]
                })
            });
            if near {
                let p = (y * SIZE + x) * 4;
                rgba[p..p + 4].copy_from_slice(&ink.outline);
            }
        }
    }
    for y in 0..SIZE {
        for x in 0..SIZE {
            if mask[y * SIZE + x] {
                let p = (y * SIZE + x) * 4;
                rgba[p..p + 4].copy_from_slice(&ink.foreground);
            }
        }
    }
    rgba
}

/// Halloween window: Oct 20 - Nov 7, recurring yearly.
fn halloween_window(d: chrono::NaiveDate) -> bool {
    use chrono::Datelike;
    (d.month() == 10 && d.day() >= 20) || (d.month() == 11 && d.day() <= 7)
}

/// Local calendar dates, including both ends. Christmas spans New Year.
fn season_window(d: chrono::NaiveDate) -> Option<&'static str> {
    use chrono::Datelike;
    if halloween_window(d) {
        Some("halloween")
    } else if (d.month() == 12 && d.day() >= 15) || (d.month() == 1 && d.day() <= 2) {
        Some("christmas")
    } else {
        None
    }
}

/// The active seasonal theme, if any. `seasonalThemes` defaults on;
/// an explicit false disables it.
pub(crate) fn active_season(cfg: &Value, today: chrono::NaiveDate) -> Option<&'static str> {
    if cfg.get("seasonalThemes").and_then(|v| v.as_bool()) == Some(false) {
        return None;
    }
    season_window(today)
}

fn season_now() -> Option<&'static str> {
    active_season(
        &config_with_defaults(load_config()),
        chrono::Local::now().date_naive(),
    )
}

/// The sidebar toggle stays available during the season even when switched off.
#[tauri::command]
fn season_window_now() -> Option<&'static str> {
    season_window(chrono::Local::now().date_naive())
}

fn tray_ink(light: Option<u32>, season: Option<&str>) -> TrayInk {
    let mut ink = tray_ink_for_theme(light);
    ink.foreground = match season {
        Some("halloween") => [251, 146, 60, 255],
        Some("christmas") if light == Some(1) => [6, 100, 70, 255],
        Some("christmas") => [114, 230, 176, 255],
        _ => ink.foreground,
    };
    ink
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
    let (r, g, b) = (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let l = (max + min) / 2.0;
    let d = max - min;
    if d == 0.0 {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if max == r {
        ((g - b) / d + if g < b { 6.0 } else { 0.0 }) * 60.0
    } else if max == g {
        ((b - r) / d + 2.0) * 60.0
    } else {
        ((r - g) / d + 4.0) * 60.0
    };
    (h, s, l)
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (u8, u8, u8) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - ((hp % 2.0) - 1.0).abs());
    let (r, g, b) = if hp < 1.0 {
        (c, x, 0.0)
    } else if hp < 2.0 {
        (x, c, 0.0)
    } else if hp < 3.0 {
        (0.0, c, x)
    } else if hp < 4.0 {
        (0.0, x, c)
    } else if hp < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let m = l - c / 2.0;
    (
        ((r + m) * 255.0).round() as u8,
        ((g + m) * 255.0).round() as u8,
        ((b + m) * 255.0).round() as u8,
    )
}

/// Match the shared-card footer: recolor only the blue in the Pane logo.
fn seasonal_recolor(rgba: &[u8], hue: f64) -> Vec<u8> {
    let mut out = rgba.to_vec();
    for px in out.chunks_exact_mut(4) {
        if px[3] == 0 {
            continue;
        }
        let (h, s, l) = rgb_to_hsl(px[0], px[1], px[2]);
        if (180.0..=250.0).contains(&h) && s > 0.25 {
            let (r, g, b) = hsl_to_rgb(hue, 0.9, l * 0.75);
            px[0] = r;
            px[1] = g;
            px[2] = b;
        }
    }
    out
}

fn apply_main_tray_projection(
    app: &tauri::AppHandle,
    projection: &tray_projection::MainTrayProjection,
) -> Result<(), String> {
    let tray = app
        .tray_by_id("tray")
        .ok_or_else(|| "main tray icon is unavailable".to_string())?;
    tray.set_tooltip(Some(&projection.tooltip))
        .map_err(|error| format!("set main tray tooltip: {error}"))?;
    let season = season_now();
    match projection.icon_mode {
        tray_projection::MainTrayIconMode::Logo => {
            let default = app
                .default_window_icon()
                .ok_or_else(|| "default Pane icon is unavailable".to_string())?;
            static HALLOWEEN: OnceLock<Vec<u8>> = OnceLock::new();
            static CHRISTMAS: OnceLock<Vec<u8>> = OnceLock::new();
            let seasonal = match season {
                Some("halloween") => Some((&HALLOWEEN, 25.0)),
                Some("christmas") => Some((&CHRISTMAS, 153.0)),
                _ => None,
            };
            let icon = if let Some((cache, hue)) = seasonal {
                let bytes = cache.get_or_init(|| seasonal_recolor(default.rgba(), hue));
                tauri::image::Image::new_owned(bytes.clone(), default.width(), default.height())
            } else {
                default.clone()
            };
            tray.set_icon(Some(icon))
                .map_err(|error| format!("set main tray logo: {error}"))?;
        }
        tray_projection::MainTrayIconMode::Numbers => {
            let icon = tauri::image::Image::new_owned(
                draw_tray_numbers_with(
                    &projection.remaining_percentages,
                    tray_ink(system_uses_light_theme(), season),
                ),
                32,
                32,
            );
            tray.set_icon(Some(icon))
                .map_err(|error| format!("set main tray numbers: {error}"))?;
        }
    }
    if let Ok(mut slot) = last_main_tray().lock() {
        slot.lefts = projection.remaining_percentages.clone();
        slot.tooltip = projection.tooltip.clone();
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Mac-style tray strip: a [provider logo][live numbers] icon pair per
// selected provider. The UI rasterizes each SVG logo to 32x32 RGBA (the
// webview already has the icons) and sends the pixels here.
// ---------------------------------------------------------------------------

struct LastMainTray {
    lefts: Vec<u32>,
    tooltip: String,
}

fn last_main_tray() -> &'static Mutex<LastMainTray> {
    static S: OnceLock<Mutex<LastMainTray>> = OnceLock::new();
    S.get_or_init(|| {
        Mutex::new(LastMainTray {
            lefts: Vec::new(),
            tooltip: String::from("Pane"),
        })
    })
}

fn last_strip() -> &'static Mutex<Vec<StripEntry>> {
    static S: OnceLock<Mutex<Vec<StripEntry>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Vec::new()))
}

fn tray_strip_apply_lock() -> &'static tauri::async_runtime::Mutex<()> {
    static LOCK: OnceLock<tauri::async_runtime::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tauri::async_runtime::Mutex::new(()))
}

#[derive(Clone, serde::Deserialize)]
struct StripEntry {
    id: String,
    logo: Vec<u8>, // 32x32 RGBA
    values: Vec<u32>,
    tooltip: String,
}

/// Every provider family that may appear in the tray strip. Frontend
/// strip ids are validated against this before becoming tray icon ids,
/// including `family@account` cards. Stale family-level strip icons are
/// removed for exactly this set.
const STRIP_PROVIDER_IDS: [&str; 24] = [
    "claude",
    "codex",
    "opencode",
    "copilot",
    "grok",
    "devin",
    "droid",
    "minimax",
    "openrouter",
    "zai",
    "antigravity",
    "deepseek",
    "moonshot",
    "elevenlabs",
    "ollama",
    "codebuff",
    "kilo",
    "aihubmix",
    "qwen",
    "hermes",
    "kimi",
    "onenewapi",
    "sub2api",
    "stepfun",
];

async fn update_tray_strip(app: tauri::AppHandle, entries: Vec<StripEntry>) -> Result<(), String> {
    validate_strip_entries(&entries)?;
    let _guard = tray_strip_apply_lock().lock().await;
    let previous = last_strip()
        .lock()
        .map(|slot| slot.clone())
        .unwrap_or_default();
    let reset_ids = strip_reset_ids(&previous, &entries);
    let rebuild_order = !reset_ids.is_empty();
    let result = apply_tray_strip(
        app.clone(),
        entries.clone(),
        reset_ids,
        rebuild_order,
    )
    .await;
    if result.is_err() {
        if clear_tray_strip_icons(app, &previous, &entries)
            .await
            .is_ok()
        {
            if let Ok(mut slot) = last_strip().lock() {
                slot.clear();
            }
        }
        return result;
    }
    let Ok(mut slot) = last_strip().lock() else {
        return result;
    };
    commit_strip_state_after_apply(&mut slot, &entries, result)
}

fn commit_strip_state_after_apply(
    current: &mut Vec<StripEntry>,
    next: &[StripEntry],
    result: Result<(), String>,
) -> Result<(), String> {
    result?;
    *current = next.to_vec();
    Ok(())
}

fn strip_is_active(strip_ok: bool, entries: &[StripEntry]) -> bool {
    strip_ok && !entries.is_empty()
}

fn strip_icon_ids_to_clear(known: &[StripEntry], attempted: &[StripEntry]) -> Vec<String> {
    let mut ids: Vec<String> = STRIP_PROVIDER_IDS
        .iter()
        .map(|id| (*id).to_string())
        .collect();
    for entry in known.iter().chain(attempted) {
        if !ids.iter().any(|seen| seen == &entry.id) {
            ids.push(entry.id.clone());
        }
    }
    ids
}

#[tauri::command]
async fn sync_tray_surfaces(
    app: tauri::AppHandle,
    snapshots: Vec<providers::Snapshot>,
    projection: tray_projection::TrayProjectionConfig,
    entries: Vec<StripEntry>,
) -> Result<(), String> {
    let strip_result = update_tray_strip(app.clone(), entries.clone()).await;
    let main = tray_projection::project_main_tray(
        &snapshots,
        &projection,
        strip_is_active(strip_result.is_ok(), &entries),
    );
    let main_result = apply_main_tray_projection(&app, &main);
    match (main_result, strip_result) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Err(main_error), Err(strip_error)) => Err(format!("{main_error}; {strip_error}")),
    }
}

fn validate_strip_entries(entries: &[StripEntry]) -> Result<(), String> {
    if entries.len() > 4 {
        return Err("tray strip accepts at most 4 providers".into());
    }
    for (index, entry) in entries.iter().enumerate() {
        if !strip_provider_id_is_allowed(&entry.id) {
            return Err(format!("invalid tray strip provider id: {}", entry.id));
        }
        if entries[..index].iter().any(|seen| seen.id == entry.id) {
            return Err(format!("duplicate tray strip provider id: {}", entry.id));
        }
        if entry.logo.len() != 32 * 32 * 4 {
            return Err(format!("invalid tray strip logo for {}", entry.id));
        }
        if entry.values.is_empty() || entry.values.len() > 2 {
            return Err(format!("invalid tray strip values for {}", entry.id));
        }
    }
    Ok(())
}

fn strip_provider_id_is_allowed(id: &str) -> bool {
    match id.split_once('@') {
        None => STRIP_PROVIDER_IDS.contains(&id),
        Some((family, account)) => {
            STRIP_PROVIDER_IDS.contains(&family)
                && !account.is_empty()
                && account
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
        }
    }
}

fn strip_tray_key(id: &str) -> String {
    id.replace('@', "--")
}

fn strip_reset_ids(previous: &[StripEntry], next: &[StripEntry]) -> Vec<String> {
    let same_order = previous.len() == next.len()
        && previous.iter().zip(next).all(|(old, new)| old.id == new.id);
    if same_order {
        return Vec::new();
    }

    let mut ids = Vec::new();
    for entry in previous.iter().chain(next) {
        if !ids.contains(&entry.id) {
            ids.push(entry.id.clone());
        }
    }
    ids
}

fn strip_entry_application_order(entries: &[StripEntry], rebuild_order: bool) -> Vec<&StripEntry> {
    let mut ordered: Vec<&StripEntry> = entries.iter().collect();
    if rebuild_order {
        // Windows inserts each new tray icon to the left. Rebuild Provider
        // pairs from right to left so their visible order matches providerOrder.
        ordered.reverse();
    }
    ordered
}

async fn clear_tray_strip_icons(
    app: tauri::AppHandle,
    known: &[StripEntry],
    attempted: &[StripEntry],
) -> Result<(), String> {
    let ids = strip_icon_ids_to_clear(known, attempted);
    let handle = app.clone();
    let (sender, mut receiver) = tauri::async_runtime::channel(1);
    app.run_on_main_thread(move || {
        for id in &ids {
            let key = strip_tray_key(id);
            handle.remove_tray_by_id(&format!("strip-logo-{key}"));
            handle.remove_tray_by_id(&format!("strip-num-{key}"));
        }
        let _ = sender.blocking_send(());
    })
    .map_err(|error| error.to_string())?;
    receiver
        .recv()
        .await
        .ok_or_else(|| "tray strip clear ended before reporting a result".to_string())
}

async fn apply_tray_strip(
    app: tauri::AppHandle,
    entries: Vec<StripEntry>,
    reset_ids: Vec<String>,
    rebuild_order: bool,
) -> Result<(), String> {
    let handle = app.clone();
    let (sender, mut receiver) = tauri::async_runtime::channel(1);
    app.run_on_main_thread(move || {
        let result = (|| -> Result<(), String> {
            // Removal returns None when an icon is already absent; that is
            // the desired end state rather than an update failure.
            for id in STRIP_PROVIDER_IDS {
                if !entries.iter().any(|entry| entry.id == id) {
                    handle.remove_tray_by_id(&format!("strip-logo-{id}"));
                    handle.remove_tray_by_id(&format!("strip-num-{id}"));
                }
            }
            for id in &reset_ids {
                let key = strip_tray_key(id);
                handle.remove_tray_by_id(&format!("strip-logo-{key}"));
                handle.remove_tray_by_id(&format!("strip-num-{key}"));
            }

            let ink = tray_ink(system_uses_light_theme(), season_now());
            for entry in strip_entry_application_order(&entries, rebuild_order) {
                let tray_key = strip_tray_key(&entry.id);
                let logo_id = format!("strip-logo-{tray_key}");
                let num_id = format!("strip-num-{tray_key}");
                let logo_icon = tauri::image::Image::new_owned(entry.logo.clone(), 32, 32);
                let num_icon =
                    tauri::image::Image::new_owned(draw_tray_numbers_with(&entry.values, ink), 32, 32);
                let tooltip = entry.tooltip.clone();

                let new_trays = if let Some(tray) = handle.tray_by_id(&num_id) {
                    tray.set_icon(Some(num_icon))
                        .map_err(|error| format!("set {} strip numbers: {error}", entry.id))?;
                    tray.set_tooltip(Some(&tooltip))
                        .map_err(|error| format!("set {} strip tooltip: {error}", entry.id))?;
                    if let Some(logo_tray) = handle.tray_by_id(&logo_id) {
                        logo_tray.set_tooltip(Some(&tooltip)).map_err(|error| {
                            format!("set {} strip logo tooltip: {error}", entry.id)
                        })?;
                        Vec::new()
                    } else {
                        vec![(logo_id, logo_icon)]
                    }
                } else {
                    vec![(num_id, num_icon), (logo_id, logo_icon)]
                };

                // New pairs are numbers first: Windows inserts each new tray
                // icon to the left, yielding "logo | numbers" on screen.
                for (tray_id, icon) in new_trays {
                    TrayIconBuilder::with_id(tray_id)
                        .icon(icon)
                        .tooltip(&tooltip)
                        .show_menu_on_left_click(false)
                        .on_tray_icon_event(|tray, event| {
                            if let TrayIconEvent::Click {
                                button: MouseButton::Left,
                                button_state: MouseButtonState::Up,
                                position,
                                ..
                            } = event
                            {
                                toggle_popover(tray.app_handle(), position);
                            }
                        })
                        .build(&handle)
                        .map_err(|error| format!("build {} strip icon: {error}", entry.id))?;
                }
            }
            Ok(())
        })();
        let _ = sender.blocking_send(result);
    })
    .map_err(|error| error.to_string())?;
    receiver
        .recv()
        .await
        .ok_or_else(|| "tray strip update ended before reporting a result".to_string())?
}

// ---------------------------------------------------------------------------
// Usage fetching
// ---------------------------------------------------------------------------

/// A provider that just failed gets benched briefly instead of being
/// re-probed on every refresh: 60s for ordinary errors, 5 minutes for rate
/// limits (hammering a 429 makes it worse — learned that the hard way).
struct FailState {
    until_ms: i64,
    note: String,
}

fn fail_state() -> &'static Mutex<HashMap<String, FailState>> {
    static STATE: OnceLock<Mutex<HashMap<String, FailState>>> = OnceLock::new();
    STATE.get_or_init(Default::default)
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
struct CachedSnap {
    at: i64,
    snap: providers::Snapshot,
}

fn last_ok() -> &'static Mutex<HashMap<String, CachedSnap>> {
    static LAST_OK: OnceLock<Mutex<HashMap<String, CachedSnap>>> = OnceLock::new();
    LAST_OK.get_or_init(|| {
        // Tests never read the user's real cache: cards cached on the
        // machine running them would leak into key-change assertions.
        if cfg!(test) {
            return Mutex::new(HashMap::new());
        }
        let cache_file = providers::config_dir().join("last_snapshots.json");
        let loaded = std::fs::read_to_string(&cache_file)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        Mutex::new(loaded)
    })
}

fn persist_last_ok_at(
    path: &std::path::Path,
    map: &HashMap<String, CachedSnap>,
) -> Result<(), String> {
    let serialized =
        serde_json::to_string(map).map_err(|e| format!("serialize snapshot cache: {e}"))?;
    let parent = path
        .parent()
        .ok_or_else(|| "snapshot cache path has no parent".to_string())?;
    std::fs::create_dir_all(parent).map_err(|e| format!("create snapshot cache dir: {e}"))?;
    std::fs::write(path, serialized).map_err(|e| format!("write snapshot cache: {e}"))
}

// Thread-local, not global: a process-wide one-shot flag gets stolen by
// whichever parallel test calls persist_last_ok inside the injecting
// test's store -> consume window, failing BOTH tests at once.
#[cfg(test)]
thread_local! {
    static TEST_PERSIST_LAST_OK_FAIL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
static SNAPSHOT_CACHE_NEEDS_FLUSH: AtomicBool = AtomicBool::new(false);

fn persist_last_ok(map: &HashMap<String, CachedSnap>) -> Result<(), String> {
    #[cfg(test)]
    if TEST_PERSIST_LAST_OK_FAIL.with(|fail| fail.replace(false)) {
        SNAPSHOT_CACHE_NEEDS_FLUSH.store(true, Ordering::Release);
        return Err("test: persist last_ok failed".into());
    }
    if cfg!(test) {
        SNAPSHOT_CACHE_NEEDS_FLUSH.store(false, Ordering::Release);
        return Ok(());
    }
    let cache_file = providers::config_dir().join("last_snapshots.json");
    let result = persist_last_ok_at(&cache_file, map);
    SNAPSHOT_CACHE_NEEDS_FLUSH.store(result.is_err(), Ordering::Release);
    result
}

fn forget_provider_snapshots(ids: &[String]) -> Result<(), String> {
    forget_provider_snapshots_inner(ids, SnapshotClear::All)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SnapshotClear {
    All,
    ApiKey,
}

fn key_owns_snapshot(id: &str, cached: &CachedSnap) -> bool {
    // A verified Code login is independent of the Settings key. Its
    // fingerprint is still checked on every restore, including startup.
    id != "minimax" || !matches!(
        cached.snap.minimax_source, Some(providers::minimax::QuotaSource::Code(_))
    )
}

/// Clear publications, fail-state and alerts even if a disk write fails.
/// Key changes also rewrite the file on retry when memory is already clean.
fn forget_provider_snapshots_inner(
    ids: &[String],
    scope: SnapshotClear,
) -> Result<(), String> {
    let mut map = last_ok().lock().unwrap();
    let mut next = map.clone();
    let mut changed = false;
    for id in ids {
        if scope == SnapshotClear::ApiKey && next.get(id).is_some_and(|c| !key_owns_snapshot(id, c)) {
            continue;
        }
        changed |= next.remove(id).is_some();
    }
    *map = next.clone();
    drop(map);
    let mut failures = fail_state().lock().unwrap();
    for id in ids {
        failures.remove(id);
        alerts::forget_snapshot(id);
    }
    httpapi::forget_snapshots(ids);
    if changed || scope == SnapshotClear::ApiKey {
        persist_last_ok(&next)?;
    }
    Ok(())
}

fn forget_provider_snapshot(id: &str) -> Result<(), String> {
    forget_provider_snapshots(&[id.to_string()])
}

fn forget_onenewapi_key_ids(key_ids: impl IntoIterator<Item = String>) -> Result<(), String> {
    let snapshot_ids: Vec<String> = key_ids
        .into_iter()
        .map(|key_id| format!("onenewapi@{key_id}"))
        .collect();
    forget_provider_snapshots(&snapshot_ids)
}

fn onenewapi_snapshot_ids(key_ids: &[String]) -> Vec<String> {
    key_ids.iter().map(|id| format!("onenewapi@{id}")).collect()
}

fn sub2api_snapshot_ids(key_ids: &[String]) -> Vec<String> {
    key_ids.iter().map(|id| format!("sub2api@{id}")).collect()
}

fn forget_sub2api_key_ids(key_ids: impl IntoIterator<Item = String>) -> Result<(), String> {
    forget_provider_snapshots(&sub2api_snapshot_ids(&key_ids.into_iter().collect::<Vec<_>>()))
}

fn purge_sub2api_cards(key_ids: &[String]) -> Result<(), String> {
    let ids = sub2api_snapshot_ids(key_ids);
    let restore = persist_key_cards_config_purge(&ids)?;
    if let Err(error) = forget_provider_snapshots(&ids) {
        return match restore_key_cards_config_purge(restore) {
            Ok(()) => Err(error),
            Err(restore_error) => Err(format!("{error}; restore card settings failed: {restore_error}")),
        };
    }
    Ok(())
}

fn sub2api_after_site_save(
    previous: &providers::sub2api::SiteDto,
    site: &providers::sub2api::SiteDto,
) -> Result<(), String> {
    if site.base_url == previous.base_url && site.name != previous.name {
        let renames = site.keys.iter().map(|key| (
            format!("sub2api@{}", key.id), format!("{} · {}", site.name, key.label),
        )).collect::<Vec<_>>();
        rename_cached_snapshots(&renames)?;
    }
    Ok(())
}

/// A cached extra-account card (`minimax@…`) is only painted while its
/// account is still saved; the main `minimax` card is never filtered here.
fn cached_minimax_id_is_configured(id: &str, configured: &HashSet<String>) -> bool {
    !providers::minimax_accounts::is_account_card(id) || configured.contains(id)
}

fn cached_onenewapi_id_is_configured(id: &str, configured: &HashSet<String>) -> bool {
    family_of(id) != "onenewapi" || configured.contains(id)
}

fn retain_current_key_card_results(
    all: &mut Vec<providers::Snapshot>,
    expected: &HashMap<String, u64>,
    current: &HashMap<String, u64>,
) -> Vec<String> {
    let stale: Vec<String> = all
        .iter()
        .filter(|snapshot| {
            is_credential_scoped_card(&snapshot.id)
                && expected.get(&snapshot.id) != current.get(&snapshot.id)
        })
        .map(|snapshot| snapshot.id.clone())
        .collect();
    let stale_set: HashSet<&str> = stale.iter().map(String::as_str).collect();
    all.retain(|snapshot| !stale_set.contains(snapshot.id.as_str()));
    stale
}

/// The "current" side of the generation check: one map covering every
/// credential-scoped snapshot in the batch. Built from the same id
/// universe as the expected side — if this ever narrows back to managed
/// cards only, every plain provider's `Some(0)` would compare unequal to
/// a missing entry and each refresh would silently drop its results.
fn current_credential_scoped_generations(all: &[providers::Snapshot]) -> HashMap<String, u64> {
    key_card_snapshot_generations(
        all.iter()
            .filter(|snapshot| is_credential_scoped_card(&snapshot.id))
            .map(|snapshot| snapshot.id.clone()),
    )
}

static KEY_CARD_MUTATION_GENERATION: AtomicU64 = AtomicU64::new(0);
static KEY_CARD_ACTIVE_MUTATIONS: AtomicU64 = AtomicU64::new(0);
static KEY_CARD_SNAPSHOT_GENERATIONS: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
// Serialize only cache/publication and local mutations, never network requests.
static KEY_CARD_PUBLICATION: Mutex<()> = Mutex::new(());

fn key_card_mutation_generation() -> u64 {
    KEY_CARD_MUTATION_GENERATION.load(Ordering::Acquire)
}

fn key_card_snapshot_generations(ids: impl IntoIterator<Item = String>) -> HashMap<String, u64> {
    let generations = KEY_CARD_SNAPSHOT_GENERATIONS
        .get_or_init(Default::default)
        .lock()
        .unwrap();
    ids.into_iter()
        .map(|id| {
            let generation = generations.get(&id).copied().unwrap_or(0);
            (id, generation)
        })
        .collect()
}

fn bump_key_card_snapshot_generations(ids: &[String]) {
    let mut generations = KEY_CARD_SNAPSHOT_GENERATIONS
        .get_or_init(Default::default)
        .lock()
        .unwrap();
    for id in ids {
        *generations.entry(id.clone()).or_default() += 1;
    }
}

struct KeyCardMutationGuard {
    snapshot_ids: Vec<String>,
    _publication: std::sync::MutexGuard<'static, ()>,
}

impl KeyCardMutationGuard {
    fn begin(snapshot_ids: Vec<String>) -> Self {
        let publication = KEY_CARD_PUBLICATION.lock().unwrap_or_else(|e| e.into_inner());
        KEY_CARD_ACTIVE_MUTATIONS.fetch_add(1, Ordering::AcqRel);
        bump_key_card_snapshot_generations(&snapshot_ids);
        KEY_CARD_MUTATION_GENERATION.fetch_add(1, Ordering::AcqRel);
        Self { snapshot_ids, _publication: publication }
    }

    fn track(&mut self, snapshot_ids: Vec<String>) {
        bump_key_card_snapshot_generations(&snapshot_ids);
        self.snapshot_ids.extend(snapshot_ids);
    }
}

impl Drop for KeyCardMutationGuard {
    fn drop(&mut self) {
        bump_key_card_snapshot_generations(&self.snapshot_ids);
        KEY_CARD_MUTATION_GENERATION.fetch_add(1, Ordering::AcqRel);
        KEY_CARD_ACTIVE_MUTATIONS.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Strip deleted key cards from config, preserving their family choices.
/// Returns only changed config fields.
fn purge_key_cards_from_config(cfg: &mut Value, snapshot_ids: &[String]) -> Value {
    if snapshot_ids.is_empty() {
        return json!({});
    }
    let drop: HashSet<&str> = snapshot_ids.iter().map(String::as_str).collect();
    let mut patch = serde_json::Map::new();

    if let Some(arr) = cfg.get_mut("disabled").and_then(Value::as_array_mut) {
        let before = arr.len();
        arr.retain(|v| v.as_str().map(|s| !drop.contains(s)).unwrap_or(true));
        if arr.len() != before {
            patch.insert("disabled".into(), Value::Array(arr.clone()));
        }
    }

    let mut layout_changed = false;
    if let Some(layout) = cfg.get_mut("layout").and_then(Value::as_object_mut) {
        if let Some(order) = layout
            .get_mut("providerOrder")
            .and_then(Value::as_array_mut)
        {
            let before = order.len();
            order.retain(|v| v.as_str().map(|s| !drop.contains(s)).unwrap_or(true));
            layout_changed |= order.len() != before;
        }
        if let Some(providers) = layout.get_mut("providers").and_then(Value::as_object_mut) {
            for id in snapshot_ids {
                layout_changed |= providers.remove(id).is_some();
            }
        }
    }
    if layout_changed {
        if let Some(layout) = cfg.get("layout") {
            patch.insert("layout".into(), layout.clone());
        }
    }

    let pinned_hit = cfg
        .get("pinned")
        .and_then(|p| p.get("provider"))
        .and_then(Value::as_str)
        .is_some_and(|p| drop.contains(p));
    if pinned_hit {
        cfg["pinned"] = Value::Null;
        patch.insert("pinned".into(), Value::Null);
    }

    if let Some(arr) = cfg.get_mut("trayProviders").and_then(Value::as_array_mut) {
        let before = arr.len();
        arr.retain(|v| v.as_str().map(|s| !drop.contains(s)).unwrap_or(true));
        if arr.len() != before {
            patch.insert("trayProviders".into(), Value::Array(arr.clone()));
        }
    }

    Value::Object(patch)
}

fn key_cards_purge_restore_patch(original: &Value, purge_patch: &Value) -> Value {
    let mut restore = serde_json::Map::new();
    if let Some(obj) = purge_patch.as_object() {
        for key in obj.keys() {
            restore.insert(key.clone(), original.get(key).cloned().unwrap_or(Value::Null));
        }
    }
    Value::Object(restore)
}

fn persist_key_cards_config_purge(snapshot_ids: &[String]) -> Result<Value, String> {
    // Tests must not rewrite the developer's real config.json.
    if cfg!(test) {
        return Ok(json!({}));
    }
    let mut cfg = config_with_defaults(load_config());
    let original = cfg.clone();
    let patch = purge_key_cards_from_config(&mut cfg, snapshot_ids);
    let restore = key_cards_purge_restore_patch(&original, &patch);
    if patch.as_object().is_some_and(|o| !o.is_empty()) {
        set_config_inner(patch)?;
    }
    Ok(restore)
}

fn restore_key_cards_config_purge(restore: Value) -> Result<(), String> {
    if restore.as_object().map(|o| o.is_empty()).unwrap_or(true) {
        return Ok(());
    }
    if cfg!(test) {
        return Ok(());
    }
    set_config_inner(restore).map(|_| ())
}

fn purge_onenewapi_cards(key_ids: &[String]) -> Result<(), String> {
    purge_onenewapi_cards_coordinated(
        key_ids,
        persist_key_cards_config_purge,
        |ids| forget_onenewapi_key_ids(ids.iter().cloned()),
        restore_key_cards_config_purge,
    )
}

#[cfg(test)]
fn purge_onenewapi_cards_with(
    key_ids: &[String],
    persist_config: impl FnOnce(&[String]) -> Result<(), String>,
) -> Result<(), String> {
    purge_onenewapi_cards_coordinated(
        key_ids,
        |ids| persist_config(ids).map(|()| json!({})),
        |ids| forget_onenewapi_key_ids(ids.iter().cloned()),
        |_| Ok(()),
    )
}

fn purge_onenewapi_cards_coordinated(
    key_ids: &[String],
    persist_config: impl FnOnce(&[String]) -> Result<Value, String>,
    forget: impl FnOnce(&[String]) -> Result<(), String>,
    restore_config: impl FnOnce(Value) -> Result<(), String>,
) -> Result<(), String> {
    if key_ids.is_empty() {
        return Ok(());
    }
    let restore = persist_config(&onenewapi_snapshot_ids(key_ids))?;
    if let Err(error) = forget(key_ids) {
        return match restore_config(restore) {
            Ok(()) => Err(error),
            Err(restore_error) => Err(format!(
                "{error}; restore card settings failed: {restore_error}"
            )),
        };
    }
    Ok(())
}

fn onenewapi_after_site_save(
    previous: &providers::onenewapi::SiteDto,
    site: &providers::onenewapi::SiteDto,
) -> Result<(), String> {
    if site.base_url != previous.base_url {
        return Ok(());
    }
    if site.name != previous.name {
        let renames: Vec<(String, String)> = site
            .keys
            .iter()
            .map(|key| {
                (
                    format!("onenewapi@{}", key.id),
                    format!("{} · {}", site.name, key.label),
                )
            })
            .collect();
        rename_cached_snapshots(&renames)?;
    }
    Ok(())
}

fn rename_cached_snapshot(id: &str, new_name: String) -> Result<(), String> {
    rename_cached_snapshots(&[(id.to_string(), new_name)])
}

fn rename_cached_snapshots(renames: &[(String, String)]) -> Result<(), String> {
    let mut map = last_ok().lock().unwrap();
    rename_cached_snapshots_in(&mut map, renames, persist_last_ok)?;
    httpapi::rename_snapshots(&renames.iter().cloned().collect());
    Ok(())
}

#[cfg(test)]
fn rename_cached_snapshot_in<Persist>(
    map: &mut HashMap<String, CachedSnap>,
    id: &str,
    new_name: String,
    persist: Persist,
) -> Result<(), String>
where
    Persist: FnOnce(&HashMap<String, CachedSnap>) -> Result<(), String>,
{
    rename_cached_snapshots_in(map, &[(id.to_string(), new_name)], persist)
}

fn rename_cached_snapshots_in<Persist>(
    map: &mut HashMap<String, CachedSnap>,
    renames: &[(String, String)],
    persist: Persist,
) -> Result<(), String>
where
    Persist: FnOnce(&HashMap<String, CachedSnap>) -> Result<(), String>,
{
    let mut next = map.clone();
    let mut changed = false;
    for (id, new_name) in renames {
        if let Some(entry) = next.get_mut(id) {
            if entry.snap.name != *new_name {
                entry.snap.name = new_name.clone();
                changed = true;
            }
        }
    }
    if changed {
        persist(&next)?;
        *map = next;
    }
    Ok(())
}

/// The provider family of a card id: "claude@ab12cd34" → "claude". The only
/// spelling allowed to leave the machine in telemetry.
fn family_of(id: &str) -> String {
    id.split('@').next().unwrap_or(id).to_string()
}

/// Telemetry boundary for starred metrics: labels arrive from user config,
/// but some providers build them from server data (claude formats
/// "{display_name} weekly" from the usage API). Telemetry promises stable
/// IDs only, so a label ships verbatim only with a conservative ID shape;
/// anything else folds into one fixed "other" bucket.
fn telemetry_starred_id(family: &str, label: &str) -> String {
    if is_stable_metric_label(label) {
        format!("{family}/{label}")
    } else {
        "other".to_string()
    }
}

/// Conservative stable-ID shape: short ASCII (alnum, space, `. _ - %`), no
/// version-like digit runs ("4.8"), no lowercase slug tokens with digits
/// ("sonnet-4") — both are server-derived model names, not stable IDs.
fn is_stable_metric_label(label: &str) -> bool {
    if label.is_empty() || label.len() > 32 {
        return false;
    }
    if !label
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'.' | b'_' | b'-' | b'%'))
    {
        return false;
    }
    for w in label.as_bytes().windows(3) {
        if w[0].is_ascii_digit() && w[1] == b'.' && w[2].is_ascii_digit() {
            return false;
        }
    }
    !label.split_whitespace().any(|tok| {
        tok.contains('-')
            && tok.bytes().any(|b| b.is_ascii_digit())
            && !tok.bytes().any(|b| b.is_ascii_uppercase())
    })
}

fn is_managed_key_card(id: &str) -> bool {
    matches!(family_of(id).as_str(), "onenewapi" | "sub2api")
}

/// The plain API-key providers set_api_key accepts, in
/// %APPDATA%\Pane\<provider>.json. Single source of truth for both the
/// save command's validation and the credential-context bookkeeping below.
const API_KEY_PROVIDERS: &[&str] = &[
    "openrouter",
    "zai",
    "minimax",
    "deepseek",
    "moonshot",
    "kimi",
    "elevenlabs",
    "codebuff",
    "kilo",
    "aihubmix",
    "qwen",
    "stepfun",
];

fn is_plain_api_key_provider(family: &str) -> bool {
    API_KEY_PROVIDERS.contains(&family)
}

/// Cards whose cached snapshots, cooldowns, and alerts belong to one
/// specific credential and must be dropped when that credential changes:
/// managed key cards plus the plain API-key providers. Everything else
/// (CLI-login families like claude/codex) is handled by the separate
/// cache-identity stamp, not by generations.
fn is_credential_scoped_card(id: &str) -> bool {
    let family = family_of(id);
    is_managed_key_card(id) || is_plain_api_key_provider(&family)
}

/// Snapshots to drop when this pasted key changes. Moonshot's wallet
/// folds into the Kimi card, so rotating Moonshot must also forget the
/// Kimi snapshot. Rotating only Kimi leaves the Moonshot snapshot —
/// that wallet key did not change.
fn api_key_snapshot_ids(provider: &str) -> Vec<String> {
    match provider {
        "moonshot" => vec!["moonshot".into(), "kimi".into()],
        _ => vec![provider.to_string()],
    }
}

/// Credit high-water marks belong to one pasted key. Kimi and Moonshot
/// do not share a pot — rotating Kimi must not zero Moonshot's meter.
fn api_key_baseline_ids(provider: &str) -> Vec<String> {
    vec![provider.to_string()]
}

/// Managed API families disable all their key cards together.
/// Claude/Codex extra accounts stay independent of the bare family id.
fn card_is_disabled(id: &str, disabled: &[String]) -> bool {
    // The Grok Build desktop source ("cursor") has no switch of its own —
    // it feeds the Grok card and follows that card's toggle.
    let id = if id == "cursor" { "grok" } else { id };
    // Extra MiniMax plans show on the MiniMax card and follow its switch:
    // card off means no requests for any of its keys.
    let id = if providers::minimax_accounts::is_account_card(id) { "minimax" } else { id };
    if disabled.iter().any(|d| d == id) {
        return true;
    }
    is_managed_key_card(id) && disabled.iter().any(|d| d == &family_of(id))
}

/// Backoff for a failed card fetch: a vendor-stated `retry_after_s=`
/// wins over the fixed backoff (capped at an hour) — except a zero,
/// which vendors emit when the number is unknown and which must not
/// clear the bench. Returns the bench duration and the honored
/// Retry-After (ms) for the note text.
fn bench_for_error(err: &str) -> (i64, Option<i64>) {
    let rate_limited = err.contains("429") || err.contains("rate limited");
    let retry_after_ms = err
        .split("retry_after_s=")
        .nth(1)
        .and_then(|rest| {
            rest.chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse::<i64>()
                .ok()
        })
        .filter(|s| *s > 0)
        .map(|s| (s * 1000).min(3_600_000));
    let bench_ms = retry_after_ms.unwrap_or(if rate_limited { 300_000 } else { 60_000 });
    (bench_ms, retry_after_ms)
}

// Owned id/name so dynamically discovered account cards (claude@<hash>)
// can ride the same guard as the static providers under a 'static spawn.
async fn guarded<F>(id: String, name: String, fut: F) -> providers::Snapshot
where
    F: std::future::Future<Output = providers::Snapshot>,
{
    let id = id.as_str();
    let name = name.as_str();
    // A credential rotation bumps this card's generation under the
    // publication lock. Capturing it before the request and comparing after
    // means a result that outlived its own key neither benches nor unbenches
    // the replacement's fail state (fetch_usage drops it separately).
    let expected_generation = key_card_snapshot_generations([id.to_string()])
        .get(id)
        .copied()
        .unwrap_or(0);
    let _credit_bind = CreditMeterBindGuard::begin(credit_meter_bind_ids(id));
    let now = now_ms() as i64;
    let benched = {
        let map = fail_state().lock().unwrap();
        map.get(id)
            .filter(|f| now < f.until_ms)
            .map(|f| f.note.clone())
    };
    if let Some(note) = benched {
        return providers::Snapshot::error(id, name, note);
    }
    let snap = fut.await;
    let generation_now = key_card_snapshot_generations([id.to_string()])
        .get(id)
        .copied()
        .unwrap_or(0);
    if generation_now != expected_generation {
        return snap;
    }
    let mut map = fail_state().lock().unwrap();
    if snap.status == "error" {
        let err = snap.error.clone().unwrap_or_default();
        let rate_limited = err.contains("429") || err.contains("rate limited");
        let (bench_ms, retry_after_ms) = bench_for_error(&err);
        map.insert(
            id.to_string(),
            FailState {
                until_ms: now + bench_ms,
                note: if let Some(ms) = retry_after_ms {
                    format!(
                        "rate limited — the vendor asked to wait ~{}m",
                        (ms / 60_000).max(1)
                    )
                } else if rate_limited {
                    format!("rate limited — cooling down for a few minutes ({err})")
                } else {
                    err
                },
            },
        );
    } else {
        map.remove(id);
    }
    snap
}

/// Last-good Kimi snapshot on disk. Used to skip the leftover Moonshot
/// fetch only when that card has actually painted *recently* — a
/// credentials file, or a day-old cache entry, must not hide the wallet.
fn cached_kimi_ok() -> bool {
    let path = providers::config_dir().join("last_snapshots.json");
    let Ok(raw) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
        return false;
    };
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    cached_kimi_ok_from(&doc, now_ms)
}

fn cached_kimi_ok_from(doc: &Value, now_ms: i64) -> bool {
    if doc.pointer("/kimi/snap/status").and_then(Value::as_str) != Some("ok") {
        return false;
    }
    let at = doc.pointer("/kimi/at").and_then(Value::as_i64).unwrap_or(0);
    at > 0 && now_ms.saturating_sub(at) <= SNAPSHOT_CACHE_MS
}

/// Cursor became the Grok Build desktop app (2026-11-30) and bills
/// through the same subscription as Grok, so one Grok card carries both
/// sign-ins: the Grok account's weekly pool (`grok`, the CLI login) and
/// the desktop app's plan bars (`cursor`, its state database). Each
/// source keeps its own fetch, cache entry and last-good restore; only
/// the published card is merged. A source without a sign-in contributes
/// nothing, so a CLI-only or desktop-only PC still gets the one card.
fn fold_cursor_into_grok(all: &mut Vec<providers::Snapshot>) {
    let Some(at) = all.iter().position(|s| s.id == "cursor") else {
        return;
    };
    let mut desktop = all.remove(at);
    desktop.id = "grok".into();
    desktop.name = "Grok".into();
    let Some(grok) = all.iter_mut().find(|s| s.id == "grok") else {
        all.insert(at, desktop);
        return;
    };
    match (grok.status.as_str(), desktop.status.as_str()) {
        ("ok", "ok") => {
            // A free desktop plan next to a Grok subscription: its two
            // monthly pools are not where this user's usage is counted,
            // so an untouched one stays off the card.
            let free_desktop = desktop.plan.as_deref().is_some_and(is_free_plan);
            let desktop_labels: Vec<String> =
                desktop.metrics.iter().map(|m| m.label.clone()).collect();
            let desktop_has = |label: &str| desktop_labels.iter().any(|l| l == label);
            for m in desktop.metrics {
                let idle_free_pool = free_desktop
                    && matches!(m.label.as_str(), "First-party Models" | "Other Models")
                    && m.used_percent.unwrap_or(0.0) <= 0.0;
                if !idle_free_pool && !grok.metrics.iter().any(|g| g.label == m.label) {
                    grok.metrics.push(m);
                }
            }
            // A unified account (the desktop source reports the weekly
            // pool itself) is one subscription: its plan name is the
            // plan, and its monthly additional-usage row replaces the
            // Grok side's bare cap badge.
            let unified = desktop_has("Weekly");
            if unified && desktop_has("On-demand") {
                grok.metrics.retain(|m| m.label != "Extra usage");
            }
            grok.plan = if unified {
                desktop.plan.or(grok.plan.take())
            } else {
                merged_grok_plan(grok.plan.take(), desktop.plan)
            };
            grok.stale |= desktop.stale;
            grok.attempt_failed |= desktop.attempt_failed;
            if grok.warning.is_none() {
                grok.warning = desktop.warning;
            }
            grok.fetched_at = match (grok.fetched_at, desktop.fetched_at) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        // The Grok account alone: the desktop app is absent, signed out,
        // or failing with nothing cached to show.
        ("ok", _) => {}
        // The desktop app alone carries the card.
        (_, "ok") => *grok = desktop,
        ("no_credentials", "no_credentials") => {
            grok.error = Some(
                "Grok sign-in not found. Run `grok` in a terminal, or open Grok Build and sign in."
                    .into(),
            );
        }
        // No Grok account on this PC: the desktop app's error is the
        // only thing there is to say.
        ("no_credentials", _) => *grok = desktop,
        _ => {}
    }
}

/// Plan label for the merged card: the Grok plan, plus a paid desktop
/// plan when the two accounts are still separate ("SuperGrok + Pro"). A
/// free desktop plan only shows when nothing else does.
fn merged_grok_plan(grok: Option<String>, desktop: Option<String>) -> Option<String> {
    match (grok, desktop) {
        (Some(g), Some(d)) if !is_free_plan(&d) && !g.eq_ignore_ascii_case(&d) => {
            Some(format!("{g} + {d}"))
        }
        (Some(g), _) => Some(g),
        (None, d) => d,
    }
}

/// The desktop app's free plan ("Free" from the API, "Hobby" in the docs).
fn is_free_plan(plan: &str) -> bool {
    matches!(plan.to_ascii_lowercase().as_str(), "free" | "hobby")
}

/// Reuse an expired login's last reading without ever writing the restored
/// copy back. Reset deadlines and pace projections no longer describe it.
fn frozen_minimax(
    previous: &CachedSnap,
    context: &providers::minimax::CacheContext,
    now: i64,
) -> Option<providers::Snapshot> {
    if !context.needs_refresh()
        || !context.matches_cache(&previous.snap)
        || previous.snap.status != "ok"
        || previous.snap.metrics.is_empty()
        || !(1..=now).contains(&previous.at)
    {
        return None;
    }
    let mut snap = previous.snap.clone();
    snap.fetched_at = Some(previous.at);
    snap.stale = true;
    snap.attempt_failed = true;
    snap.login_refresh_needed = false;
    for metric in &mut snap.metrics {
        metric.last_known_at = Some(previous.at);
        metric.resets_at = None;
        metric.period_ms = None;
    }
    Some(snap)
}

/// One MiniMax card for every plan. Each extra account (`minimax@<id>`,
/// a saved plan key) keeps its own fetch and cache, but its bars are
/// shown on the main MiniMax card with the account's name after the row
/// name — "5 Hours · Account 2", "Weekly · Account 2" — alongside the
/// main plan's rows, if any. Spend rows stay one set for all MiniMax
/// usage. The main snapshot keeps its plan; without a usable main
/// snapshot, a fresh `minimax` snapshot has no plan of its own.
fn fold_minimax_accounts_into_main(all: &mut Vec<providers::Snapshot>) {
    if let Some(main) = all.iter_mut().find(|s| s.id == "minimax") {
        main.minimax_source = None;
        // Alerts already saw the stale main plan. The folded UI labels
        // these rows individually, not the independently refreshed plans.
        if main.metrics.iter().any(|m| m.last_known_at.is_some()) {
            main.stale = false;
        }
    }
    let mut accounts = Vec::new();
    let mut i = 0;
    while i < all.len() {
        if providers::minimax_accounts::is_account_card(&all[i].id) {
            accounts.push(all.remove(i));
        } else {
            i += 1;
        }
    }
    if accounts.is_empty() {
        return;
    }
    let prefix_of = minimax_plan_name;
    if !all.iter().any(|s| s.id == "minimax" && s.status == "ok") {
        // Nothing signed in (or it is failing with no cache): the card
        // exists for the accounts alone. A real failure of the signed-in
        // plan stays visible as the card's note.
        let at = all.iter().position(|s| s.id == "minimax");
        let mut card = providers::Snapshot::ok("minimax", "MiniMax", None, Vec::new());
        card.fetched_at = None;
        if let Some(at) = at {
            // A working extra key shouldn't hide a lapsed MiniMax Code login.
            card.login_refresh_needed = all[at].login_refresh_needed;
            if all[at].status == "error" {
                card.warning = all[at].error.take();
                card.attempt_failed = true;
            }
            all[at] = card;
        } else {
            all.push(card);
        }
    }
    let Some(main) = all.iter_mut().find(|s| s.id == "minimax") else {
        return;
    };
    for account in accounts {
        let name = prefix_of(&account.name);
        if account.status != "ok" {
            // A key that fails with nothing cached has no bars to show.
            // One always-visible row names the plan and says why in two
            // words; the full reason is the card's note.
            let error = account.error.unwrap_or_else(|| "could not refresh".into());
            let short = if error.contains("did not accept this API key") {
                "Key not accepted"
            } else {
                "Can't refresh"
            };
            main.metrics.push(providers::Metric::text(
                &minimax_plan_row_label("Plan", &name),
                short.into(),
            ));
            if main.warning.is_none() {
                main.warning = Some(format!("{name}: {error}"));
            }
            main.attempt_failed = true;
            continue;
        }
        for mut m in account.metrics {
            m.label = minimax_plan_row_label(&m.label, &name);
            if !main.metrics.iter().any(|x| x.label == m.label) {
                main.metrics.push(m);
            }
        }
        main.stale |= account.stale;
        main.attempt_failed |= account.attempt_failed;
        if main.warning.is_none() {
            main.warning = account.warning.map(|w| format!("{name}: {w}"));
        }
        main.fetched_at = match (main.fetched_at, account.fetched_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }
}

/// "MiniMax · Work" (an extra plan's own snapshot name) → "Work".
fn minimax_plan_name(snapshot_name: &str) -> String {
    snapshot_name.strip_prefix("MiniMax · ").unwrap_or(snapshot_name).to_string()
}

/// An extra plan's row on the card: "5 Hours · Work".
fn minimax_plan_row_label(row: &str, plan: &str) -> String {
    format!("{row} · {plan}")
}

/// What the alert engine judges for MiniMax: every plan as its own
/// snapshot, with its own freshness. The folded card is stale as soon as
/// one plan is, and the engine skips stale snapshots whole — a revoked
/// key on one plan must not mute "almost out" on another. Each view keeps
/// its plan's own id, so its alert history is its own too: forgetting one
/// plan (or the card's own rows) never resets another's. Only the title
/// and row labels are the card's, for the notification text. Empty when
/// there are no extra plans (the plain snapshot list is used as is).
fn minimax_plan_alert_views(all: &[providers::Snapshot]) -> Vec<providers::Snapshot> {
    let is_plan = |s: &providers::Snapshot| providers::minimax_accounts::is_account_card(&s.id);
    if !all.iter().any(is_plan) {
        return Vec::new();
    }
    all.iter()
        .filter(|s| s.id == "minimax" || is_plan(s))
        .map(|s| {
            let mut view = s.clone();
            if is_plan(s) {
                let plan = minimax_plan_name(&s.name);
                view.name = "MiniMax".into();
                for m in &mut view.metrics {
                    m.label = minimax_plan_row_label(&m.label, &plan);
                }
            }
            view
        })
        .collect()
}

fn fold_moonshot_into_kimi(all: &mut Vec<providers::Snapshot>) {
    let Some(kimi) = all.iter().find(|s| s.id == "kimi" && s.status == "ok") else {
        return;
    };
    // Don't throw away a freshly fetched wallet just because the plan
    // card loaded. Fold only when Kimi already carries those rows, or
    // when Moonshot has nothing to show (plan-only / no_credentials).
    let kimi_has_wallet = kimi.metrics.iter().any(|m| is_kimi_wallet_label(&m.label));
    let moonshot_has_rows = all
        .iter()
        .any(|s| s.id == "moonshot" && !s.metrics.is_empty());
    if kimi_has_wallet || !moonshot_has_rows {
        all.retain(|s| s.id != "moonshot");
    }
}

fn is_kimi_wallet_label(label: &str) -> bool {
    matches!(
        label,
        "API" | "Credits used" | "Balance" | "Vouchers" | "Cash"
    )
}

fn restore_kimi_wallet_rows(current: &mut providers::Snapshot, previous: &providers::Snapshot) {
    if current.metrics.iter().any(|m| m.label == "API") {
        return;
    }
    for m in &previous.metrics {
        if is_kimi_wallet_label(&m.label) && !current.metrics.iter().any(|x| x.label == m.label) {
            current.metrics.push(m.clone());
        }
    }
}

fn restore_last_success_after_error(
    current: &mut providers::Snapshot,
    previous: &providers::Snapshot,
    age_ms: i64,
) -> bool {
    let sub2api = family_of(&current.id) == "sub2api";
    if current.status != "error" || (!sub2api && age_ms > SNAPSHOT_CACHE_MS) {
        return false;
    }
    // Droid's expired login recovers on its own the next time the user
    // opens Droid — show the last good numbers without the "Outdated"
    // badge. The benched cycle keeps the same string (guarded's note is
    // the error verbatim for non-429s), so the match still holds.
    let quiet = current.id == "droid"
        && current.error.as_deref() == Some(providers::droid::EXPIRED_MSG);
    let warning = current.error.clone();
    *current = previous.clone();
    current.attempt_failed = true;
    if !quiet && (sub2api || age_ms > STALE_GRACE_MS) {
        current.stale = true;
        current.warning = warning;
    }
    true
}

/// Old `last_snapshots.json` entries have no `fetched_at` on the snap
/// itself. The cache clock (`CachedSnap.at`) is the last success time.
fn hydrate_fetch_time(s: &mut providers::Snapshot, at: i64) {
    if s.fetched_at.is_none() {
        s.fetched_at = Some(at);
    }
}

fn evaluate_usage_alerts(
    snapshots: &[providers::Snapshot],
    cfg: &Value,
    agy_login: Option<providers::antigravity::Login>,
    agy_swapped: bool,
) -> Vec<alerts::Alert> {
    // Alert history is in memory. Comparing against cache_identities.json
    // instead would miss A -> B -> A if writing B's stamp failed.
    static ALERT_LOGIN: Mutex<Option<providers::antigravity::Login>> = Mutex::new(None);
    if let Some(login) = agy_login {
        let previous = ALERT_LOGIN.lock().unwrap_or_else(|e| e.into_inner()).replace(login);
        if agy_swapped || previous != Some(login) {
            alerts::forget_snapshot("antigravity");
        }
    }
    alerts::evaluate(snapshots, cfg)
}

/// Called by the UI. Refreshes every enabled provider at the same time and
/// returns whatever each one found — data, "not signed in", or an error.
#[tauri::command]
async fn fetch_usage(
    app: tauri::AppHandle,
    disabled: Option<Vec<String>>,
    force: Option<bool>,
) -> Vec<providers::Snapshot> {
    let cfg = config_with_defaults(load_config());
    let disabled = disabled.unwrap_or_else(|| {
        cfg.get("disabled")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    });

    // Bind the default OpenCode fingerprint to this refresh so a swap of
    // auth.json while the request is in flight cannot cache the old key's
    // numbers under the new identity.
    let opencode_identity_at_start = providers::opencode::default_identity();
    // Same guard for Droid's CLI login: a keyring re-login while the
    // request is in flight must not cache the old account's numbers.
    let droid_identity_at_start = providers::droid::default_identity();
    let agy_login = (!card_is_disabled("antigravity", &disabled))
        .then(providers::antigravity::Login::current);

    // Same guard for the capacity families: a default Claude/Codex
    // sign-in swap while the requests are in flight must not write
    // account A's usage poll into account B's quota ledger.
    let claude_tag_at_start = capacity::identity_tag("claude", "claude");
    let codex_tag_at_start = capacity::identity_tag("codex", "codex");

    // Each provider future is boxed onto the heap and spawned as its own
    // task. A single tokio::join! over 28 inlined futures builds one huge
    // combined state machine on the calling thread's stack — at 28 providers
    // that overflowed the main thread's 1 MB stack and killed the app.
    type BoxedSnap =
        std::pin::Pin<Box<dyn std::future::Future<Output = providers::Snapshot> + Send>>;
    // Disabled providers are skipped BEFORE anything is spawned — a merely
    // post-filtered provider still did all its work invisibly: network
    // calls, file reads, and in Kiro's case spawning a CLI whose own
    // auto-updater downloaded a fresh installer to %TEMP% on every refresh
    // (gigabytes within days). Futures are lazy, so building and dropping
    // a disabled entry here runs none of its code.
    let base: Vec<(&str, BoxedSnap)> = vec![
        (
            "claude",
            Box::pin(guarded(
                "claude".into(),
                "Claude".into(),
                providers::claude::snapshot(),
            )),
        ),
        (
            "codex",
            Box::pin(guarded(
                "codex".into(),
                "Codex".into(),
                providers::codex::snapshot(),
            )),
        ),
        (
            "cursor",
            Box::pin(guarded(
                "cursor".into(),
                "Grok Build".into(),
                providers::cursor::snapshot(),
            )),
        ),
        (
            "opencode",
            Box::pin(guarded(
                "opencode".into(),
                "OpenCode".into(),
                providers::opencode::snapshot(),
            )),
        ),
        (
            "copilot",
            Box::pin(guarded(
                "copilot".into(),
                "Copilot".into(),
                providers::copilot::snapshot(),
            )),
        ),
        (
            "grok",
            Box::pin(guarded(
                "grok".into(),
                "Grok".into(),
                providers::grok::snapshot(),
            )),
        ),
        (
            "devin",
            Box::pin(guarded(
                "devin".into(),
                "Devin".into(),
                providers::devin::snapshot(),
            )),
        ),
        (
            "droid",
            Box::pin(guarded(
                "droid".into(),
                "Droid".into(),
                providers::droid::snapshot(),
            )),
        ),
        (
            "minimax",
            Box::pin(guarded(
                "minimax".into(),
                "MiniMax".into(),
                providers::minimax::snapshot(),
            )),
        ),
        (
            "openrouter",
            Box::pin(guarded(
                "openrouter".into(),
                "OpenRouter".into(),
                providers::openrouter::snapshot(),
            )),
        ),
        (
            "zai",
            Box::pin(guarded(
                "zai".into(),
                "Z.ai".into(),
                providers::zai::snapshot(),
            )),
        ),
        (
            "antigravity",
            Box::pin(guarded(
                "antigravity".into(),
                "Antigravity".into(),
                providers::antigravity::snapshot(agy_login.unwrap_or_default(), force.unwrap_or(false)),
            )),
        ),
        (
            "deepseek",
            Box::pin(guarded(
                "deepseek".into(),
                "DeepSeek".into(),
                providers::deepseek::snapshot(),
            )),
        ),
        (
            "moonshot",
            Box::pin(guarded(
                "moonshot".into(),
                "Kimi API".into(),
                providers::moonshot::snapshot(),
            )),
        ),
        (
            "elevenlabs",
            Box::pin(guarded(
                "elevenlabs".into(),
                "ElevenLabs".into(),
                providers::elevenlabs::snapshot(),
            )),
        ),
        (
            "ollama",
            Box::pin(guarded(
                "ollama".into(),
                "Ollama".into(),
                providers::ollama::snapshot(),
            )),
        ),
        (
            "codebuff",
            Box::pin(guarded(
                "codebuff".into(),
                "Codebuff".into(),
                providers::codebuff::snapshot(),
            )),
        ),
        (
            "kilo",
            Box::pin(guarded(
                "kilo".into(),
                "Kilo".into(),
                providers::kilo::snapshot(),
            )),
        ),
        (
            "aihubmix",
            Box::pin(guarded(
                "aihubmix".into(),
                "AihubMix".into(),
                providers::aihubmix::snapshot(),
            )),
        ),
        (
            "qwen",
            Box::pin(guarded(
                "qwen".into(),
                "Qwen Code".into(),
                providers::qwen::snapshot(),
            )),
        ),
        (
            "hermes",
            Box::pin(guarded(
                "hermes".into(),
                "Hermes".into(),
                providers::hermes::snapshot(),
            )),
        ),
        (
            "kimi",
            Box::pin(guarded(
                "kimi".into(),
                "Kimi Code".into(),
                providers::kimi::snapshot(),
            )),
        ),
        (
            "stepfun",
            Box::pin(guarded(
                "stepfun".into(),
                "StepFun".into(),
                providers::stepfun::snapshot(),
            )),
        ),
    ];
    // Skip the leftover Moonshot fetch only when the last Kimi card
    // actually painted — a credentials file alone is not enough (expired
    // login / network blip would otherwise hide the wallet with nothing
    // to fall back to). The post-fetch retain still drops it whenever
    // this cycle's Kimi snapshot is ok.
    let kimi_card_live = cached_kimi_ok();
    let mut futs: Vec<(String, BoxedSnap)> = base
        .into_iter()
        .filter(|(id, _)| {
            *id != "moonshot"
                || !providers::kimi::has_credentials()
                || disabled.iter().any(|d| d == "kimi")
                || !kimi_card_live
        })
        .map(|(id, fut)| (id.to_string(), fut))
        .collect();
    // Extra Claude accounts (multi-login machines): each discovered config
    // dir renders its own card under a claude@<hash8> id, running the same
    // provider flow scoped to its dir. The default login keeps the bare id.
    for acct in providers::claude::discover_extra_accounts() {
        let (id, name, dir) = (acct.id, acct.name, acct.dir);
        futs.push((
            id.clone(),
            Box::pin(guarded(
                id.clone(),
                name.clone(),
                providers::claude::snapshot_at(dir, id, name),
            )),
        ));
    }
    for acct in providers::codex::discover_extra_accounts() {
        let (id, name, dir) = (acct.id, acct.name, acct.dir);
        futs.push((
            id.clone(),
            Box::pin(guarded(
                id.clone(),
                name.clone(),
                providers::codex::snapshot_at(dir, id, name),
            )),
        ));
    }
    for acct in providers::opencode::discover_extra_accounts() {
        let (id, name, dir, fp) = (acct.id, acct.name, acct.dir, acct.fingerprint);
        futs.push((
            id.clone(),
            Box::pin(guarded(
                id.clone(),
                name.clone(),
                providers::opencode::snapshot_at(dir, id, name, Some(fp)),
            )),
        ));
    }
    // Extra MiniMax plans (Settings): one fetch per saved plan key; their
    // rows are folded onto the MiniMax card below.
    for card in providers::minimax_accounts::cards() {
        let (id, name) = (card.id.clone(), card.name.clone());
        futs.push((
            id.clone(),
            Box::pin(guarded(id, name, providers::minimax::snapshot_account(card))),
        ));
    }
    // Plain API-key providers ride the same generation scheme as managed
    // key cards: set_api_key bumps a provider's generation when its stored
    // credential actually changes, so a request the old key started can be
    // refused at every write-back below (cache, cooldown, publication).
    let mut expected_key_card_generations = key_card_snapshot_generations(
        futs.iter()
            .map(|(id, _)| id.clone())
            .filter(|id| is_credential_scoped_card(id) && !is_managed_key_card(id)),
    );
    let onenewapi_generation_before = key_card_mutation_generation();
    let onenewapi_active_before = KEY_CARD_ACTIVE_MUTATIONS.load(Ordering::Acquire);
    if !disabled.iter().any(|d| d == "onenewapi") {
        if let Ok(cards) = providers::onenewapi::prepare_key_cards().await {
            for (id, generation) in
                key_card_snapshot_generations(cards.iter().map(|card| card.id.clone()))
            {
                expected_key_card_generations.insert(id, generation);
            }
            let onenewapi_generation_after = key_card_mutation_generation();
            let onenewapi_active_after = KEY_CARD_ACTIVE_MUTATIONS.load(Ordering::Acquire);
            let stable = onenewapi_active_before == 0
                && onenewapi_active_after == 0
                && onenewapi_generation_before == onenewapi_generation_after;
            if stable {
                let clients = providers::onenewapi::refresh_clients(&cards);
                for card in cards {
                    let client = clients
                        .get(&card.origin)
                        .cloned()
                        .unwrap_or_else(providers::http_no_redirect);
                    let (id, name) = (card.id.clone(), card.name.clone());
                    futs.push((
                        id.clone(),
                        Box::pin(guarded(
                            id,
                            name,
                            providers::onenewapi::snapshot_key_with_client(client, card),
                        )),
                    ));
                }
            } else {
                expected_key_card_generations.retain(|id, _| !is_managed_key_card(id));
            }
        }
    }
    if !disabled.iter().any(|d| d == "sub2api") {
        let before = key_card_mutation_generation();
        let active_before = KEY_CARD_ACTIVE_MUTATIONS.load(Ordering::Acquire);
        if let Ok(cards) = providers::sub2api::key_cards() {
            let generations = key_card_snapshot_generations(cards.iter().map(|card| card.id.clone()));
            if active_before == 0
                && KEY_CARD_ACTIVE_MUTATIONS.load(Ordering::Acquire) == 0
                && before == key_card_mutation_generation()
            {
                expected_key_card_generations.extend(generations);
                let clients = providers::sub2api::refresh_clients(&cards);
                for card in cards {
                    let client = clients.get(&card.origin).cloned()
                        .unwrap_or_else(providers::http_no_redirect);
                    let (id, name) = (card.id.clone(), card.name.clone());
                    futs.push((id.clone(), Box::pin(guarded(
                        id, name, providers::sub2api::snapshot_key_with_client(client, card),
                    ))));
                }
            }
        }
    }
    let futs: Vec<(String, BoxedSnap)> = futs
        .into_iter()
        .filter(|(id, _)| !card_is_disabled(id, &disabled))
        .collect();
    // Telemetry never learns account-scoped ids — a claude@<hash8> would
    // carry an account-derived hash off the machine. Report families,
    // deduplicated, so a multi-account install looks like "claude" once.
    // (family_of is applied at EVERY telemetry boundary: enabled ids here,
    // refresh outcomes, and starred-metric prefixes.)
    let mut enabled_ids: Vec<String> = {
        let mut fams: Vec<String> = Vec::new();
        for (id, _) in &futs {
            let fam = family_of(id);
            if fam != "sub2api" && !fams.contains(&fam) {
                fams.push(fam);
            }
        }
        fams
    };
    let handles: Vec<_> = futs
        .into_iter()
        .map(|(_, fut)| tauri::async_runtime::spawn(fut))
        .collect();
    let mut all = Vec::with_capacity(handles.len());
    for h in handles {
        if let Ok(mut snap) = h.await {
            // Stamp each provider as it lands — not once after the
            // slowest sibling finishes — so fetchedAt is that card's
            // last success, not the batch join clock.
            if snap.status == "ok" && snap.fetched_at.is_none() {
                snap.fetched_at = Some(now_ms() as i64);
            }
            all.push(snap);
        }
    }
    let _publication = KEY_CARD_PUBLICATION.lock().unwrap_or_else(|e| e.into_inner());
    let current_key_card_generations = current_credential_scoped_generations(&all);
    let stale_key_card_ids = retain_current_key_card_results(
        &mut all,
        &expected_key_card_generations,
        &current_key_card_generations,
    );
    if !stale_key_card_ids.is_empty() {
        if !all
            .iter()
            .any(|snapshot| family_of(&snapshot.id) == "onenewapi")
        {
            enabled_ids.retain(|id| id != "onenewapi");
        }
        let mut failures = fail_state().lock().unwrap();
        for id in stale_key_card_ids {
            failures.remove(&id);
        }
    }
    let opencode_identity_now = providers::opencode::default_identity();
    let opencode_swapped_mid_refresh = matches!(
        (&opencode_identity_at_start, &opencode_identity_now),
        (Some(old), Some(current)) if old != current
    );
    if opencode_swapped_mid_refresh {
        for s in &mut all {
            if s.id == "opencode" {
                *s = providers::Snapshot::error(
                    "opencode",
                    "OpenCode",
                    "OpenCode login changed during refresh.".into(),
                );
            }
        }
    }
    let droid_identity_now = providers::droid::default_identity();
    let droid_swapped_mid_refresh = matches!(
        (&droid_identity_at_start, &droid_identity_now),
        (Some(old), Some(current)) if old != current
    );
    if droid_swapped_mid_refresh {
        for s in &mut all {
            if s.id == "droid" {
                *s = providers::Snapshot::error(
                    "droid",
                    "Droid",
                    "Droid login changed during refresh.".into(),
                );
            }
        }
    }

    let agy_now = agy_login.map(|_| providers::antigravity::Login::current());
    let agy_swapped = agy_now != agy_login;
    if agy_swapped {
        if let Some(s) = all.iter_mut().find(|s| s.id == "antigravity") {
            *s = providers::Snapshot::error(
                "antigravity", "Antigravity", "Antigravity login changed during refresh.".into(),
            );
        }
        fail_state().lock().unwrap().remove("antigravity");
    }

    for s in &all {
        let log_family = family_of(&s.id);
        let log_id = if is_managed_key_card(&s.id) {
            log_family.as_str()
        } else {
            s.id.as_str()
        };
        eprintln!(
            "[pane] {}: {} ({} metrics){}",
            log_id,
            s.status,
            s.metrics.len(),
            s.error
                .as_deref()
                .map(|e| format!(" — {e}"))
                .unwrap_or_default()
        );
    }

    // Transient server errors (a 503, a timeout) shouldn't blank a card the
    // user was just reading: fall back to the last good snapshot, marked
    // stale so the UI can say "Outdated" with the real error on hover. The
    // cache survives app restarts. Sub2API and expired MiniMax Code logins
    // keep explicitly stale history tied to their original source.
    {
        let cache = last_ok();
        let minimax = all.iter().any(|s| s.id == "minimax")
            .then(providers::minimax::CacheContext::current);
        // Cache identity stamp (upstream's Phase 1): if a DIFFERENT account
        // signed into a default home since the cache was written, that
        // family's cached last-good snapshot belongs to the old account —
        // drop it instead of painting the wrong account's numbers under the
        // bare id. Extra-account cards are immune: their ids are derived
        // from the account identity itself.
        {
            let stamp_file = providers::config_dir().join("cache_identities.json");
            let current = json!({
                "claude": providers::claude::default_identity(),
                "codex": providers::codex::default_identity(),
                "droid": providers::droid::default_identity(),
                "opencode": providers::opencode::default_identity(),
                "stepfun": providers::stepfun::default_identity(),
            });
            let stored: Value = std::fs::read_to_string(&stamp_file)
                .ok()
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or_else(|| json!({}));
            let mut map = cache.lock().unwrap();
            let mut removed = false;
            let mut to_store = serde_json::Map::new();
            // No pre-upgrade snapshot can be attributed to a unified login.
            // Keep the previous marker while the card is disabled.
            if let Some(login) = agy_now {
                if agy_swapped || !login.matches_cache(stored.get("antigravity")) {
                    removed = map.remove("antigravity").is_some();
                }
                to_store.insert("antigravity".into(), json!(login));
            } else if let Some(old) = stored.get("antigravity") {
                to_store.insert("antigravity".into(), old.clone());
            }
            for fam in ["claude", "codex", "droid", "opencode", "stepfun"] {
                let cur = current.get(fam).cloned().unwrap_or(Value::Null);
                let old = stored.get(fam).cloned().unwrap_or(Value::Null);
                // Only a KNOWN stored identity differing from a KNOWN
                // current one is evidence of an account swap. A missing
                // stamp (first launch after updating) or a momentarily
                // unreadable identity file must not dump the last-good
                // cache — that's the safety net, not a swap.
                if !old.is_null() && !cur.is_null() && old != cur && map.remove(fam).is_some() {
                    removed = true;
                } else if ((fam == "opencode" && opencode_swapped_mid_refresh)
                    || (fam == "droid" && droid_swapped_mid_refresh))
                    && map.remove(fam).is_some()
                {
                    // Mid-refresh A→B with two known fingerprints: drop
                    // the last-good so error restore cannot paint A as B.
                    removed = true;
                } else if fam == "opencode"
                    && old.is_null()
                    && !cur.is_null()
                    && map.remove(fam).is_some()
                {
                    // First stamp after upgrade: the cached snapshot
                    // predates identity tracking and may belong to a
                    // previous login. Drop it rather than pin it to the
                    // current key.
                    removed = true;
                }
                // And a transient null never OVERWRITES a known identity:
                // erasing it would make a swap that happens before the next
                // launch undetectable.
                to_store.insert(
                    fam.to_string(),
                    if cur.is_null() && !old.is_null() {
                        old
                    } else {
                        cur
                    },
                );
            }
            // Persist the PRUNED cache before the new stamp: if this
            // refresh finds nothing ok (offline launch) the on-disk cache
            // would otherwise keep the old account's entry while the stamp
            // already claims the new one, resurrecting the wrong numbers
            // next launch. Stamp last, so a failed write just re-prunes.
            let cache_persisted = !removed || persist_last_ok(&map).is_ok();
            drop(map);
            let to_store = Value::Object(to_store);
            if cache_persisted && to_store != stored {
                let _ = std::fs::write(
                    &stamp_file,
                    serde_json::to_string_pretty(&to_store).unwrap_or_default(),
                );
            }
        }
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        if let Ok(mut map) = cache.lock() {
            let mut dirty = false;
            for s in all.iter_mut() {
                if is_credential_scoped_card(&s.id) {
                    let current = key_card_snapshot_generations([s.id.clone()]);
                    if expected_key_card_generations.get(&s.id) != current.get(&s.id) {
                        continue;
                    }
                }
                if let Some(context) = minimax.as_ref().filter(|_| s.id == "minimax") {
                    // The CLI may have changed accounts while the requests ran.
                    if s.minimax_source.as_ref().is_some_and(|source| !context.accepts_result(source)) {
                        *s = providers::Snapshot::error(
                            "minimax", "MiniMax", "MiniMax login changed during refresh.".into(),
                        );
                    }
                    if map.get("minimax").is_some_and(|old| {
                        if s.status == "ok" {
                            old.snap.minimax_source != s.minimax_source
                        } else {
                            !context.matches_cache(&old.snap)
                        }
                    }) {
                        map.remove("minimax");
                        alerts::forget_snapshot("minimax");
                        fail_state().lock().unwrap().remove("minimax");
                        dirty = true;
                    }
                    if s.status != "ok" && context.needs_refresh() {
                        if let Some(last) = map.get("minimax")
                            .and_then(|c| frozen_minimax(c, context, now_ms))
                        {
                            *s = last;
                        }
                        continue;
                    }
                }
                // Plan bars can succeed while the folded Moonshot wallet
                // call fails; keep last-known API/Balance rows so Almost
                // Out and the tray pin don't blink off for one timeout.
                // Do not re-cache the patched snapshot — that would reset
                // `at` and keep serving the same balance forever.
                let mut skip_cache = false;
                if s.id == "kimi" && s.status == "ok" && s.warning.is_some() {
                    if let Some(previous) = map.get("kimi") {
                        let age = now_ms - previous.at;
                        if age <= SNAPSHOT_CACHE_MS {
                            let n = s.metrics.len();
                            restore_kimi_wallet_rows(s, &previous.snap);
                            if s.metrics.len() > n {
                                skip_cache = true;
                                s.attempt_failed = true;
                                if age > STALE_GRACE_MS {
                                    s.stale = true;
                                }
                            }
                        }
                    }
                }
                if s.status == "ok" && !skip_cache {
                    let at = s.fetched_at.unwrap_or(now_ms);
                    s.fetched_at = Some(at);
                    s.attempt_failed = false;
                    map.insert(
                        s.id.clone(),
                        CachedSnap {
                            at,
                            snap: s.clone(),
                        },
                    );
                    dirty = true;
                } else if s.status == "error" {
                    if let Some(previous) = map.get(&s.id) {
                        let age = now_ms - previous.at;
                        let previous_at = previous.at;
                        if restore_last_success_after_error(s, &previous.snap, age) {
                            hydrate_fetch_time(s, previous_at);
                        }
                    }
                }
            }
            if dirty {
                if let Err(error) = persist_last_ok(&map) {
                    eprintln!("[pane] snapshot cache refresh: {error}");
                }
            }
        }
    }

    // Recheck before publishing; the publication lock keeps local mutations
    // from interleaving cache updates, HTTP publication, and alerts.
    let current_key_card_generations = current_credential_scoped_generations(&all);
    let stale_key_card_ids = retain_current_key_card_results(
        &mut all,
        &expected_key_card_generations,
        &current_key_card_generations,
    );
    if !stale_key_card_ids.is_empty() {
        if !all
            .iter()
            .any(|snapshot| family_of(&snapshot.id) == "onenewapi")
        {
            enabled_ids.retain(|id| id != "onenewapi");
        }
        let mut failures = fail_state().lock().unwrap();
        for id in stale_key_card_ids {
            failures.remove(&id);
        }
    }

    // One Kimi card: Session / Weekly / API. Hide the leftover Moonshot
    // wallet card whenever the plan card is actually showing.
    fold_moonshot_into_kimi(&mut all);
    // One MiniMax card: every saved plan key shows its bars on it. Alerts
    // still judge each plan separately — taken before the fold.
    let minimax_alert_views = minimax_plan_alert_views(&all);
    fold_minimax_accounts_into_main(&mut all);
    // One Grok card: the Grok Build desktop source joins the Grok account.
    fold_cursor_into_grok(&mut all);

    // A user may disable a family or key while its request is in flight.
    let publish_cfg = config_with_defaults(load_config());
    let publish_disabled = publish_cfg.get("disabled").and_then(Value::as_array)
        .map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_string).collect::<Vec<_>>())
        .unwrap_or_default();
    all.retain(|snapshot| !card_is_disabled(&snapshot.id, &publish_disabled));
    // Weekly capacity (#236): advance each Codex/Claude card's quota
    // cycle from the spend scan's hourly buckets and expose the estimate
    // as a text row. The spend scan can lag this fetch by one refresh —
    // the ledger keeps the last totals until it catches up. Snapshot ids
    // equal spend ids for both families (providers mint `codex@<hash8>` /
    // `claude@<hash8>`; spend::build_spend is keyed by the same acct.id),
    // so window_totals(id, …) always addresses this card's own logs.
    {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        // A scoped card's id was minted from the account found at
        // discovery (refresh start) — a re-sign-in since mints a
        // different id, so re-run discovery and require the id to
        // survive before trusting its poll. Discovery is a directory
        // walk that already ran once this refresh; only repeat it for
        // a family that actually has scoped snapshots.
        let has_scoped = |fam: &str| {
            all.iter().any(|s| s.id.starts_with(&format!("{fam}@")))
        };
        let claude_scoped_now: Option<HashSet<String>> = has_scoped("claude").then(|| {
            providers::claude::discover_extra_accounts()
                .into_iter()
                .map(|a| a.id)
                .collect()
        });
        let codex_scoped_now: Option<HashSet<String>> = has_scoped("codex").then(|| {
            providers::codex::discover_extra_accounts()
                .into_iter()
                .map(|a| a.id)
                .collect()
        });
        for snap in all.iter_mut() {
            let family = family_of(&snap.id);
            if (family != "claude" && family != "codex") || snap.status != "ok" {
                continue;
            }
            let Some(weekly) = snap.metrics.iter().find(|m| {
                m.label == "Weekly"
                    && m.kind == "progress"
                    && m.resets_at.is_some()
                    && m.period_ms.is_some()
            }) else {
                continue;
            };
            let window_start = weekly.resets_at.unwrap() - weekly.period_ms.unwrap();
            let resets_at = weekly.resets_at.unwrap();
            // A default card's id survives a sign-in change — key the
            // ledger by account so two logins never share cycle history.
            // The PRE-fetch tag wins: if the default account swapped
            // while the request was in flight, this poll's numbers
            // belong to whoever signed the request, not the new login.
            let pre_tag = capacity::start_tag_for(
                &snap.id,
                claude_tag_at_start.as_deref(),
                codex_tag_at_start.as_deref(),
            );
            let post_tag = capacity::identity_tag(&snap.id, &family);
            let key = capacity::ledger_key_for(&snap.id, pre_tag);
            // For a scoped card the fresh discovery must still mint its
            // id — a re-signed dir means the in-flight poll belongs to
            // an account this id no longer names.
            let fresh_ids = match family.as_str() {
                "claude" => claude_scoped_now.as_ref(),
                "codex" => codex_scoped_now.as_ref(),
                _ => None,
            };
            let scoped_stable = fresh_ids
                .map_or(true, |ids| capacity::scoped_identity_stable(&snap.id, ids));
            // A restored/stale snapshot replays an older poll's numbers,
            // and a mid-refresh sign-in swap can't be attributed to a
            // known account at all — show the stored ledger, never
            // advance it.
            let entry = if capacity::may_advance(
                snap.stale,
                snap.attempt_failed,
                post_tag.as_deref() == pre_tag && scoped_stable,
            ) {
                capacity::note_weekly_window(
                    &key,
                    &snap.id,
                    post_tag.as_deref(),
                    window_start,
                    resets_at,
                    weekly.used_percent.unwrap_or(0.0),
                    now_ms,
                )
            } else {
                match capacity::peek(&key) {
                    Some(e) => e,
                    None => continue,
                }
            };
            // Restored/stale snapshots can already carry an older row.
            snap.metrics.retain(|m| m.label != "Weekly capacity");
            if let Some(m) = capacity::metric(&entry) {
                snap.metrics.push(m);
            }
        }
    }
    httpapi::publish(&all);
    // Anonymous daily-rollup telemetry — always on, no in-app switch.
    // Fire-and-forget: it must never delay or fail a refresh.
    {
        let starred_metrics: Vec<String> = cfg
            .pointer("/layout/providers")
            .and_then(Value::as_object)
            .map(|provs| {
                provs
                    .iter()
                    .filter(|(pid, _)| family_of(pid) != "sub2api")
                    .flat_map(|(pid, entry)| {
                        entry
                            .get("starred")
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(Value::as_str)
                                    // Family prefix only — an account-scoped
                                    // pid would ship an account-derived hash.
                                    .map(|m| telemetry_starred_id(&family_of(pid), m))
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default()
                    })
                    .collect::<Vec<String>>()
            })
            .unwrap_or_default();
        // Two accounts starring the same metric collapse to one entry.
        let starred_metrics: Vec<String> = {
            let mut out: Vec<String> = Vec::new();
            for m in starred_metrics {
                if !out.contains(&m) {
                    out.push(m);
                }
            }
            out
        };
        let snap = telemetry::ConfigSnapshot {
            app_version: app.package_info().version.to_string(),
            enabled_providers: enabled_ids,
            starred_metrics,
            appearance: cfg
                .get("appearance")
                .and_then(Value::as_str)
                .unwrap_or("system")
                .to_string(),
            density: cfg
                .get("density")
                .and_then(Value::as_str)
                .unwrap_or("regular")
                .to_string(),
            refresh_minutes: cfg
                .get("refreshMinutes")
                .and_then(Value::as_u64)
                .unwrap_or(5),
        };
        let outcomes: Vec<telemetry::Outcome> = all
            .iter()
            .filter(|s| family_of(&s.id) != "sub2api")
            .map(|s| telemetry::Outcome {
                // Family only: account-scoped ids never leave the machine.
                // Multiple accounts fold into one family row (accumulate
                // sums same-key counters).
                id: family_of(&s.id),
                status: s.status.clone(),
                // Same projection the local API uses: a failed poll that
                // restored last-good numbers still counts as stale here.
                stale: s.stale || s.attempt_failed,
                error: s.error.clone().or_else(|| s.warning.clone()),
            })
            .collect();
        let outcomes = telemetry::collapse_onenewapi_outcomes(outcomes);
        tauri::async_runtime::spawn(telemetry::record(true, snap, outcomes));
    }

    let alert_snapshots: std::borrow::Cow<'_, [providers::Snapshot]> =
        if minimax_alert_views.is_empty() || !all.iter().any(|s| s.id == "minimax") {
            std::borrow::Cow::Borrowed(&all)
        } else {
            std::borrow::Cow::Owned(
                all.iter()
                    // the folded card, replaced by its per-plan views
                    .filter(|s| s.id != "minimax")
                    .cloned()
                    .chain(minimax_alert_views)
                    .collect(),
            )
        };
    for alert in evaluate_usage_alerts(&alert_snapshots, &cfg, agy_now, agy_swapped) {
        use tauri_plugin_notification::NotificationExt;
        let _ = app
            .notification()
            .builder()
            .title(&alert.title)
            .body(&alert.body)
            .show();
    }

    all
}

/// The previous run's last-good snapshots, straight from the disk cache —
/// the instant first paint at launch. Cards show numbers in milliseconds
/// instead of a blank "Refreshing…" while the slowest provider answers
/// (at boot, with the network still coming up, that wait ran 30-40 s).
/// Everything is marked stale; the first live fetch replaces it.
#[tauri::command]
fn cached_usage() -> Vec<providers::Snapshot> {
    let _publication = KEY_CARD_PUBLICATION.lock().unwrap_or_else(|e| e.into_inner());
    const MAX_STALE_MS: i64 = SNAPSHOT_CACHE_MS;
    let Ok(raw) = std::fs::read_to_string(providers::config_dir().join("last_snapshots.json"))
    else {
        return Vec::new();
    };
    let Ok(map) = serde_json::from_str::<std::collections::HashMap<String, CachedSnap>>(&raw)
    else {
        return Vec::new();
    };

    let cfg = config_with_defaults(load_config());
    let disabled: Vec<String> = cfg
        .get("disabled")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let configured_onenewapi: HashSet<String> = providers::onenewapi::key_cards()
        .map(|cards| cards.into_iter().map(|card| card.id).collect())
        .unwrap_or_default();
    let configured_sub2api: HashSet<String> = providers::sub2api::key_cards()
        .map(|cards| cards.into_iter().map(|card| card.id).collect())
        .unwrap_or_default();
    let configured_minimax: HashSet<String> = providers::minimax_accounts::cards()
        .into_iter()
        .map(|card| card.id)
        .collect();

    // Same account-swap rule as the live path: if a different account
    // signed into a default home since the cache was written, that
    // family's bare-id entry belongs to the old account — never paint it,
    // not even for the seconds until the live fetch lands.
    let stored: Value =
        std::fs::read_to_string(providers::config_dir().join("cache_identities.json"))
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_else(|| json!({}));
    let swapped: Vec<&str> = [
        ("claude", providers::claude::default_identity()),
        ("codex", providers::codex::default_identity()),
        ("droid", providers::droid::default_identity()),
        ("opencode", providers::opencode::default_identity()),
        ("stepfun", providers::stepfun::default_identity()),
    ]
    .into_iter()
    .filter(|(fam, current)| {
        let old = stored.get(fam).cloned().unwrap_or(Value::Null);
        matches!((current, &old), (Some(cur), Value::String(o)) if cur != o)
    })
    .map(|(fam, _)| fam)
    .collect();

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let minimax = (map.contains_key("minimax") && !card_is_disabled("minimax", &disabled))
        .then(providers::minimax::CacheContext::current);
    let mut out: Vec<providers::Snapshot> = map
        .into_iter()
        .filter(|(id, c)| {
            (family_of(id) == "sub2api" || id == "minimax" || now_ms - c.at <= MAX_STALE_MS)
                && !card_is_disabled(id, &disabled)
                && (id != "antigravity"
                    || providers::antigravity::Login::current().matches_cache(stored.get(id)))
                && cached_onenewapi_id_is_configured(id, &configured_onenewapi)
                && (family_of(id) != "sub2api" || configured_sub2api.contains(id))
                && cached_minimax_id_is_configured(id, &configured_minimax)
                && !swapped.iter().any(|f| f == id)
        })
        .filter_map(|(id, c)| {
            if id == "minimax" {
                let context = minimax.as_ref()?;
                if context.needs_refresh() {
                    return frozen_minimax(&c, context, now_ms);
                }
                if !context.matches_cache(&c.snap) || !(1..=now_ms).contains(&c.at)
                    || now_ms - c.at > MAX_STALE_MS
                {
                    return None;
                }
            }
            let mut s = c.snap;
            s.stale = true;
            hydrate_fetch_time(&mut s, c.at);
            Some(s)
        })
        .collect();
    fold_moonshot_into_kimi(&mut out);
    fold_minimax_accounts_into_main(&mut out);
    fold_cursor_into_grok(&mut out);
    out.sort_by(|a, b| a.id.cmp(&b.id));
    httpapi::publish_restored_sub2api(&out);
    out
}

/// Computes local spend (Today / Yesterday / Last 30 Days) from the CLIs'
/// own session logs. Heavy file IO, so it runs on a blocking thread.
#[tauri::command]
async fn fetch_spend() -> Vec<spend::ProviderSpend> {
    eprintln!("[pane] spend: scan starting");
    let started = std::time::Instant::now();
    // Cursor's CSV export needs the async client; fetch it here and hand it
    // to the blocking scan. Unlike every other spend source it's an
    // authenticated NETWORK call, so it honors the disabled toggle the same
    // way fetch_usage does — a switched-off Grok card makes no requests.
    let spend_disabled: Vec<String> = config_with_defaults(load_config())
        .get("disabled")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    let cursor_disabled = card_is_disabled("cursor", &spend_disabled);
    // CSV is a network call. Don't make the local log walk sit behind it —
    // Codex/Claude appends are the slow part, and they don't need Cursor.
    let csv_task = async {
        if cursor_disabled {
            None
        } else {
            providers::cursor::fetch_usage_csv().await
        }
    };
    // MiniMax-API usage from other apps moves to the MiniMax card only
    // while that card is on; switched off, it stays on the app's card.
    let route_minimax = !card_is_disabled("minimax", &spend_disabled);
    let scan_task =
        tauri::async_runtime::spawn_blocking(move || spend::collect(None, route_minimax));
    let (cursor_csv, local) = tokio::join!(csv_task, scan_task);
    let mut result = local.unwrap_or_default();
    if let Some(csv) = cursor_csv {
        let mut cursor = spend::cursor_from_csv(&csv);
        if spend::provider_spend_has_data(&cursor) {
            if cursor.unpriced > 0 {
                pricing::note_unpriced();
            }
            // One Grok card: the desktop export joins the CLI's log spend.
            cursor.estimated = true;
            match result.iter_mut().find(|sp| sp.id == "grok") {
                Some(grok) => spend::merge_provider_spend(grok, cursor),
                None => {
                    cursor.id = "grok".into();
                    cursor.name = "Grok".into();
                    result.push(cursor);
                }
            }
        }
    }
    eprintln!(
        "[pane] spend: {} providers in {:?}",
        result.len(),
        started.elapsed()
    );
    result
}

/// The key a provider's credential file currently holds (None when the
/// file is absent or unreadable). Used to tell a real credential change
/// from a re-save of the identical key, so an unchanged save doesn't dump
/// the cached snapshot. The key never leaves this comparison — not
/// logged, not returned, not published.
fn stored_pane_api_key(path: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let doc = serde_json::from_str::<Value>(&raw).ok()?;
    doc.get("apiKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_string)
}

struct CreditMeterBindGuard {
    ids: Vec<String>,
}

impl CreditMeterBindGuard {
    fn begin(ids: Vec<String>) -> Self {
        for id in &ids {
            providers::bind_credit_meter_generation(
                id,
                providers::credit_baseline_generation(id),
            );
        }
        Self { ids }
    }
}

impl Drop for CreditMeterBindGuard {
    fn drop(&mut self) {
        for id in &self.ids {
            providers::unbind_credit_meter_generation(id);
        }
    }
}

fn credit_meter_bind_ids(id: &str) -> Vec<String> {
    match id {
        "kimi" => vec!["kimi".into(), "moonshot".into()],
        _ => vec![id.to_string()],
    }
}

fn api_key_context_is_dirty(dir: &Path, provider: &str) -> bool {
    let snapshot_ids = api_key_snapshot_ids(provider);
    let baseline_ids = api_key_baseline_ids(provider);
    if SNAPSHOT_CACHE_NEEDS_FLUSH.load(Ordering::Acquire) {
        return true;
    }
    {
        let cache = last_ok().lock().unwrap();
        if snapshot_ids.iter().any(|id| cache.get(id).is_some_and(|c| key_owns_snapshot(id, c))) {
            return true;
        }
    }
    {
        let failures = fail_state().lock().unwrap();
        if snapshot_ids.iter().any(|id| failures.contains_key(id)) {
            return true;
        }
    }
    providers::credit_baselines_contain(dir, &baseline_ids)
}

fn context_cleanup_error(error: String) -> String {
    format!("the key change is saved, but clearing the previous key's cached data failed: {error}")
}

/// A credential actually changed: everything the old key produced — the
/// last-good snapshot (memory + disk), the local HTTP publication, the
/// fail-state cooldown, the alert history, and the credit high-water
/// mark — belongs to the old account. Moonshot rotation also drops the
/// folded Kimi snapshot; each key's credit baseline is forgotten alone.
fn invalidate_api_key_context(dir: &Path, provider: &str) -> Result<(), String> {
    let snapshot_ids = api_key_snapshot_ids(provider);
    let baseline_ids = api_key_baseline_ids(provider);
    let _mutation = KeyCardMutationGuard::begin(snapshot_ids.clone());
    let snap_err = forget_provider_snapshots_inner(&snapshot_ids, SnapshotClear::ApiKey)
        .err()
        .map(context_cleanup_error);
    let base_err = providers::forget_credit_baselines_in(dir, &baseline_ids)
        .err()
        .map(context_cleanup_error);
    // A MiniMax key change also forgets the remembered mcode plan tier —
    // a pasted key must never inherit another account's tier.
    let tier_err = if provider == "minimax" {
        providers::minimax::forget_remembered_tier_in(dir)
            .err()
            .map(context_cleanup_error)
    } else {
        None
    };
    [snap_err, base_err, tier_err]
        .into_iter()
        .flatten()
        .reduce(|left, right| format!("{left}; {right}"))
        .map_or(Ok(()), Err)
}

fn set_api_key_in(dir: &Path, provider: &str, key: &str) -> Result<(), String> {
    if !is_plain_api_key_provider(provider) {
        return Err(format!("unknown provider: {provider}"));
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("create config dir: {e}"))?;
    let path = dir.join(format!("{provider}.json"));
    let previous_key = stored_pane_api_key(&path);
    let key = key.trim();
    if key.is_empty() {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("remove key file: {e}")),
        }
        if previous_key.is_some()
            || api_key_context_is_dirty(dir, provider)
            || (provider == "minimax" && providers::minimax::remembered_tier_exists_in(dir))
        {
            invalidate_api_key_context(dir, provider)?;
        }
        return Ok(());
    }
    // A MiniMax key change stashes the remembered mcode tier BEFORE the
    // new key lands: if the stash fails the old key stays in place and a
    // retry still sees a differing key; if the key write then fails the
    // stash goes back so the old key keeps its tier. (The invalidation
    // below retries the same delete — NotFound is Ok — so a succeeded
    // change is idempotent.)
    let stashed = provider == "minimax"
        && previous_key.as_deref() != Some(key)
        && providers::minimax::stash_remembered_tier_in(dir).map_err(context_cleanup_error)?;
    let raw = serde_json::json!({ "apiKey": key }).to_string();
    if let Err(e) = providers::onenewapi::store::atomic_write(&path, &raw) {
        if stashed {
            providers::minimax::restore_stashed_tier_in(dir);
        }
        return Err(format!("write key file: {e}"));
    }
    if stashed {
        providers::minimax::discard_stashed_tier_in(dir);
    }
    // Same-key retries still invalidate when a previous cleanup left
    // snapshots, cooldowns, or credit baselines behind.
    if previous_key.as_deref() != Some(key) || api_key_context_is_dirty(dir, provider) {
        invalidate_api_key_context(dir, provider)?;
    }
    Ok(())
}

/// Saves (or clears, when `key` is empty) a user-pasted API key to
/// %APPDATA%\Pane\<provider>.json.
#[tauri::command]
fn set_api_key(provider: String, key: String) -> Result<(), String> {
    set_api_key_in(&providers::config_dir(), &provider, &key)
}

#[tauri::command]
fn minimax_accounts_list() -> Result<Vec<providers::minimax_accounts::AccountDto>, String> {
    providers::minimax_accounts::list()
}

/// What saving a key in Settings' MiniMax field did.
#[derive(serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum MinimaxKeySave {
    /// The key belongs in the main card's key file — the caller saves it
    /// through `set_api_key` (also the path for clearing the field).
    Main,
    /// The key was saved as an extra plan; its rows join the card.
    Account { account: providers::minimax_accounts::AccountDto },
}

/// Whether a non-empty key saved in the MiniMax field becomes an extra plan on
/// the card. It does when the card already has any source (mcode sign-in,
/// a key, or a saved plan) and this is not the key feeding the card's own
/// rows right now. While a MiniMax Code sign-in is live it feeds the main
/// rows, so any key — even one saved or exported as the fallback — can be
/// tracked as a plan of its own.
fn minimax_key_is_extra_account(main_has_source: bool, is_main_key: bool) -> bool {
    main_has_source && !is_main_key
}

/// One MiniMax field for every key: each key saved there is another plan
/// on the MiniMax card (its rows appear on the next refresh), unless the
/// card has nothing to read yet — then it becomes the card's main key.
#[tauri::command]
fn minimax_key_save(key: String) -> Result<MinimaxKeySave, String> {
    let key = key.trim();
    if key.is_empty() {
        return Ok(MinimaxKeySave::Main);
    }
    // A key already tracked as an extra plan is refused wherever it would
    // have gone — as a second extra plan or as the main key. It keeps
    // showing as that plan.
    if let Some(name) = providers::minimax_accounts::plan_name_for_key(key)? {
        return Err(format!("this API key is already saved as \"{name}\""));
    }
    if !minimax_key_is_extra_account(
        providers::minimax::has_any_source(),
        providers::minimax::is_main_key(key),
    ) {
        return Ok(MinimaxKeySave::Main);
    }
    // When this key is also the card's fallback key (Settings, environment
    // or CLI config), it shows as its plan from now on and the card's own
    // rows stop using it. A cached main snapshot may have been read with
    // it: drop that — and refuse the write-back of a fetch already in
    // flight — or the same quota would linger under the plain rows next
    // to the plan's named ones.
    let was_fallback = providers::minimax::is_resolved_key(key);
    let _mutation = was_fallback.then(|| KeyCardMutationGuard::begin(vec!["minimax".into()]));
    let account = providers::minimax_accounts::add("", key)?;
    if was_fallback {
        forget_provider_snapshots_inner(&["minimax".into()], SnapshotClear::ApiKey)?;
    }
    Ok(MinimaxKeySave::Account { account })
}

#[tauri::command]
fn minimax_account_rename(
    id: String,
    name: String,
) -> Result<providers::minimax_accounts::AccountDto, String> {
    let account = providers::minimax_accounts::rename(&id, &name)?;
    // The card keeps its id; only its title changes, cached copy included.
    rename_cached_snapshots(&[(
        account.card_id.clone(),
        providers::minimax_accounts::card_name(&account.name),
    )])?;
    Ok(account)
}

#[tauri::command]
fn minimax_account_remove(id: String) -> Result<(), String> {
    let card_id = providers::minimax_accounts::card_id(&id);
    // A fetch this key already started must not write its result back.
    let _mutation = KeyCardMutationGuard::begin(vec![card_id.clone()]);
    providers::minimax_accounts::remove(&id)?;
    // Its cached snapshot, cooldown and alerts go with it; the rows it
    // added to the card vanish on the next refresh.
    forget_provider_snapshots(&[card_id])
}

#[tauri::command]
fn onenewapi_list_sites() -> Result<Vec<providers::onenewapi::SiteDto>, String> {
    providers::onenewapi::list_sites()
}

#[tauri::command]
async fn onenewapi_probe_site(base_url: String) -> Result<providers::onenewapi::ProbeDto, String> {
    providers::onenewapi::probe_site(base_url).await
}

#[tauri::command]
async fn onenewapi_create_site(
    name: String,
    base_url: String,
) -> Result<providers::onenewapi::CreateSiteResult, String> {
    providers::onenewapi::create_site(name, base_url).await
}

#[tauri::command]
async fn onenewapi_update_site(
    id: String,
    name: Option<String>,
    base_url: Option<String>,
) -> Result<providers::onenewapi::SiteDto, String> {
    let previous = providers::onenewapi::list_sites()?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| "site not found".to_string())?;
    let normalized_base_url = base_url
        .as_deref()
        .map(providers::onenewapi::normalize_site_url)
        .transpose()?;
    let url_changed = normalized_base_url
        .as_deref()
        .is_some_and(|candidate| candidate != previous.base_url);
    let (verified_base_url, display) = if url_changed {
        let raw = base_url
            .as_ref()
            .ok_or_else(|| "site URL is required".to_string())?;
        let (dto, display) = providers::onenewapi::probe_site_display(raw.clone()).await?;
        (Some(dto.base_url), Some(display))
    } else {
        (normalized_base_url, None)
    };
    let key_ids = previous
        .keys
        .iter()
        .map(|key| key.id.clone())
        .collect::<Vec<_>>();
    let affected_snapshot_ids = onenewapi_snapshot_ids(&key_ids);
    let _mutation = KeyCardMutationGuard::begin(affected_snapshot_ids);
    providers::onenewapi::update_site_consistently(id, name, verified_base_url, display, |site| {
        if url_changed {
            forget_onenewapi_key_ids(key_ids)?;
            Ok(())
        } else {
            onenewapi_after_site_save(&previous, site)
        }
    })
}

#[tauri::command]
fn onenewapi_delete_site(id: String) -> Result<(), String> {
    let key_ids = providers::onenewapi::list_sites()?
        .into_iter()
        .find(|s| s.id == id)
        .map(|s| s.keys.into_iter().map(|k| k.id).collect::<Vec<_>>())
        .ok_or_else(|| "site not found".to_string())?;
    let _mutation = KeyCardMutationGuard::begin(onenewapi_snapshot_ids(&key_ids));
    providers::onenewapi::delete_site_consistently(id, || purge_onenewapi_cards(&key_ids))
}

#[cfg(test)]
fn onenewapi_apply_zero_to_one_enable(disabled: &mut Vec<Value>, key_id: &str) {
    let snap_id = format!("onenewapi@{key_id}");
    disabled.retain(|v| match v.as_str() {
        Some("onenewapi") => false,
        Some(id) if id == snap_id => false,
        _ => true,
    });
}

#[tauri::command]
fn onenewapi_create_key(
    site_id: String,
    label: String,
    api_key: String,
) -> Result<providers::onenewapi::CreatedKey, String> {
    let _mutation = KeyCardMutationGuard::begin(Vec::new());
    providers::onenewapi::create_key(site_id, label, api_key)
}

#[tauri::command]
fn onenewapi_update_key(
    site_id: String,
    key_id: String,
    label: Option<String>,
    api_key: Option<String>,
) -> Result<providers::onenewapi::SiteDto, String> {
    let rotated = api_key
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    let label_changed = label.is_some();
    let snap_id = format!("onenewapi@{key_id}");
    let _mutation = KeyCardMutationGuard::begin(vec![snap_id.clone()]);
    providers::onenewapi::update_key_consistently(site_id, key_id.clone(), label, api_key, |site| {
        if rotated {
            forget_provider_snapshot(&snap_id)?;
        } else if label_changed {
            if let Some(key) = site.keys.iter().find(|k| k.id == key_id) {
                rename_cached_snapshot(&snap_id, format!("{} · {}", site.name, key.label))?;
            }
        }
        Ok(())
    })
}

#[tauri::command]
fn onenewapi_delete_key(
    site_id: String,
    key_id: String,
) -> Result<providers::onenewapi::SiteDto, String> {
    let _mutation = KeyCardMutationGuard::begin(vec![format!("onenewapi@{key_id}")]);
    let cleanup_key_id = key_id.clone();
    providers::onenewapi::delete_key_consistently(site_id, key_id, || {
        purge_onenewapi_cards(&[cleanup_key_id])
    })
}

#[tauri::command]
fn sub2api_list_sites() -> Result<Vec<providers::sub2api::SiteDto>, String> {
    providers::sub2api::list_sites()
}

#[tauri::command]
async fn sub2api_create_site(
    name: String,
    base_url: String,
) -> Result<providers::sub2api::CreateSiteResult, String> {
    providers::sub2api::create_site(name, base_url).await
}

#[tauri::command]
async fn sub2api_update_site(
    id: String,
    name: Option<String>,
    base_url: Option<String>,
) -> Result<providers::sub2api::SiteDto, String> {
    let mut mutation = KeyCardMutationGuard::begin(Vec::new());
    let previous = providers::sub2api::list_sites()?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| "site not found".to_string())?;
    let normalized_base_url = base_url
        .as_deref()
        .map(providers::sub2api::normalize_site_url)
        .transpose()?;
    let url_changed = normalized_base_url
        .as_deref()
        .is_some_and(|candidate| candidate != previous.base_url);
    let key_ids = previous
        .keys
        .iter()
        .map(|key| key.id.clone())
        .collect::<Vec<_>>();
    let affected_snapshot_ids = sub2api_snapshot_ids(&key_ids);
    mutation.track(affected_snapshot_ids);
    providers::sub2api::update_site_consistently(id, name, normalized_base_url, |site| {
        if url_changed {
            forget_sub2api_key_ids(key_ids)?;
            Ok(())
        } else {
            sub2api_after_site_save(&previous, site)
        }
    })
}

#[tauri::command]
fn sub2api_delete_site(id: String) -> Result<(), String> {
    let mut mutation = KeyCardMutationGuard::begin(Vec::new());
    let key_ids = providers::sub2api::list_sites()?
        .into_iter()
        .find(|s| s.id == id)
        .map(|s| s.keys.into_iter().map(|k| k.id).collect::<Vec<_>>())
        .ok_or_else(|| "site not found".to_string())?;
    mutation.track(sub2api_snapshot_ids(&key_ids));
    providers::sub2api::delete_site_consistently(id, || purge_sub2api_cards(&key_ids))
}

#[tauri::command]
fn sub2api_create_key(
    site_id: String,
    label: String,
    api_key: String,
) -> Result<providers::sub2api::CreatedKey, String> {
    let _mutation = KeyCardMutationGuard::begin(Vec::new());
    providers::sub2api::create_key(site_id, label, api_key)
}

#[tauri::command]
fn sub2api_update_key(
    site_id: String,
    key_id: String,
    label: Option<String>,
    api_key: Option<String>,
) -> Result<providers::sub2api::SiteDto, String> {
    let rotated = api_key
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    let label_changed = label.is_some();
    let snap_id = format!("sub2api@{key_id}");
    let _mutation = KeyCardMutationGuard::begin(vec![snap_id.clone()]);
    providers::sub2api::update_key_consistently(site_id, key_id.clone(), label, api_key, |site| {
        if rotated {
            forget_provider_snapshot(&snap_id)?;
        } else if label_changed {
            if let Some(key) = site.keys.iter().find(|k| k.id == key_id) {
                rename_cached_snapshot(&snap_id, format!("{} · {}", site.name, key.label))?;
            }
        }
        Ok(())
    })
}

#[tauri::command]
fn sub2api_delete_key(
    site_id: String,
    key_id: String,
) -> Result<providers::sub2api::SiteDto, String> {
    let _mutation = KeyCardMutationGuard::begin(vec![format!("sub2api@{key_id}")]);
    let cleanup_key_id = key_id.clone();
    providers::sub2api::delete_key_consistently(site_id, key_id, || {
        purge_sub2api_cards(&[cleanup_key_id])
    })
}

/// Opens a provider quick link in the default browser. Only plain web URLs —
/// nothing that could launch a program.
#[tauri::command]
fn open_link(app: tauri::AppHandle, url: String) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("only http(s) links allowed".into());
    }
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| format!("open link: {e}"))
}

/// A share card is a few hundred KB of PNG at 2x scale; 8 MB of base64
/// (6 MB decoded) leaves generous headroom while bounding what any code
/// running in the WebView can hand us.
const MAX_SHARE_PNG_BASE64: usize = 8 * 1024 * 1024;
/// Raw RGBA is 4 bytes per pixel, so 16 M pixels caps the expansion at
/// 64 MB. Real cards are ~1200x2400 (≈3 M pixels).
const MAX_SHARE_PNG_PIXELS: u64 = 16_000_000;

/// Reads width/height out of a PNG's IHDR chunk, which is always the first
/// chunk right after the 8-byte signature. Checking the declared dimensions
/// *before* handing the bytes to a decoder is what keeps a decompression
/// bomb (tiny file, billions of pixels) from being expanded at all.
fn png_dimensions(bytes: &[u8]) -> Result<(u32, u32), String> {
    const SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if bytes.len() < 24 || bytes[..8] != SIG || &bytes[12..16] != b"IHDR" {
        return Err("not a PNG".into());
    }
    let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if w == 0 || h == 0 {
        return Err("empty image".into());
    }
    Ok((w, h))
}

/// Puts a share-card PNG (rendered by the frontend on a canvas) onto the
/// Windows clipboard as a real image.
///
/// Every command is callable by whatever JavaScript runs in the WebView, so
/// the encoded size and the declared pixel count are both bounded before any
/// decoding happens — otherwise a crafted PNG could force a multi-gigabyte
/// RGBA allocation and take the tray process down.
#[tauri::command]
fn copy_share_image(png_base64: String) -> Result<(), String> {
    use base64::Engine;
    let png_base64 = png_base64.trim();
    if png_base64.len() > MAX_SHARE_PNG_BASE64 {
        return Err("share image too large".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(png_base64)
        .map_err(|e| format!("decode png: {e}"))?;
    let (dw, dh) = png_dimensions(&bytes)?;
    if u64::from(dw) * u64::from(dh) > MAX_SHARE_PNG_PIXELS {
        return Err("share image too large".into());
    }
    let img = tauri::image::Image::from_bytes(&bytes).map_err(|e| format!("parse png: {e}"))?;
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w != dw as usize || h != dh as usize {
        return Err("share image dimensions mismatch".into());
    }
    let rgba = img.rgba().to_vec();
    let mut clipboard = arboard::Clipboard::new().map_err(|e| format!("clipboard: {e}"))?;
    clipboard
        .set_image(arboard::ImageData {
            width: w,
            height: h,
            bytes: rgba.into(),
        })
        .map_err(|e| format!("copy image: {e}"))
}

/// (Re-)registers the global toggle-popover shortcut. An empty string clears
/// it. The accelerator uses Tauri syntax, e.g. "Ctrl+Shift+U".
fn register_shortcut(app: &tauri::AppHandle, accel: &str) -> Result<(), String> {
    use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
    let gs = app.global_shortcut();
    let _ = gs.unregister_all();
    let accel = accel.trim();
    if accel.is_empty() {
        return Ok(());
    }
    let shortcut: Shortcut = accel
        .parse()
        .map_err(|_| format!("could not parse shortcut \"{accel}\""))?;
    gs.on_shortcut(shortcut, |app, _shortcut, event| {
        if event.state() == ShortcutState::Pressed {
            let pos = app
                .cursor_position()
                .unwrap_or(tauri::PhysicalPosition::new(1200.0, 700.0));
            toggle_popover(app, pos);
        }
    })
    .map_err(|e| format!("register shortcut: {e}"))
}

#[tauri::command]
fn set_shortcut(app: tauri::AppHandle, shortcut: String) -> Result<(), String> {
    register_shortcut(&app, &shortcut)
}

/// Spends one banked Codex rate-limit reset credit. Irreversible — the
/// frontend shows a confirm dialog before calling this.
#[tauri::command]
async fn codex_redeem_credit(
    credit_id: String,
    provider_id: Option<String>,
    redeem_request_id: Option<String>,
) -> Result<providers::codex::RedeemOutcome, String> {
    // provider_id routes multi-account redeems; absent = the default card
    // (older frontend builds during an update overlap). redeem_request_id
    // is the frontend's per-credit idempotency key.
    let pid = provider_id.unwrap_or_else(|| "codex".into());
    providers::codex::redeem_credit(&pid, &credit_id, redeem_request_id).await
}

/// Spends one banked Claude limit reset (cedar_ember grant). Irreversible
/// — the frontend shows the same confirm dialog as Codex's before
/// calling this.
#[tauri::command]
async fn claude_redeem_credit(
    credit_id: String,
    provider_id: Option<String>,
    redeem_request_id: Option<String>,
) -> Result<providers::codex::RedeemOutcome, String> {
    let pid = provider_id.unwrap_or_else(|| "claude".into());
    providers::claude::redeem_credit(&pid, &credit_id, redeem_request_id.as_deref()).await
}

/// Updater with the app version stamped into the endpoint by us. Tauri's
/// `{{current_version}}` template arrives percent-encoded and never gets
/// substituted in query strings, so 0.4.17 installs literally reported
/// "?v={{current_version}}" — the version is now formatted in Rust.
/// GitHub stays as the automatic fallback; the pubkey comes from config.
fn updater_endpoint_strings(version: &str) -> [String; 2] {
    [
        format!("https://trypane.xyz/api/update?v={version}"),
        "https://github.com/ItsJazii/pane/releases/latest/download/latest.json".into(),
    ]
}

fn build_updater(app: &tauri::AppHandle) -> Result<tauri_plugin_updater::Updater, String> {
    build_updater_with(app, Some(std::time::Duration::from_secs(30)))
}

/// The install path skips the 30 s ceiling: that bound keeps a hung
/// manifest endpoint from stalling the background check loop, but applied
/// to download_and_install it would kill a slow connection mid-download.
fn build_updater_for_install(
    app: &tauri::AppHandle,
) -> Result<tauri_plugin_updater::Updater, String> {
    build_updater_with(app, None)
}

fn build_updater_with(
    app: &tauri::AppHandle,
    timeout: Option<std::time::Duration>,
) -> Result<tauri_plugin_updater::Updater, String> {
    use tauri_plugin_updater::UpdaterExt;
    let version = app.package_info().version.to_string();
    let endpoints = updater_endpoint_strings(&version)
        .into_iter()
        .map(|endpoint| endpoint.parse().map_err(|e| format!("endpoint parse: {e}")))
        .collect::<Result<Vec<_>, _>>()?;
    let builder = app
        .updater_builder()
        .endpoints(endpoints)
        .map_err(|e| e.to_string())?;
    let builder = match providers::proxy_url() {
        Some(proxy) if reqwest_updater::Proxy::all(proxy).is_ok() => {
            match proxy.parse() {
                Ok(url) => builder.proxy(url),
                Err(_) => builder,
            }
        }
        _ => builder,
    };
    let builder = match timeout {
        Some(t) => builder.timeout(t),
        None => builder,
    };
    builder.build().map_err(|e| e.to_string())
}

/// Downloads and installs a pending update, then restarts the app. Only
/// called from the frontend banner after check_for_update announced one.
#[tauri::command]
async fn install_update(app: tauri::AppHandle) -> Result<(), String> {
    let updater = build_updater_for_install(&app)?;
    match updater.check().await.map_err(|e| e.to_string())? {
        Some(update) => {
            update
                .download_and_install(|_, _| {}, || {})
                .await
                .map_err(|e| e.to_string())?;
            app.restart();
        }
        // The update the button promised is gone (yanked release, CDN
        // hiccup). Succeeding silently would strand the frontend in its
        // "Installing…" state — fail so the button can recover.
        None => Err("update no longer available — try again shortly".into()),
    }
}

async fn live_update_check(app: &tauri::AppHandle) -> Result<Option<String>, String> {
    Ok(build_updater(app)?
        .check()
        .await
        .map_err(|e| e.to_string())?
        .map(|u| u.version))
}

/// Update check for the footer. Launch and every popover open hit the
/// network — same as before the 0.4.49 4 h gate — so a just-published
/// release shows up the next time you open Pane.
#[tauri::command]
async fn check_update(app: tauri::AppHandle) -> Result<Option<String>, String> {
    live_update_check(&app).await
}

/// Quiet backup if the popover never opens: check at startup, then every
/// 4 h. A hit emits "update-available" so the footer can show the button.
/// 404 (no releases yet) and offline are non-events.
fn spawn_update_checker(app: &tauri::AppHandle) {
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            match live_update_check(&handle).await {
                Ok(Some(version)) => {
                    let _ = handle.emit("update-available", version);
                }
                Ok(None) => {}
                Err(e) => eprintln!("[pane] update check: {e}"),
            }
            tokio::time::sleep(std::time::Duration::from_secs(4 * 3600)).await;
        }
    });
}

// ---------------------------------------------------------------------------
// Tray + popover window plumbing
// ---------------------------------------------------------------------------

// Clicking the tray icon while the popover is open first steals focus
// (which hides the window) and then delivers the click event. Without a
// guard, that click would instantly re-open the window the user just
// closed. We remember when the last auto-hide happened and ignore tray
// clicks that arrive right after it.
static LAST_AUTO_HIDE_MS: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Tells WebView2 to release memory while the popover is hidden and return
/// to normal when it shows. Tauri doesn't expose wry's setter for this, so
/// we make the same COM calls wry does (SetMemoryUsageTargetLevel).
fn set_webview_memory_level(window: &tauri::WebviewWindow, low: bool) {
    let _ = window.with_webview(move |webview| unsafe {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL,
        };
        use windows_core::Interface;
        if let Ok(core) = webview.controller().CoreWebView2() {
            if let Ok(wv19) = core.cast::<ICoreWebView2_19>() {
                let level = COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL(if low { 1 } else { 0 });
                let _ = wv19.SetMemoryUsageTargetLevel(level);
            }
        }
    });
}

/// A native hide need not trigger a WebView blur/visibility event.
fn popover_hidden(window: &tauri::WebviewWindow) {
    let _ = window.emit("popover-hidden", ());
    set_webview_memory_level(window, true);
}

/// Hide the dashboard without the tray-click reopen dance.
#[tauri::command]
fn hide_popover(app: tauri::AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    if window.is_visible().unwrap_or(false) && window.hide().is_ok() {
        popover_hidden(&window);
    }
}

#[derive(Clone, Copy)]
struct ScreenRect {
    x: i64,
    y: i64,
    width: i64,
    height: i64,
}

#[derive(Clone, Copy, Default)]
struct WindowInsets {
    left: i64,
    top: i64,
    right: i64,
    bottom: i64,
}

fn popover_origin(
    click: (i64, i64),
    size: (i64, i64),
    monitor: ScreenRect,
    work: ScreenRect,
) -> (i64, i64) {
    enum TaskbarEdge {
        Bottom,
        Top,
        Left,
        Right,
    }

    let left = (work.x - monitor.x).max(0);
    let top = (work.y - monitor.y).max(0);
    let right = (monitor.x + monitor.width - work.x - work.width).max(0);
    let bottom = (monitor.y + monitor.height - work.y - work.height).max(0);
    let max_inset = bottom.max(top).max(left).max(right);
    let edge = [
        (TaskbarEdge::Bottom, bottom),
        (TaskbarEdge::Top, top),
        (TaskbarEdge::Left, left),
        (TaskbarEdge::Right, right),
    ]
        .into_iter()
        .find_map(|(edge, inset)| (inset == max_inset).then_some(edge))
        .unwrap_or(TaskbarEdge::Bottom);

    let (x, y) = match edge {
        TaskbarEdge::Top => (click.0 - size.0, work.y),
        TaskbarEdge::Left => (work.x, click.1 - size.1),
        TaskbarEdge::Right => (work.x + work.width - size.0, click.1 - size.1),
        TaskbarEdge::Bottom => (click.0 - size.0, work.y + work.height - size.1),
    };
    let clamp = |origin: i64, start: i64, extent: i64, length: i64| {
        if length >= extent {
            start
        } else {
            origin.clamp(start, start + extent - length)
        }
    };
    (
        clamp(x, work.x, work.width, size.0),
        clamp(y, work.y, work.height, size.1),
    )
}

/// The physical size a window of `size` at scale `from` has at scale
/// `to` — its logical size is what stays the same across monitors.
fn size_at_scale(size: tauri::PhysicalSize<u32>, from: f64, to: f64) -> tauri::PhysicalSize<u32> {
    if !(from > 0.0 && to > 0.0) || (from - to).abs() < 0.001 {
        return size;
    }
    let scale = |v: u32| (f64::from(v) * to / from).round().max(1.0) as u32;
    tauri::PhysicalSize::new(scale(size.width), scale(size.height))
}

/// `size` at the target scale, when that is larger than it is now — the
/// only case worth placing for ahead of the rescale (see toggle_popover).
fn larger_size_at_scale(
    size: tauri::PhysicalSize<u32>,
    from: f64,
    to: f64,
) -> Option<tauri::PhysicalSize<u32>> {
    let scaled = size_at_scale(size, from, to);
    (scaled.width > size.width || scaled.height > size.height).then_some(scaled)
}

fn popover_outer_origin(
    click: (i64, i64),
    outer_size: (i64, i64),
    monitor: ScreenRect,
    work: ScreenRect,
    insets: WindowInsets,
) -> (i64, i64) {
    let inner_size = (
        (outer_size.0 - insets.left - insets.right).max(0),
        (outer_size.1 - insets.top - insets.bottom).max(0),
    );
    let (x, y) = popover_origin(click, inner_size, monitor, work);
    (x - insets.left, y - insets.top)
}

fn window_insets(window: &tauri::WebviewWindow, outer_size: tauri::PhysicalSize<u32>) -> WindowInsets {
    let (Ok(outer), Ok(inner), Ok(inner_size)) = (
        window.outer_position(),
        window.inner_position(),
        window.inner_size(),
    ) else {
        return WindowInsets::default();
    };
    let valid = |value: i64| if (0..=128).contains(&value) { value } else { 0 };
    let left = valid(i64::from(inner.x) - i64::from(outer.x));
    let top = valid(i64::from(inner.y) - i64::from(outer.y));
    WindowInsets {
        left,
        top,
        right: valid(i64::from(outer_size.width) - i64::from(inner_size.width) - left),
        bottom: valid(i64::from(outer_size.height) - i64::from(inner_size.height) - top),
    }
}

fn toggle_popover(app: &tauri::AppHandle, click: tauri::PhysicalPosition<f64>) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };

    if window.is_visible().unwrap_or(false) {
        if window.hide().is_ok() {
            popover_hidden(&window);
        }
        return;
    }

    if now_ms().saturating_sub(LAST_AUTO_HIDE_MS.load(Ordering::Relaxed)) < 300 {
        return;
    }

    set_webview_memory_level(&window, false);

    let size = window
        .outer_size()
        .unwrap_or(tauri::PhysicalSize::new(380, 600));
    // The widget reopens wherever the user last dragged it.
    let anchor = !widget::widget_mode();
    let mut placed_for: Option<tauri::PhysicalSize<u32>> = None;
    let mut reanchor = None;
    if let Some(monitor) = window
        .monitor_from_point(click.x, click.y)
        .ok()
        .flatten()
        .or_else(|| window.primary_monitor().ok().flatten())
        .filter(|_| anchor)
    {
        let rect = ScreenRect {
            x: i64::from(monitor.position().x),
            y: i64::from(monitor.position().y),
            width: i64::from(monitor.size().width),
            height: i64::from(monitor.size().height),
        };
        let area = monitor.work_area();
        let work = ScreenRect {
            x: i64::from(area.position.x),
            y: i64::from(area.position.y),
            width: i64::from(area.size.width),
            height: i64::from(area.size.height),
        };
        // Places the popover as if it had `size`, with the frame the
        // window has right now.
        let popover = window.clone();
        let place = move |size: tauri::PhysicalSize<u32>| {
            let current = popover.outer_size().unwrap_or(size);
            let (x, y) = popover_outer_origin(
                (click.x as i64, click.y as i64),
                (i64::from(size.width), i64::from(size.height)),
                rect,
                work,
                window_insets(&popover, current),
            );
            let _ = popover.set_position(tauri::PhysicalPosition::new(
                x.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
                y.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
            ));
        };
        // The window keeps its logical size, so Windows rescales it when
        // it lands on a monitor with a different DPI — and a window that
        // straddles two monitors keeps the DPI of the one holding most
        // of it. So:
        // 1. Stage it by the size it has now. That puts its whole
        //    rectangle on the target monitor, whichever way the scale
        //    differs.
        place(size);
        placed_for = Some(size);
        match window.outer_size() {
            // 2. The move already rescaled it: place it by its real size.
            Ok(actual) if actual != size => {
                place(actual);
                placed_for = Some(actual);
            }
            // 3. Not rescaled yet (that can wait until it is shown), and
            //    it is about to grow: pre-place it for the larger size,
            //    or its bottom ends up under the taskbar. Its present,
            //    smaller rectangle stays on the target monitor. A window
            //    about to shrink keeps the staged spot — it shrinks
            //    inside the work area.
            _ => {
                if let Some(larger) = larger_size_at_scale(
                    size,
                    window.scale_factor().unwrap_or(1.0),
                    monitor.scale_factor(),
                ) {
                    place(larger);
                    placed_for = Some(larger);
                }
            }
        }
        reanchor = Some(place);
    }
    let _ = window.show();
    let _ = window.set_focus();
    // 4. Showing it can be what applies the rescale. If its size is now
    //    neither the one it came in with nor the one it was placed for,
    //    tuck it into the corner by its real size. A size still equal to
    //    the incoming one only means the rescale has not happened yet.
    if let (Some(place), Ok(actual)) = (reanchor, window.outer_size()) {
        if actual != size && Some(actual) != placed_for {
            place(actual);
        }
    }
    let _ = window.emit("popover-shown", ());
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // Second launches just poke the existing instance's popover open
        // instead of spawning a duplicate tray icon (Mac parity).
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            let pos = app
                .cursor_position()
                .unwrap_or(tauri::PhysicalPosition::new(1200.0, 700.0));
            toggle_popover(app, pos);
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            fetch_usage,
            cached_usage,
            fetch_spend,
            set_api_key,
            minimax_accounts_list,
            minimax_key_save,
            minimax_account_rename,
            minimax_account_remove,
            onenewapi_list_sites,
            onenewapi_probe_site,
            onenewapi_create_site,
            onenewapi_update_site,
            onenewapi_delete_site,
            onenewapi_create_key,
            onenewapi_update_key,
            onenewapi_delete_key,
            sub2api_list_sites,
            sub2api_create_site,
            sub2api_update_site,
            sub2api_delete_site,
            sub2api_create_key,
            sub2api_update_key,
            sub2api_delete_key,
            get_config,
            season_window_now,
            set_config,
            check_dir,
            system_ui_locale,
            get_autostart,
            set_autostart,
            sync_tray_surfaces,
            open_link,
            copy_share_image,
            set_shortcut,
            codex_redeem_credit,
            claude_redeem_credit,
            install_update,
            check_update,
            widget::widget_apply,
            widget::widget_start_drag,
            hide_popover
        ])
        .setup(|app| {
            spawn_update_checker(app.handle());
            let quit = MenuItem::with_id(
                app,
                "quit",
                i18n::quit_label(&config_with_defaults(load_config())),
                true,
                None::<&str>,
            )?;
            let menu = Menu::with_items(app, &[&quit])?;

            TrayIconBuilder::with_id("tray")
                .icon(app.default_window_icon().unwrap().clone())
                .tooltip("Pane")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| {
                    if event.id.as_ref() == "quit" {
                        app.exit(0);
                    }
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        position,
                        ..
                    } = event
                    {
                        toggle_popover(tray.app_handle(), position);
                    }
                })
                .build(app)?;

            // The popover starts hidden, so start the webview in low-memory
            // mode too; it flips to normal the first time it is shown.
            if let Some(wv) = app.get_webview_window("main") {
                set_webview_memory_level(&wv, true);
            }

            widget::init_from_config(&load_config(), app.handle());
            widget::spawn_taskbar_keeper(app.handle());

            httpapi::start();

            let saved_shortcut = load_config()
                .get("shortcut")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if let Err(e) = register_shortcut(app.handle(), &saved_shortcut) {
                eprintln!("[pane] shortcut: {e}");
            }

            // Start with Windows is on by default (like the Mac app's
            // launch-at-login) and re-asserted each launch so the registry
            // entry follows the exe if it moves — e.g. loose exe → installed.
            // Only an explicit "off" in Settings is respected. Skipped in dev
            // builds so the debug exe never registers itself.
            if !cfg!(debug_assertions) {
                let wants_autostart = load_config()
                    .get("autostart")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                if wants_autostart {
                    use tauri_plugin_autostart::ManagerExt;
                    let _ = app.autolaunch().enable();
                }
            }

            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let WindowEvent::Focused(false) = event {
                    // The widget stays on screen instead of auto-hiding.
                    if widget::widget_mode() {
                        return;
                    }
                    if window.hide().is_ok() {
                        LAST_AUTO_HIDE_MS.store(now_ms(), Ordering::Relaxed);
                        if let Some(wv) = window.app_handle().get_webview_window("main") {
                            popover_hidden(&wv);
                        }
                    }
                }
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::{
        current_credential_scoped_generations, guarded, is_credential_scoped_card,
        is_plain_api_key_provider, set_api_key_in, stored_pane_api_key,
        cached_kimi_ok_from, cached_onenewapi_id_is_configured, card_is_disabled,
        commit_strip_state_after_apply, fail_state, load_config_from, set_config_in,
        fold_moonshot_into_kimi, forget_onenewapi_key_ids, forget_provider_snapshot,
        is_kimi_wallet_label, last_ok, onenewapi_after_site_save,
        onenewapi_apply_zero_to_one_enable, key_card_snapshot_generations, persist_last_ok_at,
        persist_config_at, ConfigPersistIo,
        key_cards_purge_restore_patch, purge_onenewapi_cards, purge_onenewapi_cards_coordinated,
        purge_onenewapi_cards_with, purge_key_cards_from_config,
        rename_cached_snapshot, rename_cached_snapshot_in, rename_cached_snapshots_in,
        restore_kimi_wallet_rows,
        hydrate_fetch_time, restore_last_success_after_error,
        retain_current_key_card_results, strip_entry_application_order, strip_icon_ids_to_clear,
        strip_is_active, strip_provider_id_is_allowed, strip_reset_ids, telemetry_starred_id,
        is_stable_metric_label,
        bench_for_error, updater_endpoint_strings, CachedSnap, FailState,
        KeyCardMutationGuard, StripEntry, SNAPSHOT_CACHE_MS, SNAPSHOT_CACHE_NEEDS_FLUSH,
        STALE_GRACE_MS, TEST_PERSIST_LAST_OK_FAIL,
    };
    use crate::alerts;
    use crate::providers::antigravity::Login;
    use crate::providers::droid;
    use crate::providers::{Metric, Snapshot};
    use serde_json::{json, Value};
    use std::collections::{HashMap, HashSet};
    use std::sync::atomic::Ordering;

    fn strip_entry(id: &str, value: u32) -> StripEntry {
        StripEntry {
            id: id.into(),
            logo: vec![0; 32 * 32 * 4],
            values: vec![value],
            tooltip: id.into(),
        }
    }

    #[test]
    fn antigravity_switch_discards_alert_history_even_without_a_cached_card() {
        let cfg = json!({"notifyReset": true, "locale": "en"});
        let week = 7 * 86_400_000_i64;
        let first = chrono::Utc::now().timestamp_millis() + 3_600_000;
        let observe = |login, used, reset| {
            let row = Metric::progress("Weekly", used, None).with_reset(Some(reset), Some(week));
            let snap = Snapshot::ok("antigravity", "Antigravity", None, vec![row]);
            super::evaluate_usage_alerts(&[snap], &cfg, Some(login), false)
        };
        let a = Login::Unified(100);
        let b = Login::Unified(200);
        alerts::forget_snapshot("antigravity");
        assert!(observe(a, 80.0, first).is_empty());
        assert!(observe(b, 0.0, first + week).is_empty());
        // Switching back is also a new baseline, even with no disk writes.
        assert!(observe(a, 0.0, first + 2 * week).is_empty());

        // A real rollover on the same login still notifies exactly once.
        assert_eq!(observe(a, 0.0, first + 3 * week).len(), 1);
        assert!(observe(a, 0.0, first + 3 * week).is_empty());
        // A discarded in-flight reading must also reset the baseline.
        super::evaluate_usage_alerts(&[], &cfg, Some(a), true);
        assert!(observe(a, 0.0, first + 4 * week).is_empty());
        alerts::forget_snapshot("antigravity");
    }

    #[test]
    fn bench_for_error_honors_only_a_positive_retry_after() {
        // A zero Retry-After means "unknown", not "retry now" — the card
        // still takes the fixed 429 bench.
        assert_eq!(
            bench_for_error("usage endpoint: HTTP 429 (retry_after_s=0)"),
            (300_000, None)
        );
        assert_eq!(
            bench_for_error("usage endpoint: HTTP 429 (retry_after_s=120)"),
            (120_000, Some(120_000))
        );
        assert_eq!(
            bench_for_error("usage endpoint: HTTP 429 (retry_after_s=99999)"),
            (3_600_000, Some(3_600_000))
        );
        assert_eq!(
            bench_for_error("usage endpoint: HTTP 500 Internal Server Error"),
            (60_000, None)
        );
        assert_eq!(
            bench_for_error("usage endpoint: HTTP 429 Too Many Requests"),
            (300_000, None)
        );
        // Anthropic's usage endpoint signals its hourly limit as a 403
        // with a rate_limit_error body — the error string reads "rate
        // limited", so it must bench like a 429, not as a plain error
        // (and honor the vendor's Retry-After).
        assert_eq!(
            bench_for_error("usage endpoint: rate limited (status 403, retry_after_s=3600)"),
            (3_600_000, Some(3_600_000))
        );
        assert_eq!(
            bench_for_error("usage endpoint: rate limited (status 403)"),
            (300_000, None)
        );
        assert_eq!(
            bench_for_error("usage endpoint: HTTP 403 Forbidden"),
            (60_000, None)
        );
    }

    #[test]
    fn updater_prefers_trypane_then_github() {
        assert_eq!(
            updater_endpoint_strings("0.4.46"),
            [
                "https://trypane.xyz/api/update?v=0.4.46".to_string(),
                "https://github.com/ItsJazii/pane/releases/latest/download/latest.json".to_string(),
            ]
        );
    }

    #[test]
    fn kimi_wallet_labels() {
        assert!(is_kimi_wallet_label("API"));
        assert!(is_kimi_wallet_label("Balance"));
        assert!(!is_kimi_wallet_label("Session"));
        assert!(!is_kimi_wallet_label("Weekly"));
    }

    #[test]
    fn restore_wallet_rows_when_api_missing() {
        let mut current = Snapshot::ok(
            "kimi",
            "Kimi Code",
            None,
            vec![Metric::progress("Session", 0.0, None)],
        );
        current.warning = Some("Moonshot API wallet couldn't refresh".into());
        let previous = Snapshot::ok(
            "kimi",
            "Kimi Code",
            None,
            vec![
                Metric::progress("Session", 10.0, None),
                Metric::progress("API", 24.0, None),
                Metric::text("Balance", "$152.00".into()),
            ],
        );
        restore_kimi_wallet_rows(&mut current, &previous);
        let labels: Vec<_> = current.metrics.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(labels, ["Session", "API", "Balance"]);
    }

    #[test]
    fn restore_wallet_rows_skips_when_api_present() {
        let mut current = Snapshot::ok(
            "kimi",
            "Kimi Code",
            None,
            vec![
                Metric::progress("Session", 0.0, None),
                Metric::progress("API", 1.0, None),
            ],
        );
        let previous = Snapshot::ok(
            "kimi",
            "Kimi Code",
            None,
            vec![Metric::progress("API", 99.0, None)],
        );
        restore_kimi_wallet_rows(&mut current, &previous);
        let api = current.metrics.iter().find(|m| m.label == "API").unwrap();
        assert!((api.used_percent.unwrap() - 1.0).abs() < 0.01);
    }

    #[test]
    fn cached_kimi_ok_ignores_stale_or_missing_entries() {
        let now = 1_800_000_000_000i64;
        let fresh = json!({"kimi": {"at": now - 60_000, "snap": {"status": "ok"}}});
        assert!(cached_kimi_ok_from(&fresh, now));
        let old = json!({"kimi": {"at": now - SNAPSHOT_CACHE_MS - 1, "snap": {"status": "ok"}}});
        assert!(!cached_kimi_ok_from(&old, now));
        let err = json!({"kimi": {"at": now, "snap": {"status": "error"}}});
        assert!(!cached_kimi_ok_from(&err, now));
        assert!(!cached_kimi_ok_from(&json!({}), now));
    }

    #[test]
    fn tray_strip_order_change_rebuilds_all_pairs_right_to_left() {
        let previous = vec![strip_entry("claude", 50), strip_entry("codex", 60)];
        let next = vec![strip_entry("codex", 60), strip_entry("claude", 50)];

        let reset_ids = strip_reset_ids(&previous, &next);
        let application_ids: Vec<&str> = strip_entry_application_order(&next, true)
            .into_iter()
            .map(|entry| entry.id.as_str())
            .collect();

        assert_eq!(reset_ids, vec!["claude", "codex"]);
        assert_eq!(application_ids, vec!["claude", "codex"]);
    }

    #[test]
    fn tray_strip_value_change_keeps_existing_pairs() {
        let previous = vec![strip_entry("claude", 50), strip_entry("codex", 60)];
        let next = vec![strip_entry("claude", 40), strip_entry("codex", 30)];

        assert!(strip_reset_ids(&previous, &next).is_empty());
    }

    #[test]
    fn failed_tray_strip_clear_invalidates_cache_so_retry_rebuilds() {
        let previous = vec![strip_entry("claude", 50), strip_entry("codex", 60)];
        let same_order = previous.clone();
        let reordered = vec![strip_entry("codex", 60), strip_entry("claude", 50)];
        let mut cached = previous.clone();

        let result: Result<(), String> = Err("native tray update failed".into());
        assert!(commit_strip_state_after_apply(&mut cached, &same_order, result).is_err());
        cached.clear();

        assert!(!strip_reset_ids(&cached, &same_order).is_empty());
        assert!(!strip_reset_ids(&cached, &reordered).is_empty());
    }

    #[test]
    fn successful_tray_strip_apply_commits_the_new_state() {
        let previous = vec![strip_entry("claude", 50), strip_entry("codex", 60)];
        let next = vec![strip_entry("codex", 60), strip_entry("claude", 50)];
        let mut cached = previous;

        assert!(commit_strip_state_after_apply(&mut cached, &next, Ok(())).is_ok());
        assert!(strip_reset_ids(&cached, &next).is_empty());
    }

    #[test]
    fn strip_is_inactive_when_apply_failed() {
        assert!(!strip_is_active(false, &[strip_entry("claude", 50)]));
    }

    #[test]
    fn strip_is_inactive_when_entries_are_empty() {
        assert!(!strip_is_active(true, &[]));
        assert!(!strip_is_active(false, &[]));
    }

    #[test]
    fn strip_is_active_when_apply_succeeded_with_entries() {
        assert!(strip_is_active(true, &[strip_entry("claude", 50)]));
    }

    #[test]
    fn strip_clear_ids_include_family_and_account_cards() {
        let known = vec![strip_entry("claude@work", 50)];
        let attempted = vec![strip_entry("codex", 40)];
        let ids = strip_icon_ids_to_clear(&known, &attempted);
        assert!(ids.contains(&"claude".into()));
        assert!(ids.contains(&"claude@work".into()));
        assert!(ids.contains(&"codex".into()));
    }

    #[test]
    fn retired_cursor_strip_id_is_rejected() {
        assert!(!strip_provider_id_is_allowed("cursor"));
        assert!(!strip_provider_id_is_allowed("cursor@work"));
        assert!(strip_provider_id_is_allowed("grok"));
    }

    #[test]
    fn sub2api_refresh_failure_keeps_history_and_marks_it_stale_immediately() {
        let previous = Snapshot::ok(
            "sub2api@wallet", "Panel · Key 1", None,
            vec![Metric::progress("Total quota", 25.0, None)],
        );
        let mut current = Snapshot::error("sub2api@wallet", "Panel · Key 1", "HTTP 401".into());
        assert!(restore_last_success_after_error(&mut current, &previous, 1_000));
        assert!(current.stale);
        assert!(current.attempt_failed);
        assert_eq!(current.warning.as_deref(), Some("HTTP 401"));
        assert_eq!(current.metrics[0].used_percent, Some(25.0));
    }

    #[test]
    fn sub2api_history_remains_readable_after_a_day_offline() {
        let previous = Snapshot::ok("sub2api@offline", "Panel · Offline", None,
            vec![Metric::text("Balance", "$8.00".into())]);
        let mut current = Snapshot::error("sub2api@offline", "Panel · Offline", "Network error".into());
        assert!(restore_last_success_after_error(&mut current, &previous, SNAPSHOT_CACHE_MS + 1));
        assert!(current.stale);
        assert_eq!(current.metrics[0].value.as_deref(), Some("$8.00"));
        assert_eq!(current.warning.as_deref(), Some("Network error"));
    }

    /// An expired Droid login restores quietly — last good numbers, no
    /// "Outdated" badge, no warning. Opening Droid renews it anyway.
    #[test]
    fn droid_expired_login_restores_without_the_stale_badge() {
        let previous = Snapshot::ok("droid", "Droid", None,
            vec![Metric::progress("Session", 25.0, None)]);
        let mut current = Snapshot::error(
            "droid",
            "Droid",
            droid::EXPIRED_MSG.into(),
        );
        assert!(restore_last_success_after_error(&mut current, &previous, STALE_GRACE_MS + 1));
        assert_eq!(current.status, "ok");
        assert!(!current.stale);
        assert!(current.warning.is_none());
        assert!(current.attempt_failed);

        // Any other error still marks the restore stale as before.
        let mut current = Snapshot::error("droid", "Droid", "timeout".into());
        assert!(restore_last_success_after_error(&mut current, &previous, STALE_GRACE_MS + 1));
        assert!(current.stale);
        assert_eq!(current.warning.as_deref(), Some("timeout"));

        // Past the cache window there is nothing to restore to.
        let mut current = Snapshot::error(
            "droid",
            "Droid",
            droid::EXPIRED_MSG.into(),
        );
        assert!(!restore_last_success_after_error(&mut current, &previous, SNAPSHOT_CACHE_MS + 1));
    }

    #[test]
    fn sub2api_family_and_key_choices_are_independent() {
        let family = vec!["sub2api".into(), "sub2api@b".into()];
        assert!(card_is_disabled("sub2api@a", &family));
        assert!(card_is_disabled("sub2api@b", &family));
        assert!(!card_is_disabled("onenewapi@a", &family));
        let key_only = vec!["sub2api@b".into()];
        assert!(!card_is_disabled("sub2api@a", &key_only));
        assert!(card_is_disabled("sub2api@b", &key_only));
    }

    #[test]
    fn sub2api_changed_key_rejects_late_result_and_keeps_other_keys() {
        let ids = ["sub2api@changed".to_string(), "sub2api@unrelated".to_string()];
        let expected = key_card_snapshot_generations(ids.clone());
        drop(KeyCardMutationGuard::begin(vec![ids[0].clone()]));
        let current = key_card_snapshot_generations(ids.clone());
        let mut snapshots = ids.iter().map(|id| Snapshot::ok(id, "Panel · Key", None, vec![]))
            .collect::<Vec<_>>();
        retain_current_key_card_results(&mut snapshots, &expected, &current);
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].id, "sub2api@unrelated");
    }

    #[test]
    fn sub2api_delete_removes_only_its_card_settings() {
        let mut cfg = json!({
            "disabled": ["sub2api", "sub2api@drop", "sub2api@keep", "onenewapi@drop"],
            "layout": {
                "providerOrder": ["sub2api@drop", "onenewapi@drop", "sub2api@keep"],
                "providers": {"sub2api@drop": {"hidden": ["Balance"]}, "sub2api@keep": {"starred": ["Balance"]}}
            },
            "pinned": {"provider": "sub2api@drop", "label": "Primary quota"},
            "trayProviders": ["sub2api@drop", "sub2api@keep"]
        });
        purge_key_cards_from_config(&mut cfg, &["sub2api@drop".into()]);
        assert_eq!(cfg["disabled"], json!(["sub2api", "sub2api@keep", "onenewapi@drop"]));
        assert_eq!(cfg["layout"]["providerOrder"], json!(["onenewapi@drop", "sub2api@keep"]));
        assert_eq!(cfg["layout"]["providers"], json!({"sub2api@keep": {"starred": ["Balance"]}}));
        assert!(cfg["pinned"].is_null());
        assert_eq!(cfg["trayProviders"], json!(["sub2api@keep"]));
    }

    #[test]
    fn sub2api_rename_preserves_usage_and_rotation_clears_only_that_key() {
        let changed = "sub2api@lifecycle-changed";
        let other = "sub2api@lifecycle-other";
        let _changed = SnapCacheGuard::new(changed);
        let _other = SnapCacheGuard::new(other);
        for id in [changed, other] {
            last_ok().lock().unwrap().insert(id.into(), CachedSnap {
                at: 42,
                snap: Snapshot::ok(id, "Original · Key", None,
                    vec![Metric::text("Balance", "$8.00".into())]),
            });
            fail_state().lock().unwrap().insert(id.into(), FailState {
                until_ms: i64::MAX, note: "HTTP 401".into(),
            });
        }
        rename_cached_snapshot(changed, "Renamed · Key".into()).unwrap();
        {
            let map = last_ok().lock().unwrap();
            let entry = &map[changed];
            assert_eq!(entry.at, 42);
            assert_eq!(entry.snap.id, changed);
            assert_eq!(entry.snap.name, "Renamed · Key");
            assert_eq!(entry.snap.metrics[0].value.as_deref(), Some("$8.00"));
            assert_eq!(map[other].snap.name, "Original · Key");
        }
        alerts::insert_state_for_test(&format!("{changed}:Total quota"));
        super::forget_sub2api_key_ids(["lifecycle-changed".into()]).unwrap();
        assert!(!last_ok().lock().unwrap().contains_key(changed));
        assert!(!fail_state().lock().unwrap().contains_key(changed));
        assert!(!alerts::has_state_for_test(&format!("{changed}:Total quota")));
        assert!(last_ok().lock().unwrap().contains_key(other));
        assert!(fail_state().lock().unwrap().contains_key(other));
    }

    #[test]
    fn recent_error_fallback_within_grace_is_not_marked_stale() {
        let previous = Snapshot::ok(
            "codex",
            "Codex",
            None,
            vec![Metric::progress("Weekly", 25.0, None)],
        );
        let mut current = Snapshot::error("codex", "Codex", "timeout".into());

        assert!(restore_last_success_after_error(
            &mut current,
            &previous,
            1_000
        ));
        assert_eq!(current.status, "ok");
        assert!(!current.stale);
        assert!(current.attempt_failed);
        assert_eq!(current.warning, None);
        assert_eq!(current.metrics[0].used_percent, Some(25.0));
    }

    #[test]
    fn recent_error_fallback_after_grace_is_marked_stale() {
        let previous = Snapshot::ok(
            "codex",
            "Codex",
            None,
            vec![Metric::progress("Weekly", 25.0, None)],
        );
        let mut current = Snapshot::error("codex", "Codex", "timeout".into());

        assert!(restore_last_success_after_error(
            &mut current,
            &previous,
            STALE_GRACE_MS + 1,
        ));
        assert_eq!(current.status, "ok");
        assert!(current.stale);
        assert!(current.attempt_failed);
        assert_eq!(current.warning.as_deref(), Some("timeout"));
        assert_eq!(current.metrics[0].used_percent, Some(25.0));
    }

    #[test]
    fn old_cache_without_fetched_at_publishes_the_cache_clock() {
        let raw = r#"{"codex":{"at":1800000000000,"snap":{"id":"codex","name":"Codex","plan":null,"status":"ok","error":null,"metrics":[],"stale":false,"warning":null}}}"#;
        let map: std::collections::HashMap<String, CachedSnap> =
            serde_json::from_str(raw).unwrap();
        let entry = &map["codex"];
        assert!(entry.snap.fetched_at.is_none());
        let mut s = entry.snap.clone();
        hydrate_fetch_time(&mut s, entry.at);
        let json = crate::httpapi::provider_json(&s, "2026-09-05T00:00:00Z");
        assert_eq!(json["fetchedAt"], "2027-01-15T08:00:00Z");
        assert_eq!(json["status"], "ok");
    }

    #[test]
    fn expired_error_fallback_is_not_restored() {
        let previous = Snapshot::ok(
            "codex",
            "Codex",
            None,
            vec![Metric::progress("Weekly", 25.0, None)],
        );
        let mut current = Snapshot::error("codex", "Codex", "timeout".into());

        assert!(!restore_last_success_after_error(
            &mut current,
            &previous,
            SNAPSHOT_CACHE_MS + 1,
        ));
        assert_eq!(current.status, "error");
        assert!(!current.stale);
    }

    #[test]
    fn fold_keeps_moonshot_when_kimi_has_no_wallet() {
        let mut all = vec![
            Snapshot::ok(
                "kimi",
                "Kimi Code",
                None,
                vec![Metric::progress("Session", 0.0, None)],
            ),
            Snapshot::ok(
                "moonshot",
                "Kimi API",
                None,
                vec![Metric::progress("Credits used", 24.0, None)],
            ),
        ];
        fold_moonshot_into_kimi(&mut all);
        assert!(all.iter().any(|s| s.id == "moonshot"));
    }

    #[test]
    fn fold_hides_moonshot_when_kimi_has_wallet_or_moonshot_is_empty() {
        let mut with_api = vec![
            Snapshot::ok(
                "kimi",
                "Kimi Code",
                None,
                vec![
                    Metric::progress("Session", 0.0, None),
                    Metric::progress("API", 24.0, None),
                ],
            ),
            Snapshot::ok(
                "moonshot",
                "Kimi API",
                None,
                vec![Metric::progress("Credits used", 24.0, None)],
            ),
        ];
        fold_moonshot_into_kimi(&mut with_api);
        assert!(!with_api.iter().any(|s| s.id == "moonshot"));

        let mut empty_moon = vec![
            Snapshot::ok(
                "kimi",
                "Kimi Code",
                None,
                vec![Metric::progress("Session", 0.0, None)],
            ),
            Snapshot::no_credentials("moonshot", "Kimi API", "paste a key"),
        ];
        fold_moonshot_into_kimi(&mut empty_moon);
        assert!(!empty_moon.iter().any(|s| s.id == "moonshot"));
    }

    #[test]
    fn card_is_disabled_onenewapi_family_gates_keys_not_claude() {
        let family = vec!["onenewapi".into()];
        assert!(card_is_disabled("onenewapi@abc", &family));
        assert!(card_is_disabled("onenewapi", &family));
        assert!(!card_is_disabled("claude@home", &family));
        let one_key = vec!["onenewapi@abc".into()];
        assert!(card_is_disabled("onenewapi@abc", &one_key));
        assert!(!card_is_disabled("onenewapi@def", &one_key));
        let claude = vec!["claude".into()];
        assert!(card_is_disabled("claude", &claude));
        assert!(!card_is_disabled("claude@home", &claude));
    }

    #[test]
    fn onenewapi_zero_to_one_auto_enable_clears_family_and_new_key() {
        let mut disabled = vec![
            json!("onenewapi"),
            json!("onenewapi@abc"),
            json!("onenewapi@other"),
            json!("claude"),
        ];
        onenewapi_apply_zero_to_one_enable(&mut disabled, "abc");
        assert_eq!(disabled, vec![json!("onenewapi@other"), json!("claude")]);
    }

    #[test]
    fn onenewapi_zero_to_one_does_not_add_the_new_key_to_disabled() {
        let mut disabled: Vec<Value> = vec![];
        onenewapi_apply_zero_to_one_enable(&mut disabled, "abc");
        assert!(disabled.is_empty());
    }

    struct TempConfig {
        dir: std::path::PathBuf,
    }

    impl TempConfig {
        fn new() -> Self {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "pane-config-{}-{stamp}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self { dir }
        }
    }

    impl Drop for TempConfig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn snowfall_opt_out_survives_restarts_and_season_changes() {
        let tmp = TempConfig::new();
        let christmas = chrono::NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
        let cfg = set_config_in(&tmp.dir, json!({"seasonalThemes": false})).unwrap();
        assert_eq!(cfg["snowfall"], true);
        assert_eq!(super::active_season(&cfg, christmas), None);
        set_config_in(&tmp.dir, json!({"snowfall": false})).unwrap();
        let cfg = set_config_in(&tmp.dir, json!({"seasonalThemes": true})).unwrap();
        assert_eq!(super::active_season(&cfg, christmas), Some("christmas"));
        let restored = super::config_with_defaults(super::load_config_from(&tmp.dir));
        assert_eq!(restored["snowfall"], false);
    }

    #[test]
    fn concurrent_config_patches_keep_both_updates() {
        let tmp = TempConfig::new();
        std::fs::write(tmp.dir.join("config.json"), "{}").unwrap();
        for round in 0..8 {
            std::fs::write(tmp.dir.join("config.json"), "{}").unwrap();
            let dir_a = tmp.dir.clone();
            let dir_b = tmp.dir.clone();
            let t1 = std::thread::spawn(move || set_config_in(&dir_a, json!({ "disabled": ["claude"] })));
            let t2 = std::thread::spawn(move || set_config_in(&dir_b, json!({ "locale": "zh" })));
            t1.join()
                .expect("disabled patch thread")
                .unwrap_or_else(|e| panic!("round {round} disabled patch: {e}"));
            t2.join()
                .expect("locale patch thread")
                .unwrap_or_else(|e| panic!("round {round} locale patch: {e}"));
            let cfg = load_config_from(&tmp.dir);
            assert_eq!(
                cfg["disabled"],
                json!(["claude"]),
                "round {round} lost disabled patch"
            );
            assert_eq!(cfg["locale"], json!("zh"), "round {round} lost locale patch");
        }
    }

    fn no_tmp_leftovers(dir: &std::path::Path) -> bool {
        std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .all(|e| !e.file_name().to_string_lossy().ends_with(".tmp"))
    }

    fn fail_write(_path: &std::path::Path, _raw: &str) -> std::io::Result<()> {
        Err(std::io::Error::other("disk full"))
    }

    fn partial_write(path: &std::path::Path, raw: &str) -> std::io::Result<()> {
        std::fs::write(path, &raw[..raw.len() / 2])?;
        Err(std::io::Error::other("disk full"))
    }

    fn fail_replace(_tmp: &std::path::Path, _path: &std::path::Path) -> std::io::Result<()> {
        Err(std::io::Error::other("file in use"))
    }

    #[test]
    fn non_object_main_config_does_not_clobber_or_lose_the_backup() {
        let tmp = TempConfig::new();
        let good = json!({"locale": "zh"});
        std::fs::write(
            tmp.dir.join("config.json.bak"),
            serde_json::to_string(&good).unwrap(),
        )
        .unwrap();
        std::fs::write(tmp.dir.join("config.json"), "[]").unwrap();

        set_config_in(&tmp.dir, json!({ "density": "compact" })).unwrap();

        let backup: Value = serde_json::from_str(
            &std::fs::read_to_string(tmp.dir.join("config.json.bak")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            backup["locale"], "zh",
            "valid non-object JSON must not overwrite the object backup"
        );
        let main = load_config_from(&tmp.dir);
        assert_eq!(main["density"], "compact");
        assert_eq!(
            main["locale"], "zh",
            "the save must patch the recovered backup, not empty defaults"
        );
    }

    #[test]
    fn corrupt_main_config_never_clobbers_the_good_backup() {
        let tmp = TempConfig::new();
        let good = json!({"locale": "zh"});
        std::fs::write(
            tmp.dir.join("config.json.bak"),
            serde_json::to_string(&good).unwrap(),
        )
        .unwrap();
        std::fs::write(tmp.dir.join("config.json"), "{corrupt").unwrap();

        set_config_in(&tmp.dir, json!({ "density": "compact" })).unwrap();

        let backup: Value = serde_json::from_str(
            &std::fs::read_to_string(tmp.dir.join("config.json.bak")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            backup, good,
            "a corrupt main file must never overwrite the good backup"
        );
        let main = load_config_from(&tmp.dir);
        assert_eq!(main["density"], "compact");
        assert_eq!(
            main["locale"], "zh",
            "the save patches on top of the recovered backup, not defaults"
        );
    }

    #[test]
    fn failed_temp_write_leaves_main_and_backup_untouched() {
        let tmp = TempConfig::new();
        std::fs::write(tmp.dir.join("config.json"), r#"{"locale":"zh"}"#).unwrap();
        let error = persist_config_at(
            &tmp.dir,
            &json!({"density": "compact"}),
            ConfigPersistIo {
                write_tmp: fail_write,
                ..ConfigPersistIo::real()
            },
        )
        .unwrap_err();
        assert!(error.contains("write config"), "{error}");
        assert_eq!(load_config_from(&tmp.dir)["locale"], "zh");
        assert!(!tmp.dir.join("config.json.bak").exists());
        assert!(no_tmp_leftovers(&tmp.dir));
    }

    #[test]
    fn partial_temp_write_is_cleaned_up() {
        let tmp = TempConfig::new();
        std::fs::write(tmp.dir.join("config.json"), "{}").unwrap();
        persist_config_at(
            &tmp.dir,
            &json!({"density": "compact"}),
            ConfigPersistIo {
                write_tmp: partial_write,
                ..ConfigPersistIo::real()
            },
        )
        .unwrap_err();
        assert!(
            no_tmp_leftovers(&tmp.dir),
            "a half-written temp file must be removed"
        );
    }

    #[test]
    fn failed_replace_keeps_a_recoverable_config() {
        let tmp = TempConfig::new();
        std::fs::write(tmp.dir.join("config.json"), r#"{"locale":"zh"}"#).unwrap();
        let error = persist_config_at(
            &tmp.dir,
            &json!({"density": "compact"}),
            ConfigPersistIo {
                replace: fail_replace,
                ..ConfigPersistIo::real()
            },
        )
        .unwrap_err();
        assert!(error.contains("replace config"), "{error}");
        assert_eq!(load_config_from(&tmp.dir)["locale"], "zh");
        let backup: Value = serde_json::from_str(
            &std::fs::read_to_string(tmp.dir.join("config.json.bak")).unwrap(),
        )
        .unwrap();
        assert_eq!(backup["locale"], "zh");
        assert!(no_tmp_leftovers(&tmp.dir));
    }

    #[test]
    fn backup_update_failure_does_not_block_the_save() {
        let tmp = TempConfig::new();
        std::fs::write(tmp.dir.join("config.json"), r#"{"locale":"zh"}"#).unwrap();
        // An unusable backup target (a directory) must not lose the save.
        std::fs::create_dir_all(tmp.dir.join("config.json.bak")).unwrap();
        set_config_in(&tmp.dir, json!({ "density": "compact" })).unwrap();
        let main = load_config_from(&tmp.dir);
        assert_eq!(main["density"], "compact");
        assert_eq!(main["locale"], "zh");
    }

    #[test]
    fn repeated_saves_keep_the_previous_valid_config_recoverable() {
        let tmp = TempConfig::new();
        set_config_in(&tmp.dir, json!({ "locale": "zh" })).unwrap();
        set_config_in(&tmp.dir, json!({ "density": "regular" })).unwrap();
        // Crash mid-write: the main file becomes garbage.
        std::fs::write(tmp.dir.join("config.json"), "{corrupt").unwrap();
        let recovered = load_config_from(&tmp.dir);
        assert_eq!(
            recovered["locale"], "zh",
            "the backup still loads the previous valid config"
        );
        // Saving from the recovered state heals the main file — without
        // letting the corrupt copy destroy the backup first.
        set_config_in(&tmp.dir, json!({ "spendTab": "week" })).unwrap();
        let healed = load_config_from(&tmp.dir);
        assert_eq!(healed["spendTab"], "week");
        assert_eq!(healed["locale"], "zh");
    }

    #[test]
    fn onenewapi_snapshot_cache_write_failure_is_reported() {
        let root =
            std::env::temp_dir().join(format!("pane-onenewapi-cache-fail-{}", std::process::id()));
        let _ = std::fs::remove_file(&root);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::write(&root, "not a directory").unwrap();
        let result = persist_last_ok_at(&root.join("last_snapshots.json"), &HashMap::new());
        let _ = std::fs::remove_file(&root);
        assert!(
            result.is_err(),
            "cache persistence errors must reach deletion cleanup"
        );
    }

    #[test]
    fn onenewapi_cached_cards_require_a_configured_key() {
        let configured = HashSet::from(["onenewapi@keep".to_string()]);
        assert!(cached_onenewapi_id_is_configured(
            "onenewapi@keep",
            &configured
        ));
        assert!(!cached_onenewapi_id_is_configured(
            "onenewapi@deleted",
            &configured
        ));
        assert!(cached_onenewapi_id_is_configured("claude", &configured));
    }

    #[test]
    fn onenewapi_stale_refresh_results_are_discarded() {
        let expected = key_card_snapshot_generations(["onenewapi@old".into()]);
        let mutation = KeyCardMutationGuard::begin(vec!["onenewapi@old".into()]);
        drop(mutation);
        let current = key_card_snapshot_generations(["onenewapi@old".into()]);
        let mut snapshots = vec![
            Snapshot::ok("onenewapi@old", "Old · Key 1", None, vec![]),
            Snapshot::ok("claude", "Claude", None, vec![]),
        ];
        let stale = retain_current_key_card_results(&mut snapshots, &expected, &current);
        assert_eq!(stale, ["onenewapi@old"]);
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].id, "claude");
    }

    struct SnapCacheGuard(String);

    /// Card ids a running test currently owns. fail_state, last_ok and the
    /// key-card generation counters are process-global, so two parallel
    /// tests on the same id (several MiniMax key tests) would bump each
    /// other's counters; the guard makes same-id tests take turns.
    fn guarded_ids() -> &'static (std::sync::Mutex<std::collections::HashSet<String>>, std::sync::Condvar) {
        static IDS: std::sync::OnceLock<(std::sync::Mutex<std::collections::HashSet<String>>, std::sync::Condvar)> =
            std::sync::OnceLock::new();
        IDS.get_or_init(Default::default)
    }

    impl SnapCacheGuard {
        fn new(id: &str) -> Self {
            let (ids, freed) = guarded_ids();
            let mut held = ids.lock().unwrap_or_else(|e| e.into_inner());
            while held.contains(id) {
                held = freed.wait(held).unwrap_or_else(|e| e.into_inner());
            }
            held.insert(id.to_string());
            Self(id.to_string())
        }
    }

    impl Drop for SnapCacheGuard {
        fn drop(&mut self) {
            fail_state().lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
            last_ok().lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
            let (ids, freed) = guarded_ids();
            ids.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
            freed.notify_all();
        }
    }

    #[cfg(windows)]
    fn hold_no_delete(path: &std::path::Path) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1) // FILE_SHARE_READ
            .open(path)
            .expect("open held key file")
    }

    fn seed_cached_ok(id: &str, name: &str) {
        last_ok().lock().unwrap().insert(
            id.into(),
            CachedSnap {
                at: 1_000,
                snap: Snapshot::ok(
                    id,
                    name,
                    None,
                    vec![Metric::progress("Credits used", 80.0, None)],
                ),
            },
        );
    }

    #[test]
    fn api_key_context_scopes_only_key_backed_families() {
        assert!(is_credential_scoped_card("deepseek"));
        assert!(is_credential_scoped_card("sub2api@k1"));
        assert!(is_credential_scoped_card("onenewapi@k1"));
        assert!(!is_credential_scoped_card("claude"));
        assert!(!is_credential_scoped_card("claude@abcd1234"));
        assert!(!is_credential_scoped_card("codex"));
        assert!(!is_credential_scoped_card("grok"));
        assert!(!is_plain_api_key_provider("claude"));
        assert!(is_plain_api_key_provider("kimi"));
    }

    #[test]
    fn current_generations_cover_plain_providers_like_the_expected_side() {
        let _deepseek = SnapCacheGuard::new("deepseek");
        let batch = vec![
            Snapshot::ok("deepseek", "DeepSeek", None, vec![]),
            Snapshot::ok("claude", "Claude", None, vec![]),
        ];
        let current = current_credential_scoped_generations(&batch);
        let expected = key_card_snapshot_generations(["deepseek".to_string()]);
        assert_eq!(
            current.get("deepseek"),
            expected.get("deepseek"),
            "no rotation must compare equal and survive the retain"
        );
        assert!(!current.contains_key("claude"));

        let mut all = batch;
        let stale = retain_current_key_card_results(&mut all, &expected, &current);
        assert!(stale.is_empty(), "nothing dropped without a rotation");
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn rotating_plain_api_key_clears_only_that_providers_old_state() {
        let tmp = TempConfig::new();
        let rotated = "deepseek";
        let bystander = "aihubmix";
        let _rotated = SnapCacheGuard::new(rotated);
        let _bystander = SnapCacheGuard::new(bystander);
        set_api_key_in(&tmp.dir, rotated, "key-a").unwrap();
        set_api_key_in(&tmp.dir, bystander, "key-z").unwrap();
        seed_cached_ok(rotated, "DeepSeek");
        fail_state().lock().unwrap().insert(
            rotated.into(),
            FailState {
                until_ms: i64::MAX,
                note: "HTTP 429 rate limited".into(),
            },
        );
        alerts::insert_state_for_test(&format!("{rotated}:Credits used"));
        seed_cached_ok(bystander, "AihubMix");

        set_api_key_in(&tmp.dir, rotated, "key-b").unwrap();

        {
            let cache = last_ok().lock().unwrap();
            assert!(
                !cache.contains_key(rotated),
                "the old account's success snapshot must not survive a rotation"
            );
            assert!(
                cache.contains_key(bystander),
                "an untouched provider keeps its cache"
            );
        }
        assert!(fail_state().lock().unwrap().get(rotated).is_none());
        assert!(!alerts::has_state_for_test(&format!(
            "{rotated}:Credits used"
        )));
        assert_eq!(
            stored_pane_api_key(&tmp.dir.join(format!("{rotated}.json"))).as_deref(),
            Some("key-b")
        );
        let before = key_card_snapshot_generations([rotated.to_string()]);
        set_api_key_in(&tmp.dir, rotated, "key-b").unwrap();
        let after = key_card_snapshot_generations([rotated.to_string()]);
        assert_eq!(before.get(rotated), after.get(rotated));
    }

    #[test]
    fn changing_minimax_key_forgets_remembered_tier() {
        let tmp = TempConfig::new();
        let _minimax = SnapCacheGuard::new("minimax");
        std::fs::write(
            tmp.dir.join("minimax-plan.json"),
            serde_json::json!({
                "tier": "Ultra Plan",
                "seen_ms": chrono::Utc::now().timestamp_millis(),
                "user_id": "1",
            })
            .to_string(),
        )
        .unwrap();

        set_api_key_in(&tmp.dir, "minimax", "sk-new-key-xxxxxxxx").unwrap();

        assert!(
            !tmp.dir.join("minimax-plan.json").exists(),
            "a pasted key must not inherit another account's remembered tier"
        );
    }

    #[test]
    fn resaving_same_minimax_key_keeps_remembered_tier() {
        let tmp = TempConfig::new();
        let _minimax = SnapCacheGuard::new("minimax");
        set_api_key_in(&tmp.dir, "minimax", "sk-same-key-xxxxxxxx").unwrap();
        std::fs::write(
            tmp.dir.join("minimax-plan.json"),
            serde_json::json!({
                "tier": "Ultra Plan",
                "seen_ms": chrono::Utc::now().timestamp_millis(),
                "user_id": "1",
            })
            .to_string(),
        )
        .unwrap();

        set_api_key_in(&tmp.dir, "minimax", "sk-same-key-xxxxxxxx").unwrap();

        assert!(
            tmp.dir.join("minimax-plan.json").exists(),
            "re-saving an unchanged key must not drop the remembered tier"
        );
    }

    #[test]
    fn clearing_minimax_key_preserves_only_verified_code_readings() {
        use crate::providers::minimax::{CacheContext, QuotaSource};
        let tmp = TempConfig::new();
        let _minimax = SnapCacheGuard::new("minimax");
        let auth = tmp.dir.join(".minimax/auth/prod/en/mcode-public");
        std::fs::create_dir_all(&auth).unwrap();
        let record = "com.minimax.mcode.oauth.prod.en\0account";
        let data = serde_json::json!({"records": {
            (record): {"expiresAtMs": 2_000, "accessToken": "synthetic"}
        }});
        std::fs::write(auth.join("auth.json"), data.to_string()).unwrap();
        let later = 2 * SNAPSHOT_CACHE_MS;
        let expired = CacheContext::from_home(&tmp.dir, later, None);
        seed_cached_ok("minimax", "MiniMax");
        let source = crate::providers::key_fingerprint(&format!("en\0{}\0{record}", "0"));
        last_ok().lock().unwrap().get_mut("minimax").unwrap().snap.minimax_source =
            Some(QuotaSource::Code(source));
        let clear_and_restore = || {
            set_api_key_in(&tmp.dir, "minimax", "").unwrap();
            let cached = last_ok().lock().unwrap()["minimax"].clone();
            assert_eq!(super::frozen_minimax(&cached, &expired, later).unwrap().fetched_at, Some(1_000));
        };
        clear_and_restore();
        set_api_key_in(&tmp.dir, "minimax", "synthetic-fallback").unwrap();
        let before = key_card_snapshot_generations(["minimax".into()]);
        clear_and_restore();
        assert_ne!(before, key_card_snapshot_generations(["minimax".into()]));
        for source in [Some(QuotaSource::Key("key".into())), Some(QuotaSource::Unidentified), None] {
            seed_cached_ok("minimax", "MiniMax");
            last_ok().lock().unwrap().get_mut("minimax").unwrap().snap.minimax_source = source;
            set_api_key_in(&tmp.dir, "minimax", "").unwrap();
            assert!(!last_ok().lock().unwrap().contains_key("minimax"));
        }
    }

    #[test]
    fn clearing_minimax_key_forgets_remembered_tier() {
        let tmp = TempConfig::new();
        let _minimax = SnapCacheGuard::new("minimax");
        // No key file at all — the plan cache alone still triggers the
        // cleanup when the user hits Save with an empty field.
        std::fs::write(
            tmp.dir.join("minimax-plan.json"),
            serde_json::json!({
                "tier": "Ultra Plan",
                "seen_ms": chrono::Utc::now().timestamp_millis(),
                "user_id": "1",
            })
            .to_string(),
        )
        .unwrap();

        set_api_key_in(&tmp.dir, "minimax", "").unwrap();

        assert!(
            !tmp.dir.join("minimax-plan.json").exists(),
            "clearing the key must drop the remembered tier"
        );
    }

    #[test]
    fn minimax_key_change_is_refused_while_stale_tier_cannot_be_removed() {
        let tmp = TempConfig::new();
        let _minimax = SnapCacheGuard::new("minimax");
        set_api_key_in(&tmp.dir, "minimax", "sk-a-xxxxxxxxxx").unwrap();

        // A directory where the STASH file belongs: remove_file can't
        // clear it, then the rename onto it fails — so the new key must
        // not be saved while the old tier survives.
        std::fs::write(
            tmp.dir.join("minimax-plan.json"),
            serde_json::json!({
                "tier": "Ultra Plan",
                "seen_ms": chrono::Utc::now().timestamp_millis(),
                "user_id": "1",
            })
            .to_string(),
        )
        .unwrap();
        std::fs::create_dir(tmp.dir.join("minimax-plan.json.old")).unwrap();
        set_api_key_in(&tmp.dir, "minimax", "sk-b-xxxxxxxxxx")
            .expect_err("a failed tier stash must refuse the key change");
        assert_eq!(
            stored_pane_api_key(&tmp.dir.join("minimax.json")).as_deref(),
            Some("sk-a-xxxxxxxxxx"),
            "the old key stays so the retry still sees a rotation"
        );
        assert!(tmp.dir.join("minimax-plan.json").exists());

        std::fs::remove_dir(tmp.dir.join("minimax-plan.json.old")).unwrap();
        set_api_key_in(&tmp.dir, "minimax", "sk-b-xxxxxxxxxx").unwrap();
        assert_eq!(
            stored_pane_api_key(&tmp.dir.join("minimax.json")).as_deref(),
            Some("sk-b-xxxxxxxxxx")
        );
        assert!(!tmp.dir.join("minimax-plan.json").exists());
        assert!(!tmp.dir.join("minimax-plan.json.old").exists());
    }

    #[test]
    fn failed_minimax_key_write_restores_remembered_tier() {
        let tmp = TempConfig::new();
        let _minimax = SnapCacheGuard::new("minimax");
        set_api_key_in(&tmp.dir, "minimax", "sk-a-xxxxxxxxxx").unwrap();
        let plan_json = serde_json::json!({
            "tier": "Ultra Plan",
            "seen_ms": chrono::Utc::now().timestamp_millis(),
            "user_id": "1",
        })
        .to_string();
        std::fs::write(tmp.dir.join("minimax-plan.json"), &plan_json).unwrap();

        // A directory where the key file belongs makes atomic_write fail —
        // the stash must go back so the surviving old key keeps its tier.
        std::fs::remove_file(tmp.dir.join("minimax.json")).unwrap();
        std::fs::create_dir(tmp.dir.join("minimax.json")).unwrap();
        set_api_key_in(&tmp.dir, "minimax", "sk-b-xxxxxxxxxx")
            .expect_err("the key write must fail against a directory");
        assert_eq!(
            std::fs::read_to_string(tmp.dir.join("minimax-plan.json")).unwrap(),
            plan_json,
            "a failed key write restores the stashed tier"
        );
        assert!(!tmp.dir.join("minimax-plan.json.old").exists());
    }

    /// rotating_moonshot… and rotating_kimi… exercise the same two global
    /// ids; under a parallel test runner they'd evict each other's
    /// fixtures, so they serialize on this lock.
    fn kimi_moonshot_test_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap()
    }

    #[test]
    fn rotating_moonshot_also_forgets_folded_kimi_wallet() {
        let _km = kimi_moonshot_test_lock();
        let tmp = TempConfig::new();
        let _moonshot = SnapCacheGuard::new("moonshot");
        let _kimi = SnapCacheGuard::new("kimi");
        set_api_key_in(&tmp.dir, "moonshot", "key-a").unwrap();
        seed_cached_ok("moonshot", "Kimi API");
        last_ok().lock().unwrap().insert(
            "kimi".into(),
            CachedSnap {
                at: 1_000,
                snap: Snapshot::ok(
                    "kimi",
                    "Kimi Code",
                    None,
                    vec![
                        Metric::progress("Session", 10.0, None),
                        Metric::progress("Credits used", 80.0, None),
                    ],
                ),
            },
        );
        alerts::insert_state_for_test("kimi:Credits used");

        set_api_key_in(&tmp.dir, "moonshot", "key-b").unwrap();

        let cache = last_ok().lock().unwrap();
        assert!(
            !cache.contains_key("moonshot"),
            "rotated Moonshot snapshot must go"
        );
        assert!(
            !cache.contains_key("kimi"),
            "folded Kimi wallet rows must not survive a Moonshot rotation"
        );
        assert!(!alerts::has_state_for_test("kimi:Credits used"));
    }

    #[test]
    fn rotating_deepseek_drops_the_old_credit_baseline() {
        let tmp = TempConfig::new();
        let _guard = SnapCacheGuard::new("deepseek");
        set_api_key_in(&tmp.dir, "deepseek", "key-a").unwrap();
        std::fs::write(
            tmp.dir.join("credit_baselines.json"),
            r#"{"deepseek": 40.0, "moonshot": 12.0}"#,
        )
        .unwrap();

        set_api_key_in(&tmp.dir, "deepseek", "key-b").unwrap();

        let doc: Value = serde_json::from_str(
            &std::fs::read_to_string(tmp.dir.join("credit_baselines.json")).unwrap(),
        )
        .unwrap();
        assert!(
            doc.get("deepseek").is_none(),
            "the new key must not inherit the old high-water mark"
        );
        assert_eq!(
            doc["moonshot"], 12.0,
            "an untouched provider keeps its baseline"
        );
    }

    #[test]
    fn rotating_kimi_does_not_reset_moonshot_usage() {
        let _km = kimi_moonshot_test_lock();
        let tmp = TempConfig::new();
        let _kimi = SnapCacheGuard::new("kimi");
        let _moonshot = SnapCacheGuard::new("moonshot");
        set_api_key_in(&tmp.dir, "kimi", "kimi-a").unwrap();
        set_api_key_in(&tmp.dir, "moonshot", "ms-a").unwrap();
        seed_cached_ok("kimi", "Kimi Code");
        seed_cached_ok("moonshot", "Kimi API");
        std::fs::write(
            tmp.dir.join("credit_baselines.json"),
            r#"{"kimi": 5.0, "moonshot": 12.0}"#,
        )
        .unwrap();

        set_api_key_in(&tmp.dir, "kimi", "kimi-b").unwrap();

        let cache = last_ok().lock().unwrap();
        assert!(
            !cache.contains_key("kimi"),
            "rotated Kimi snapshot must go"
        );
        assert!(
            cache.contains_key("moonshot"),
            "Moonshot's key did not change, so its snapshot and meter stay"
        );
        let doc: Value = serde_json::from_str(
            &std::fs::read_to_string(tmp.dir.join("credit_baselines.json")).unwrap(),
        )
        .unwrap();
        assert!(doc.get("kimi").is_none());
        assert_eq!(doc["moonshot"], 12.0);
    }

    #[test]
    fn leftover_cache_is_cleared_when_retrying_the_same_key() {
        let tmp = TempConfig::new();
        let id = "openrouter";
        let _guard = SnapCacheGuard::new(id);
        set_api_key_in(&tmp.dir, id, "key-b").unwrap();
        seed_cached_ok(id, "OpenRouter");
        fail_state().lock().unwrap().insert(
            id.into(),
            FailState {
                until_ms: i64::MAX,
                note: "HTTP 429 rate limited".into(),
            },
        );

        set_api_key_in(&tmp.dir, id, "key-b").unwrap();

        assert!(
            !last_ok().lock().unwrap().contains_key(id),
            "retrying the already-saved key must finish a leftover cleanup"
        );
        assert!(fail_state().lock().unwrap().get(id).is_none());
    }

    #[test]
    fn blocked_credit_baselines_file_is_reported() {
        let tmp = TempConfig::new();
        // "qwen" belongs to clearing_missing_key…, which asserts that a
        // no-op clear leaves the generation untouched — this test bumps
        // its id's generation, so they must not share one.
        let id = "aihubmix";
        let _guard = SnapCacheGuard::new(id);
        set_api_key_in(&tmp.dir, id, "key-a").unwrap();
        std::fs::create_dir(tmp.dir.join("credit_baselines.json")).unwrap();
        let error = set_api_key_in(&tmp.dir, id, "key-b").expect_err("baseline IO must surface");
        assert!(
            error.contains("credit baselines") || error.contains("cached data"),
            "a baseline rewrite failure must not report success: {error}"
        );
        assert_eq!(
            stored_pane_api_key(&tmp.dir.join(format!("{id}.json"))).as_deref(),
            Some("key-b")
        );
    }

    #[test]
    fn failed_snapshot_persist_clears_memory_and_is_retryable() {
        let tmp = TempConfig::new();
        let id = "deepseek";
        let _guard = SnapCacheGuard::new(id);
        struct PersistFailGuard;
        impl Drop for PersistFailGuard {
            fn drop(&mut self) {
                TEST_PERSIST_LAST_OK_FAIL.with(|fail| fail.set(false));
                SNAPSHOT_CACHE_NEEDS_FLUSH.store(false, Ordering::Release);
            }
        }
        let _persist_guard = PersistFailGuard;
        set_api_key_in(&tmp.dir, id, "key-a").unwrap();
        seed_cached_ok(id, "DeepSeek");
        TEST_PERSIST_LAST_OK_FAIL.with(|fail| fail.set(true));
        let error = set_api_key_in(&tmp.dir, id, "key-b").expect_err("persist fail must surface");
        assert!(
            error.contains("cached data"),
            "cleanup failure must not look like a successful save: {error}"
        );
        assert_eq!(
            stored_pane_api_key(&tmp.dir.join(format!("{id}.json"))).as_deref(),
            Some("key-b")
        );
        assert!(
            !last_ok().lock().unwrap().contains_key(id),
            "memory must drop the old snapshot even when disk persist fails"
        );
        set_api_key_in(&tmp.dir, id, "key-b").unwrap();
        assert!(!last_ok().lock().unwrap().contains_key(id));
        assert!(!SNAPSHOT_CACHE_NEEDS_FLUSH.load(Ordering::Acquire));
    }

    #[test]
    fn rotated_key_late_result_is_refused_and_401_shows_no_old_data() {
        let tmp = TempConfig::new();
        let id = "openrouter";
        let _guard = SnapCacheGuard::new(id);
        set_api_key_in(&tmp.dir, id, "key-a").unwrap();
        let expected = key_card_snapshot_generations([id.to_string()]);
        set_api_key_in(&tmp.dir, id, "key-b").unwrap();
        assert!(!last_ok().lock().unwrap().contains_key(id));
        let mut publishable = vec![
            Snapshot::ok(id, "OpenRouter", None, vec![]),
            Snapshot::ok("claude", "Claude", None, vec![]),
        ];
        let current = current_credential_scoped_generations(&publishable);
        let stale = retain_current_key_card_results(&mut publishable, &expected, &current);
        assert_eq!(stale, vec![id.to_string()]);
        assert_eq!(publishable.len(), 1);
        assert_eq!(publishable[0].id, "claude");
    }

    #[test]
    fn late_failure_after_key_rotation_cannot_bench_the_new_context() {
        let id = "kilo";
        let _guard = SnapCacheGuard::new(id);
        let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
        let fut = async move {
            started_tx.send(()).expect("test gate open");
            release_rx.await.expect("test release");
            Snapshot::error(id, "Kilo", "HTTP 429 rate limited".into())
        };
        let handle = std::thread::spawn(move || {
            tauri::async_runtime::block_on(guarded(id.to_string(), "Kilo".into(), fut))
        });
        started_rx.recv().unwrap();
        drop(KeyCardMutationGuard::begin(vec![id.to_string()]));
        release_tx.send(()).unwrap();
        let snap = handle.join().expect("guarded thread");
        assert_eq!(snap.status, "error");
        assert!(
            fail_state().lock().unwrap().get(id).is_none(),
            "a late failure from the old key must not bench the new key"
        );
    }

    #[test]
    fn fresh_failure_without_rotation_still_benches() {
        let id = "kilo-control";
        let _guard = SnapCacheGuard::new(id);
        let snap = tauri::async_runtime::block_on(guarded(id.to_string(), "Kilo".into(), async {
            Snapshot::error(id, "Kilo", "HTTP 429 rate limited".into())
        }));
        assert_eq!(snap.status, "error");
        assert!(fail_state().lock().unwrap().contains_key(id));
    }

    #[test]
    fn clearing_missing_key_file_succeeds_and_changes_nothing() {
        let tmp = TempConfig::new();
        let id = "qwen";
        let _guard = SnapCacheGuard::new(id);
        let before = key_card_snapshot_generations([id.to_string()]);
        set_api_key_in(&tmp.dir, id, "").unwrap();
        let after = key_card_snapshot_generations([id.to_string()]);
        assert_eq!(before.get(id), after.get(id));
        assert!(!tmp.dir.join(format!("{id}.json")).exists());
    }

    #[cfg(windows)]
    #[test]
    fn clearing_blocked_key_file_reports_failure_and_keeps_state() {
        let tmp = TempConfig::new();
        let id = "zai";
        let _guard = SnapCacheGuard::new(id);
        set_api_key_in(&tmp.dir, id, "key-a").unwrap();
        seed_cached_ok(id, "Z.ai");
        let held = hold_no_delete(&tmp.dir.join(format!("{id}.json")));
        let result = set_api_key_in(&tmp.dir, id, "");
        drop(held);
        let error = result.expect_err("a locked key file must not report success");
        assert!(error.contains("remove key file"), "{error}");
        assert!(stored_pane_api_key(&tmp.dir.join(format!("{id}.json"))).is_some());
        assert!(last_ok().lock().unwrap().contains_key(id));
    }

    #[cfg(windows)]
    #[test]
    fn failed_key_save_keeps_the_old_credential_and_state() {
        let tmp = TempConfig::new();
        let id = "minimax";
        let _guard = SnapCacheGuard::new(id);
        set_api_key_in(&tmp.dir, id, "key-a").unwrap();
        seed_cached_ok(id, "MiniMax");
        let expected = key_card_snapshot_generations([id.to_string()]);
        let held = hold_no_delete(&tmp.dir.join(format!("{id}.json")));
        let result = set_api_key_in(&tmp.dir, id, "key-b");
        drop(held);
        assert!(result.is_err(), "a failed write must not report success");
        assert_eq!(
            stored_pane_api_key(&tmp.dir.join(format!("{id}.json"))).as_deref(),
            Some("key-a")
        );
        assert!(last_ok().lock().unwrap().contains_key(id));
        let after = key_card_snapshot_generations([id.to_string()]);
        assert_eq!(expected.get(id), after.get(id));
    }

    #[test]
    fn forget_provider_snapshot_clears_fail_state_and_last_ok() {
        let id = "onenewapi@ticket03-forget";
        let _guard = SnapCacheGuard::new(id);
        fail_state().lock().unwrap().insert(
            id.to_string(),
            FailState {
                until_ms: i64::MAX,
                note: "benched".into(),
            },
        );
        last_ok().lock().unwrap().insert(
            id.to_string(),
            CachedSnap {
                at: 1,
                snap: Snapshot::ok(
                    id,
                    "Panel · Old",
                    None,
                    vec![Metric::text("Limit", "$10.00".into())],
                ),
            },
        );
        forget_provider_snapshot(id).unwrap();
        assert!(!fail_state().lock().unwrap().contains_key(id));
        assert!(!last_ok().lock().unwrap().contains_key(id));
    }

    #[test]
    fn rename_cached_snapshot_updates_name_only() {
        let id = "onenewapi@ticket03-rename";
        let _guard = SnapCacheGuard::new(id);
        fail_state().lock().unwrap().insert(
            id.to_string(),
            FailState {
                until_ms: i64::MAX,
                note: "benched".into(),
            },
        );
        last_ok().lock().unwrap().insert(
            id.to_string(),
            CachedSnap {
                at: 42,
                snap: Snapshot::ok(
                    id,
                    "Panel · Old",
                    None,
                    vec![Metric::text("Limit", "$10.00".into())],
                ),
            },
        );
        rename_cached_snapshot(id, "Panel · New".into()).unwrap();
        let map = last_ok().lock().unwrap();
        let entry = map.get(id).unwrap();
        assert_eq!(entry.snap.name, "Panel · New");
        assert_eq!(entry.at, 42);
        assert_eq!(entry.snap.status, "ok");
        assert_eq!(entry.snap.metrics.len(), 1);
        assert_eq!(entry.snap.metrics[0].label, "Limit");
        assert_eq!(entry.snap.metrics[0].value.as_deref(), Some("$10.00"));
        drop(map);
        assert_eq!(
            fail_state().lock().unwrap().get(id).unwrap().note,
            "benched"
        );
    }

    #[test]
    fn onenewapi_cached_rename_write_failure_keeps_old_name() {
        let id = "onenewapi@ticket03-rename-fail";
        let mut map = HashMap::from([(
            id.to_string(),
            CachedSnap {
                at: 42,
                snap: Snapshot::ok(id, "Panel · Old", None, vec![]),
            },
        )]);
        let result = rename_cached_snapshot_in(&mut map, id, "Panel · New".into(), |_| {
            Err("snapshot cache locked".into())
        });
        assert_eq!(result.unwrap_err(), "snapshot cache locked");
        assert_eq!(map.get(id).unwrap().snap.name, "Panel · Old");
    }

    #[test]
    fn onenewapi_multi_key_rename_write_failure_keeps_all_old_names() {
        let a = "onenewapi@ticket06-rename-a";
        let b = "onenewapi@ticket06-rename-b";
        let mut map = HashMap::from([
            (
                a.to_string(),
                CachedSnap {
                    at: 1,
                    snap: Snapshot::ok(a, "Old · One", None, vec![]),
                },
            ),
            (
                b.to_string(),
                CachedSnap {
                    at: 2,
                    snap: Snapshot::ok(b, "Old · Two", None, vec![]),
                },
            ),
        ]);
        let result = rename_cached_snapshots_in(
            &mut map,
            &[
                (a.to_string(), "New · One".into()),
                (b.to_string(), "New · Two".into()),
            ],
            |_| Err("snapshot cache locked".into()),
        );
        assert_eq!(result.unwrap_err(), "snapshot cache locked");
        assert_eq!(map.get(a).unwrap().snap.name, "Old · One");
        assert_eq!(map.get(b).unwrap().snap.name, "Old · Two");
        assert_eq!(map.get(a).unwrap().at, 1);
        assert_eq!(map.get(b).unwrap().at, 2);
    }

    fn seed_onenewapi_cache(key_id: &str, name: &str) -> SnapCacheGuard {
        let id = format!("onenewapi@{key_id}");
        fail_state().lock().unwrap().insert(
            id.clone(),
            FailState {
                until_ms: i64::MAX,
                note: "benched".into(),
            },
        );
        last_ok().lock().unwrap().insert(
            id.clone(),
            CachedSnap {
                at: 42,
                snap: Snapshot::ok(
                    &id,
                    name,
                    None,
                    vec![Metric::text("Limit", "$10.00".into())],
                ),
            },
        );
        SnapCacheGuard::new(&id)
    }

    fn onenewapi_site(
        id: &str,
        name: &str,
        base_url: &str,
        keys: &[(&str, &str)],
    ) -> crate::providers::onenewapi::SiteDto {
        crate::providers::onenewapi::SiteDto {
            id: id.into(),
            name: name.into(),
            base_url: base_url.into(),
            keys: keys
                .iter()
                .map(|(kid, label)| crate::providers::onenewapi::KeyDto {
                    id: (*kid).into(),
                    label: (*label).into(),
                    has_api_key: true,
                })
                .collect(),
        }
    }

    #[test]
    fn forget_onenewapi_key_ids_clears_listed_keys_only() {
        let _a = seed_onenewapi_cache("keep-a", "Panel · A");
        let _b = seed_onenewapi_cache("drop-b", "Panel · B");
        let _c = seed_onenewapi_cache("drop-c", "Panel · C");
        forget_onenewapi_key_ids(["drop-b".into(), "drop-c".into()]).unwrap();
        assert!(last_ok().lock().unwrap().contains_key("onenewapi@keep-a"));
        assert!(fail_state()
            .lock()
            .unwrap()
            .contains_key("onenewapi@keep-a"));
        assert!(!last_ok().lock().unwrap().contains_key("onenewapi@drop-b"));
        assert!(!fail_state()
            .lock()
            .unwrap()
            .contains_key("onenewapi@drop-b"));
        assert!(!last_ok().lock().unwrap().contains_key("onenewapi@drop-c"));
        assert!(!fail_state()
            .lock()
            .unwrap()
            .contains_key("onenewapi@drop-c"));
    }

    #[test]
    fn onenewapi_url_change_forgets_that_sites_keys() {
        let _a = seed_onenewapi_cache("site-a1", "Panel · One");
        let _b = seed_onenewapi_cache("site-a2", "Panel · Two");
        let _other = seed_onenewapi_cache("other-1", "Other · One");
        let previous = onenewapi_site(
            "site-a",
            "Panel",
            "http://127.0.0.1:1",
            &[("site-a1", "One"), ("site-a2", "Two")],
        );
        let updated = onenewapi_site(
            "site-a",
            "Panel",
            "http://127.0.0.1:2",
            &[("site-a1", "One"), ("site-a2", "Two")],
        );
        forget_onenewapi_key_ids(updated.keys.iter().map(|key| key.id.clone())).unwrap();
        onenewapi_after_site_save(&previous, &updated).unwrap();
        assert!(!last_ok().lock().unwrap().contains_key("onenewapi@site-a1"));
        assert!(!last_ok().lock().unwrap().contains_key("onenewapi@site-a2"));
        assert!(!fail_state()
            .lock()
            .unwrap()
            .contains_key("onenewapi@site-a1"));
        assert!(last_ok().lock().unwrap().contains_key("onenewapi@other-1"));
        assert!(fail_state()
            .lock()
            .unwrap()
            .contains_key("onenewapi@other-1"));
    }

    #[test]
    fn onenewapi_name_change_renames_child_cache_without_clearing() {
        let _a = seed_onenewapi_cache("site-n1", "Old · One");
        let _b = seed_onenewapi_cache("site-n2", "Old · Two");
        let previous = onenewapi_site(
            "site-n",
            "Old",
            "http://127.0.0.1:1",
            &[("site-n1", "One"), ("site-n2", "Two")],
        );
        let updated = onenewapi_site(
            "site-n",
            "New",
            "http://127.0.0.1:1",
            &[("site-n1", "One"), ("site-n2", "Two")],
        );
        onenewapi_after_site_save(&previous, &updated).unwrap();
        let map = last_ok().lock().unwrap();
        assert_eq!(map.get("onenewapi@site-n1").unwrap().snap.name, "New · One");
        assert_eq!(map.get("onenewapi@site-n2").unwrap().snap.name, "New · Two");
        assert_eq!(map.get("onenewapi@site-n1").unwrap().at, 42);
        assert_eq!(map.get("onenewapi@site-n1").unwrap().snap.metrics.len(), 1);
        drop(map);
        assert_eq!(
            fail_state()
                .lock()
                .unwrap()
                .get("onenewapi@site-n1")
                .unwrap()
                .note,
            "benched"
        );
    }

    fn sample_card_layout() -> Value {
        json!({
            "metricOrder": ["Usage"],
            "onDemand": [],
            "hidden": [],
            "starred": ["Usage"],
            "expanded": false
        })
    }

    #[test]
    fn purge_onenewapi_from_config_drops_only_those_snapshot_ids() {
        let mut cfg = json!({
            "disabled": ["onenewapi", "onenewapi@drop", "onenewapi@keep", "aihubmix"],
            "layout": {
                "providerOrder": [
                    "aihubmix",
                    "onenewapi",
                    "onenewapi@drop",
                    "onenewapi@keep",
                    "onenewapi@other"
                ],
                "providers": {
                    "aihubmix": sample_card_layout(),
                    "onenewapi": sample_card_layout(),
                    "onenewapi@drop": sample_card_layout(),
                    "onenewapi@keep": sample_card_layout(),
                    "onenewapi@other": sample_card_layout()
                }
            },
            "pinned": {"provider": "onenewapi@drop", "label": "Usage"},
            "trayProviders": ["onenewapi@drop", "aihubmix", "onenewapi@keep"]
        });
        let patch = purge_key_cards_from_config(&mut cfg, &["onenewapi@drop".into()]);
        assert_eq!(
            cfg["disabled"],
            json!(["onenewapi", "onenewapi@keep", "aihubmix"])
        );
        assert_eq!(
            cfg["layout"]["providerOrder"],
            json!(["aihubmix", "onenewapi", "onenewapi@keep", "onenewapi@other"])
        );
        assert!(cfg["layout"]["providers"].get("onenewapi@drop").is_none());
        assert!(cfg["layout"]["providers"].get("onenewapi@keep").is_some());
        assert!(cfg["layout"]["providers"].get("onenewapi@other").is_some());
        assert!(cfg["layout"]["providers"].get("aihubmix").is_some());
        assert!(cfg["layout"]["providers"].get("onenewapi").is_some());
        assert_eq!(cfg["pinned"], Value::Null);
        assert_eq!(cfg["trayProviders"], json!(["aihubmix", "onenewapi@keep"]));
        assert!(patch.get("disabled").is_some());
        assert!(patch.get("layout").is_some());
        assert_eq!(patch["pinned"], Value::Null);
        assert!(patch.get("trayProviders").is_some());
    }

    #[test]
    fn purge_onenewapi_from_config_keeps_family_disabled_and_unrelated_pin() {
        let mut cfg = json!({
            "disabled": ["onenewapi", "onenewapi@drop"],
            "layout": {
                "providerOrder": ["aihubmix", "onenewapi", "onenewapi@drop"],
                "providers": {
                    "aihubmix": sample_card_layout(),
                    "onenewapi@drop": sample_card_layout()
                }
            },
            "pinned": {"provider": "aihubmix", "label": "Usage"},
            "trayProviders": ["aihubmix"]
        });
        let patch = purge_key_cards_from_config(&mut cfg, &["onenewapi@drop".into()]);
        assert_eq!(cfg["disabled"], json!(["onenewapi"]));
        assert_eq!(
            cfg["pinned"],
            json!({"provider": "aihubmix", "label": "Usage"})
        );
        assert_eq!(cfg["trayProviders"], json!(["aihubmix"]));
        assert_eq!(
            cfg["layout"]["providerOrder"],
            json!(["aihubmix", "onenewapi"])
        );
        assert!(patch.get("pinned").is_none());
        assert!(patch.get("trayProviders").is_none());
    }

    #[test]
    fn purge_onenewapi_from_config_drops_all_site_keys_keeps_other_sites() {
        let mut cfg = json!({
            "disabled": ["onenewapi@a1", "onenewapi@a2", "onenewapi@b1", "aihubmix"],
            "layout": {
                "providerOrder": [
                    "aihubmix",
                    "onenewapi@a1",
                    "onenewapi@a2",
                    "onenewapi@b1"
                ],
                "providers": {
                    "aihubmix": sample_card_layout(),
                    "onenewapi@a1": sample_card_layout(),
                    "onenewapi@a2": sample_card_layout(),
                    "onenewapi@b1": sample_card_layout()
                }
            },
            "pinned": {"provider": "onenewapi@a2", "label": "Usage"},
            "trayProviders": ["onenewapi@a1", "onenewapi@b1", "aihubmix"]
        });
        let patch =
            purge_key_cards_from_config(&mut cfg, &["onenewapi@a1".into(), "onenewapi@a2".into()]);
        assert_eq!(cfg["disabled"], json!(["onenewapi@b1", "aihubmix"]));
        assert_eq!(
            cfg["layout"]["providerOrder"],
            json!(["aihubmix", "onenewapi@b1"])
        );
        assert!(cfg["layout"]["providers"].get("onenewapi@a1").is_none());
        assert!(cfg["layout"]["providers"].get("onenewapi@a2").is_none());
        assert!(cfg["layout"]["providers"].get("onenewapi@b1").is_some());
        assert!(cfg["layout"]["providers"].get("aihubmix").is_some());
        assert_eq!(cfg["pinned"], Value::Null);
        assert_eq!(cfg["trayProviders"], json!(["onenewapi@b1", "aihubmix"]));
        assert!(patch.get("disabled").is_some());
    }

    #[test]
    fn purge_onenewapi_cards_drops_one_key_cache_and_alerts() {
        let _keep = seed_onenewapi_cache("ticket07-keep", "Panel · Keep");
        let _drop = seed_onenewapi_cache("ticket07-drop", "Panel · Drop");
        let _other = seed_onenewapi_cache("ticket07-other", "Other · One");
        alerts::insert_state_for_test("onenewapi@ticket07-drop:Usage");
        alerts::insert_state_for_test("onenewapi@ticket07-keep:Usage");
        alerts::insert_state_for_test("onenewapi@ticket07-other:Usage");
        purge_onenewapi_cards(&["ticket07-drop".into()]).unwrap();
        assert!(last_ok()
            .lock()
            .unwrap()
            .contains_key("onenewapi@ticket07-keep"));
        assert!(fail_state()
            .lock()
            .unwrap()
            .contains_key("onenewapi@ticket07-keep"));
        assert!(!last_ok()
            .lock()
            .unwrap()
            .contains_key("onenewapi@ticket07-drop"));
        assert!(!fail_state()
            .lock()
            .unwrap()
            .contains_key("onenewapi@ticket07-drop"));
        assert!(last_ok()
            .lock()
            .unwrap()
            .contains_key("onenewapi@ticket07-other"));
        assert!(fail_state()
            .lock()
            .unwrap()
            .contains_key("onenewapi@ticket07-other"));
        assert!(!alerts::has_state_for_test("onenewapi@ticket07-drop:Usage"));
        assert!(alerts::has_state_for_test("onenewapi@ticket07-keep:Usage"));
        assert!(alerts::has_state_for_test("onenewapi@ticket07-other:Usage"));
        alerts::forget_snapshot("onenewapi@ticket07-keep");
        alerts::forget_snapshot("onenewapi@ticket07-other");
    }

    #[test]
    fn purge_onenewapi_cards_config_save_failure_keeps_snapshots_and_alerts() {
        let _keep = seed_onenewapi_cache("ticket07-keep-cfg", "Panel · Keep");
        let _drop = seed_onenewapi_cache("ticket07-drop-cfg", "Panel · Drop");
        alerts::insert_state_for_test("onenewapi@ticket07-drop-cfg:Usage");
        alerts::insert_state_for_test("onenewapi@ticket07-keep-cfg:Usage");
        let result = purge_onenewapi_cards_with(&["ticket07-drop-cfg".into()], |_| {
            Err("config locked".into())
        });
        assert_eq!(result.unwrap_err(), "config locked");
        assert!(last_ok()
            .lock()
            .unwrap()
            .contains_key("onenewapi@ticket07-drop-cfg"));
        assert!(fail_state()
            .lock()
            .unwrap()
            .contains_key("onenewapi@ticket07-drop-cfg"));
        assert!(last_ok()
            .lock()
            .unwrap()
            .contains_key("onenewapi@ticket07-keep-cfg"));
        assert!(fail_state()
            .lock()
            .unwrap()
            .contains_key("onenewapi@ticket07-keep-cfg"));
        assert!(alerts::has_state_for_test(
            "onenewapi@ticket07-drop-cfg:Usage"
        ));
        assert!(alerts::has_state_for_test(
            "onenewapi@ticket07-keep-cfg:Usage"
        ));
        alerts::forget_snapshot("onenewapi@ticket07-drop-cfg");
        alerts::forget_snapshot("onenewapi@ticket07-keep-cfg");
    }

    #[test]
    fn purge_restores_card_settings_when_cache_cleanup_fails() {
        let cfg = std::cell::RefCell::new(json!({
            "disabled": ["onenewapi@drop", "aihubmix"],
            "layout": {
                "providerOrder": ["onenewapi@drop", "aihubmix"],
                "providers": {
                    "onenewapi@drop": {"starred": ["Usage"]},
                    "aihubmix": {"starred": ["Usage"]}
                }
            },
            "pinned": {"provider": "onenewapi@drop", "metric": "Usage"},
            "trayProviders": ["onenewapi@drop", "aihubmix"]
        }));
        let original = cfg.borrow().clone();
        let _keep = seed_onenewapi_cache("keep", "Panel · Keep");
        let _drop = seed_onenewapi_cache("drop", "Panel · Drop");
        alerts::insert_state_for_test("onenewapi@drop:Usage");
        alerts::insert_state_for_test("onenewapi@keep:Usage");
        let result = purge_onenewapi_cards_coordinated(
            &["drop".into()],
            |ids| {
                let mut cfg = cfg.borrow_mut();
                let before = cfg.clone();
                let patch = purge_key_cards_from_config(&mut cfg, ids);
                assert!(!patch.as_object().unwrap().is_empty());
                assert_ne!(*cfg, before);
                Ok(key_cards_purge_restore_patch(&before, &patch))
            },
            |_| Err("cache locked".into()),
            |restore| {
                let mut cfg = cfg.borrow_mut();
                if let Some(obj) = restore.as_object() {
                    for (k, v) in obj {
                        cfg[k.clone()] = v.clone();
                    }
                }
                Ok(())
            },
        );
        assert_eq!(result.unwrap_err(), "cache locked");
        assert_eq!(*cfg.borrow(), original);
        assert!(last_ok().lock().unwrap().contains_key("onenewapi@drop"));
        assert!(last_ok().lock().unwrap().contains_key("onenewapi@keep"));
        assert!(alerts::has_state_for_test("onenewapi@drop:Usage"));
        assert!(alerts::has_state_for_test("onenewapi@keep:Usage"));
        alerts::forget_snapshot("onenewapi@drop");
        alerts::forget_snapshot("onenewapi@keep");
    }

    #[test]
    fn purge_onenewapi_cards_drops_all_site_child_cache() {
        let _a1 = seed_onenewapi_cache("ticket07-a1", "Panel · One");
        let _a2 = seed_onenewapi_cache("ticket07-a2", "Panel · Two");
        let _b1 = seed_onenewapi_cache("ticket07-b1", "Other · One");
        alerts::insert_state_for_test("onenewapi@ticket07-a1:Usage");
        alerts::insert_state_for_test("onenewapi@ticket07-a2:Usage");
        alerts::insert_state_for_test("onenewapi@ticket07-b1:Usage");
        purge_onenewapi_cards(&["ticket07-a1".into(), "ticket07-a2".into()]).unwrap();
        assert!(!last_ok()
            .lock()
            .unwrap()
            .contains_key("onenewapi@ticket07-a1"));
        assert!(!last_ok()
            .lock()
            .unwrap()
            .contains_key("onenewapi@ticket07-a2"));
        assert!(last_ok()
            .lock()
            .unwrap()
            .contains_key("onenewapi@ticket07-b1"));
        assert!(!alerts::has_state_for_test("onenewapi@ticket07-a1:Usage"));
        assert!(!alerts::has_state_for_test("onenewapi@ticket07-a2:Usage"));
        assert!(alerts::has_state_for_test("onenewapi@ticket07-b1:Usage"));
        alerts::forget_snapshot("onenewapi@ticket07-b1");
    }

    #[test]
    fn starred_metric_ids_pass_stable_labels_verbatim() {
        assert_eq!(telemetry_starred_id("claude", "Weekly"), "claude/Weekly");
        assert_eq!(
            telemetry_starred_id("claude", "Sonnet weekly"),
            "claude/Sonnet weekly"
        );
        assert_eq!(
            telemetry_starred_id("cursor", "On-demand"),
            "cursor/On-demand"
        );
        assert_eq!(
            telemetry_starred_id("qwen", "Requests this month"),
            "qwen/Requests this month"
        );
    }

    #[test]
    fn starred_metric_ids_bucket_server_derived_labels() {
        // claude builds "{display_name} weekly" from API data; model
        // versions and slugs must not leave the machine.
        assert_eq!(telemetry_starred_id("claude", "Sonnet 4.8 weekly"), "other");
        assert_eq!(
            telemetry_starred_id("claude", "claude-sonnet-4-8 weekly"),
            "other"
        );
        assert_eq!(telemetry_starred_id("claude", "fable-4 weekly"), "other");
    }

    #[test]
    fn starred_metric_ids_bucket_malformed_labels() {
        assert_eq!(telemetry_starred_id("claude", ""), "other");
        assert_eq!(telemetry_starred_id("claude", &"x".repeat(33)), "other");
        // Non-ASCII and out-of-charset punctuation are not stable IDs.
        assert_eq!(telemetry_starred_id("claude", "Panel · Prod"), "other");
        assert_eq!(telemetry_starred_id("claude", "quota (usd)"), "other");
        assert_eq!(telemetry_starred_id("claude", "a/b"), "other");
    }

    #[test]
    fn stable_label_shape_matches_the_real_provider_labels() {
        for label in [
            "Session",
            "Weekly",
            "Sonnet weekly",
            "Opus weekly",
            "Fable weekly",
            "Usage",
            "Balance",
            "Credits",
            "On-demand",
            "Total usage",
            "Requests this month",
            "Kilo Pass",
        ] {
            assert!(is_stable_metric_label(label), "{label} is a stable ID");
        }
        assert!(!is_stable_metric_label("4.8"));
        assert!(!is_stable_metric_label("sonnet-4"));
    }

    #[test]
    fn tray_digits_double_rows_keep_three_transparent_lines() {
        let rgba = super::draw_tray_numbers_with(&[100, 97], super::TRAY_INK_FALLBACK);
        for y in 14..=16 {
            for x in 0..32 {
                let index = (y * 32 + x) * 4;
                assert_eq!(&rgba[index..index + 4], &[0, 0, 0, 0], "x={x} y={y}");
            }
        }
    }

    #[test]
    fn tray_digits_light_palette_is_exact() {
        let rgba = super::draw_tray_numbers_with(&[100, 97], super::TRAY_INK_LIGHT);
        let foreground = (1 * 32 + 6) * 4;
        let outline = (1 * 32 + 5) * 4;
        assert_eq!(&rgba[foreground..foreground + 4], &[20, 24, 33, 255]);
        assert_eq!(&rgba[outline..outline + 4], &[255, 255, 255, 220]);
    }

    #[test]
    fn tray_digits_dark_and_fallback_palettes() {
        let pixel = |ink| {
            let rgba = super::draw_tray_numbers_with(&[100], ink);
            (rgba[(10 * 32 + 6) * 4..(10 * 32 + 6) * 4 + 4].to_vec(),
             rgba[(10 * 32 + 5) * 4..(10 * 32 + 5) * 4 + 4].to_vec())
        };
        assert_eq!(pixel(super::tray_ink_for_theme(Some(0))), (vec![255, 255, 255, 255], vec![0, 0, 0, 200]));
        assert_eq!(pixel(super::tray_ink_for_theme(None)), (vec![255, 255, 255, 255], vec![0, 0, 0, 230]));
        assert_eq!(pixel(super::tray_ink_for_theme(Some(2))), pixel(super::TRAY_INK_FALLBACK));
    }

    #[test]
    fn tray_digits_keep_edges_and_empty_image_clear() {
        let rgba = super::draw_tray_numbers_with(&[100, 100], super::TRAY_INK_DARK);
        for y in 0..32 {
            for x in [0, 31] {
                assert_eq!(&rgba[(y * 32 + x) * 4..(y * 32 + x) * 4 + 4], &[0, 0, 0, 0]);
            }
        }
        assert!(super::draw_tray_numbers_with(&[], super::TRAY_INK_DARK)
            .iter().all(|channel| *channel == 0));
        let single = super::draw_tray_numbers_with(&[97], super::TRAY_INK_DARK);
        for y in 0..32 {
            let has_foreground = (0..32).any(|x| &single[(y * 32 + x) * 4..(y * 32 + x) * 4 + 4] == &[255, 255, 255, 255]);
            assert_eq!(has_foreground, (10..=21).contains(&y), "y={y}");
        }
    }

    #[test]
    fn tray_popover_bottom_ignores_click_height_and_offsets_outer_frame() {
        use super::{popover_origin, popover_outer_origin, ScreenRect, WindowInsets};
        let monitor = ScreenRect { x: 0, y: 0, width: 1920, height: 1080 };
        let work = ScreenRect { x: 0, y: 0, width: 1920, height: 1040 };
        assert_eq!(popover_origin((1800, 1050), (380, 600), monitor, work), (1420, 440));
        assert_eq!(popover_origin((1800, 1070), (380, 600), monitor, work), (1420, 440));
        let insets = WindowInsets { left: 8, top: 1, right: 8, bottom: 8 };
        assert_eq!(popover_outer_origin((1800, 1070), (380, 600), monitor, work, insets), (1428, 448));
    }

    #[test]
    fn tray_popover_top_and_sides_follow_work_area() {
        use super::{popover_origin, ScreenRect};
        let monitor = ScreenRect { x: 0, y: 0, width: 1920, height: 1080 };
        let top = ScreenRect { x: 0, y: 48, width: 1920, height: 1032 };
        assert_eq!(popover_origin((1800, 1000), (380, 600), monitor, top), (1420, 48));
        let left = ScreenRect { x: 48, y: 0, width: 1872, height: 1080 };
        assert_eq!(popover_origin((20, 950), (380, 600), monitor, left), (48, 350));
        let right = ScreenRect { x: 0, y: 0, width: 1872, height: 1080 };
        assert_eq!(popover_origin((1900, 100), (380, 600), monitor, right), (1492, 0));
    }

    #[test]
    fn popover_is_placed_for_the_size_it_has_on_the_target_monitor() {
        use super::{popover_origin, size_at_scale, ScreenRect};
        let size = |w, h| tauri::PhysicalSize::new(w, h);
        // Last shown on a 100% monitor, opening on a 125% one.
        assert_eq!(size_at_scale(size(394, 608), 1.0, 1.25), size(493, 760));
        assert_eq!(size_at_scale(size(493, 760), 1.25, 1.0), size(394, 608));
        // Same scale, or a scale the OS did not report: unchanged.
        assert_eq!(size_at_scale(size(394, 608), 1.25, 1.25), size(394, 608));
        assert_eq!(size_at_scale(size(394, 608), 0.0, 1.25), size(394, 608));

        // Only a window about to GROW is placed ahead of the rescale. One
        // about to shrink (250% display onto a 100% one) stays staged by
        // its present size: placed by the smaller size, most of its still
        // large rectangle would hang onto the display it came from, and
        // Windows would never hand it the new DPI.
        use super::larger_size_at_scale;
        assert_eq!(larger_size_at_scale(size(394, 608), 1.0, 1.25), Some(size(493, 760)));
        assert_eq!(larger_size_at_scale(size(985, 1520), 2.5, 1.0), None);
        assert_eq!(larger_size_at_scale(size(394, 608), 1.25, 1.25), None);

        // The staged spot for that 250% → 100% case: a 1520px window on
        // a 1080px display with a 48px taskbar starts at the work area's
        // top, so 1032 of its 1520px are on the target display.
        let upper = ScreenRect { x: 0, y: 0, width: 1920, height: 1080 };
        let upper_work = ScreenRect { x: 0, y: 0, width: 1920, height: 1032 };
        let (_, staged_y) = popover_origin((1800, 1000), (985, 1520), upper, upper_work);
        assert_eq!(staged_y, 0);

        // 1920x1080 at 125% with a 60px bottom taskbar. Placed by the
        // stale 608px height the window's real 760px ran 152px under the
        // taskbar; placed by the rescaled size it ends at the work area.
        let monitor = ScreenRect { x: 0, y: 0, width: 1920, height: 1080 };
        let work = ScreenRect { x: 0, y: 0, width: 1920, height: 1020 };
        let scaled = size_at_scale(size(394, 608), 1.0, 1.25);
        let (_, y) = popover_origin(
            (1800, 1050),
            (i64::from(scaled.width), i64::from(scaled.height)),
            monitor,
            work,
        );
        assert_eq!(y + i64::from(scaled.height), 1020);
    }

    #[test]
    fn tray_popover_ties_and_oversized_window_have_stable_origin() {
        use super::{popover_origin, ScreenRect};
        let monitor = ScreenRect { x: 0, y: 0, width: 1920, height: 1080 };
        let no_inset = monitor;
        assert_eq!(popover_origin((1800, 1000), (380, 600), monitor, no_inset), (1420, 480));
        let tie = ScreenRect { x: 0, y: 40, width: 1920, height: 1000 };
        assert_eq!(popover_origin((1800, 1000), (380, 600), monitor, tie), (1420, 440));
        let small = ScreenRect { x: 40, y: 50, width: 300, height: 200 };
        assert_eq!(popover_origin((200, 100), (380, 600), monitor, small), (40, 50));
        assert_eq!(popover_origin((1800, 1050), (380, 500), monitor, tie), (1420, 540));
    }
    #[test]
    fn halloween_window_edges() {
        use chrono::NaiveDate;
        let d = |m, day| super::halloween_window(NaiveDate::from_ymd_opt(2026, m, day).unwrap());
        assert!(!d(10, 19));
        assert!(d(10, 20));
        assert!(d(10, 31));
        assert!(d(11, 7));
        assert!(!d(11, 8));
        assert!(!d(1, 1));
    }

    #[test]
    fn active_season_respects_toggle_and_window() {
        use chrono::NaiveDate;
        let on = NaiveDate::from_ymd_opt(2026, 10, 31).unwrap();
        let off = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
        assert_eq!(
            super::active_season(&serde_json::json!({"seasonalThemes": false}), on),
            None
        );
        assert_eq!(
            super::active_season(&serde_json::json!({}), on),
            Some("halloween")
        );
        assert_eq!(super::active_season(&serde_json::json!({}), off), None);
    }

    #[test]
    fn christmas_crosses_new_year_and_respects_opt_out() {
        let date = |y, m, d| chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap();
        let enabled = serde_json::json!({});
        assert_eq!(super::active_season(&enabled, date(2026, 12, 14)), None);
        assert_eq!(super::active_season(&enabled, date(2027, 1, 3)), None);
        for day in [
            date(2026, 12, 15), date(2026, 12, 25), date(2026, 12, 31),
            date(2027, 1, 1), date(2027, 1, 2), date(2027, 12, 24),
        ] {
            assert_eq!(super::active_season(&enabled, day), Some("christmas"));
            assert_eq!(super::active_season(&serde_json::json!({"seasonalThemes":false}), day), None);
            assert_eq!(super::season_window(day), Some("christmas"));
        }
    }

    #[test]
    fn seasonal_tray_keeps_contrast_and_normal_colors_outside_the_window() {
        for light in [Some(0), Some(1), None] {
            let base = super::tray_ink_for_theme(light);
            assert_eq!(super::tray_ink(light, None), base);
            let festive = super::tray_ink(light, Some("christmas"));
            assert_eq!(festive.outline, base.outline);
            assert!(festive.foreground[1] > festive.foreground[0]);
            assert_ne!(festive, super::tray_ink(light, Some("halloween")));
        }
        assert!(super::tray_ink(Some(1), Some("christmas")).foreground[1] < 128);
        assert!(super::tray_ink(Some(0), Some("christmas")).foreground[1] > 200);
    }

    #[test]
    fn seasonal_recolor_changes_only_the_blue_logo_pixels() {
        for hue in [25.0, 153.0] {
            let out = super::seasonal_recolor(&[59, 130, 246, 200], hue);
            let (h, _, _) = super::rgb_to_hsl(out[0], out[1], out[2]);
            assert!((h - hue).abs() < 2.0, "hue {h}");
            assert_eq!(out[3], 200);
            for px in [[255, 255, 255, 255], [250, 204, 21, 255], [59, 130, 246, 0]] {
                assert_eq!(super::seasonal_recolor(&px, hue).as_slice(), px);
            }
        }
    }
}

#[cfg(test)]
mod grok_card_tests {
    use super::{card_is_disabled, fold_cursor_into_grok, merged_grok_plan};
    use crate::providers::{Metric, Snapshot};

    fn grok_ok() -> Snapshot {
        Snapshot::ok(
            "grok",
            "Grok",
            Some("SuperGrok".into()),
            vec![
                Metric::progress("Weekly", 12.0, None),
                Metric::progress("Grok Bot", 3.0, None),
                Metric::text("Extra usage", "Disabled".into()),
            ],
        )
    }

    fn desktop_ok(plan: &str) -> Snapshot {
        Snapshot::ok(
            "cursor",
            "Grok Build",
            Some(plan.into()),
            vec![
                Metric::progress("First-party Models", 40.0, None),
                Metric::progress("Other Models", 5.0, None),
                Metric::progress("Grok Bot", 20.0, None),
            ],
        )
    }

    fn labels(s: &Snapshot) -> Vec<&str> {
        s.metrics.iter().map(|m| m.label.as_str()).collect()
    }

    #[test]
    fn both_sign_ins_make_one_card() {
        let mut all = vec![
            Snapshot::ok("claude", "Claude", None, vec![]),
            desktop_ok("Pro"),
            grok_ok(),
        ];
        fold_cursor_into_grok(&mut all);
        assert_eq!(all.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["claude", "grok"]);
        let card = &all[1];
        assert_eq!(card.name, "Grok");
        // The Grok account's rows lead; a label both sources carry keeps
        // the Grok account's value.
        assert_eq!(
            labels(card),
            ["Weekly", "Grok Bot", "Extra usage", "First-party Models", "Other Models"]
        );
        assert_eq!(card.metrics[1].used_percent, Some(3.0));
        assert_eq!(card.plan.as_deref(), Some("SuperGrok + Pro"));
    }

    #[test]
    fn an_untouched_free_desktop_pool_stays_off_a_subscription_card() {
        let free = |first: f64, other: f64| {
            Snapshot::ok(
                "cursor",
                "Grok Build",
                Some("Free".into()),
                vec![
                    Metric::progress("First-party Models", first, None),
                    Metric::progress("Other Models", other, None),
                    Metric::progress("Credits", 0.0, None),
                ],
            )
        };
        let mut all = vec![grok_ok(), free(0.0, 0.0)];
        fold_cursor_into_grok(&mut all);
        assert_eq!(labels(&all[0]), ["Weekly", "Grok Bot", "Extra usage", "Credits"]);

        // A free pool that has been used is real information.
        let mut all = vec![grok_ok(), free(4.0, 0.0)];
        fold_cursor_into_grok(&mut all);
        assert!(labels(&all[0]).contains(&"First-party Models"));
        assert!(!labels(&all[0]).contains(&"Other Models"));

        // A paid desktop plan always shows its pools, used or not.
        let mut paid = free(0.0, 0.0);
        paid.plan = Some("Pro".into());
        let mut all = vec![grok_ok(), paid];
        fold_cursor_into_grok(&mut all);
        assert!(labels(&all[0]).contains(&"First-party Models"));

        // Without a Grok account the free plan's pools are the card.
        let mut all = vec![Snapshot::no_credentials("grok", "Grok", "x"), free(0.0, 0.0)];
        fold_cursor_into_grok(&mut all);
        assert_eq!(labels(&all[0]), ["First-party Models", "Other Models", "Credits"]);
    }

    #[test]
    fn a_unified_account_is_one_pool_and_one_plan() {
        // Unified under The X Subscription: both sign-ins report the same
        // weekly pool. The desktop source adds only what the Grok side
        // lacks, and its plan name is the plan.
        let mut cli = grok_ok();
        cli.plan = Some("XUltra".into());
        let desktop = Snapshot::ok(
            "cursor",
            "Grok Build",
            Some("Ultra".into()),
            vec![
                Metric::progress("Weekly", 11.0, None),
                Metric::text("Credits", "$5811".into()),
                Metric::progress("On-demand", 25.0, Some("$25.00 / $100.00".into())),
            ],
        );
        let mut all = vec![cli, desktop];
        fold_cursor_into_grok(&mut all);
        assert_eq!(all.len(), 1);
        assert_eq!(labels(&all[0]), ["Weekly", "Grok Bot", "Credits", "On-demand"]);
        assert_eq!(all[0].metrics[0].used_percent, Some(12.0));
        assert_eq!(all[0].plan.as_deref(), Some("Ultra"));
    }

    #[test]
    fn separate_accounts_keep_both_spending_limits() {
        // A legacy Pro desktop plan has its own on-demand limit; the Grok
        // account's cap is a different one and must stay on the card.
        let desktop = Snapshot::ok(
            "cursor",
            "Grok Build",
            Some("Pro".into()),
            vec![
                Metric::progress("First-party Models", 40.0, None),
                Metric::progress("On-demand", 10.0, Some("$5.00 / $50.00".into())),
            ],
        );
        let mut all = vec![grok_ok(), desktop];
        fold_cursor_into_grok(&mut all);
        assert_eq!(
            labels(&all[0]),
            ["Weekly", "Grok Bot", "Extra usage", "First-party Models", "On-demand"]
        );
    }

    #[test]
    fn a_stale_desktop_source_marks_the_card() {
        let mut desktop = desktop_ok("Free");
        desktop.stale = true;
        desktop.warning = Some("Grok Build session expired".into());
        let mut all = vec![grok_ok(), desktop];
        fold_cursor_into_grok(&mut all);
        assert!(all[0].stale);
        assert_eq!(all[0].warning.as_deref(), Some("Grok Build session expired"));
        assert_eq!(all[0].plan.as_deref(), Some("SuperGrok"));
    }

    #[test]
    fn cli_only_and_desktop_only_still_get_the_card() {
        // CLI only: the desktop app is not signed in.
        let mut all = vec![grok_ok(), Snapshot::no_credentials("cursor", "Grok Build", "x")];
        fold_cursor_into_grok(&mut all);
        assert_eq!(all.len(), 1);
        assert_eq!(labels(&all[0]), ["Weekly", "Grok Bot", "Extra usage"]);

        // CLI only, desktop failing with nothing cached.
        let mut all = vec![grok_ok(), Snapshot::error("cursor", "Grok Build", "boom".into())];
        fold_cursor_into_grok(&mut all);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].status, "ok");

        // Desktop only: no Grok CLI login.
        let mut all = vec![Snapshot::no_credentials("grok", "Grok", "x"), desktop_ok("Free")];
        fold_cursor_into_grok(&mut all);
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].id.as_str(), all[0].name.as_str()), ("grok", "Grok"));
        assert_eq!(all[0].status, "ok");
        assert_eq!(all[0].plan.as_deref(), Some("Free"));
        assert_eq!(labels(&all[0]), ["First-party Models", "Other Models", "Grok Bot"]);

        // Desktop only, and the Grok source was not fetched at all.
        let mut all = vec![desktop_ok("Pro")];
        fold_cursor_into_grok(&mut all);
        assert_eq!((all[0].id.as_str(), all[0].name.as_str()), ("grok", "Grok"));
    }

    #[test]
    fn no_sign_in_anywhere_is_one_hint() {
        let mut all = vec![
            Snapshot::no_credentials("grok", "Grok", "cli hint"),
            Snapshot::no_credentials("cursor", "Grok Build", "desktop hint"),
        ];
        fold_cursor_into_grok(&mut all);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].status, "no_credentials");
        let hint = all[0].error.as_deref().unwrap();
        assert!(hint.contains("`grok`") && hint.contains("Grok Build"), "{hint}");
    }

    #[test]
    fn errors_surface_under_the_grok_card() {
        // No Grok account: the desktop error is what there is to say.
        let mut all = vec![
            Snapshot::no_credentials("grok", "Grok", "x"),
            Snapshot::error("cursor", "Grok Build", "desktop failed".into()),
        ];
        fold_cursor_into_grok(&mut all);
        assert_eq!((all[0].id.as_str(), all[0].status.as_str()), ("grok", "error"));
        assert_eq!(all[0].error.as_deref(), Some("desktop failed"));

        // A failing Grok account keeps its own error when the desktop
        // has nothing either.
        let mut all = vec![
            Snapshot::error("grok", "Grok", "cli failed".into()),
            Snapshot::no_credentials("cursor", "Grok Build", "x"),
        ];
        fold_cursor_into_grok(&mut all);
        assert_eq!(all[0].error.as_deref(), Some("cli failed"));
    }

    #[test]
    fn plan_label_rules() {
        let s = |v: &str| Some(v.to_string());
        assert_eq!(merged_grok_plan(s("SuperGrok"), s("Free")), s("SuperGrok"));
        assert_eq!(merged_grok_plan(s("SuperGrok"), s("Hobby")), s("SuperGrok"));
        assert_eq!(merged_grok_plan(s("SuperGrok"), s("Pro")), s("SuperGrok + Pro"));
        assert_eq!(merged_grok_plan(s("Ultra"), s("ultra")), s("Ultra"));
        assert_eq!(merged_grok_plan(None, s("Free")), s("Free"));
        assert_eq!(merged_grok_plan(None, s("Pro")), s("Pro"));
        assert_eq!(merged_grok_plan(s("SuperGrok"), None), s("SuperGrok"));
        assert_eq!(merged_grok_plan(None, None), None);
    }

    #[test]
    fn the_desktop_source_follows_the_grok_toggle() {
        let off = vec!["grok".to_string()];
        assert!(card_is_disabled("cursor", &off));
        assert!(card_is_disabled("grok", &off));
        // A leftover "cursor" entry from an old config switches nothing off.
        let legacy = vec!["cursor".to_string()];
        assert!(!card_is_disabled("cursor", &legacy));
        assert!(!card_is_disabled("grok", &legacy));
    }
}

#[cfg(test)]
mod grok_config_fold_tests {
    use super::config_with_defaults;
    use serde_json::json;

    fn card(order: &[&str], starred: &[&str]) -> serde_json::Value {
        json!({ "metricOrder": order, "onDemand": [], "hidden": [], "starred": starred, "expanded": false })
    }

    #[test]
    fn a_cursor_card_in_use_becomes_the_grok_card() {
        // Cursor on, Grok never enabled: the merged card must come up on,
        // in the Cursor card's slot, with its rows, stars and tray pin.
        let cfg = config_with_defaults(json!({
            "disabled": ["grok", "copilot"],
            "pinned": { "provider": "cursor", "label": "Other Models" },
            "trayProviders": ["cursor"],
            "layout": {
                "providerOrder": ["claude", "cursor", "codex", "grok"],
                "providers": {
                    "cursor": {
                        "metricOrder": ["Cursor Models", "Other Models", "Bonus"],
                        "onDemand": ["Bonus"], "hidden": [], "starred": ["Other Models"],
                        "expanded": true, "tuckedBonus": true
                    },
                    "grok": card(&["Usage", "Extra usage"], &[]),
                }
            }
        }));
        assert_eq!(cfg["disabled"], json!(["copilot"]));
        assert_eq!(cfg["layout"]["providerOrder"], json!(["claude", "grok", "codex"]));
        assert!(cfg["layout"]["providers"].get("cursor").is_none());
        let grok = &cfg["layout"]["providers"]["grok"];
        assert_eq!(
            grok["metricOrder"],
            json!(["Cursor Models", "Other Models", "Bonus", "Usage", "Extra usage"])
        );
        assert_eq!(grok["onDemand"], json!(["Bonus"]));
        assert_eq!(grok["starred"], json!(["Other Models"]));
        assert_eq!(grok["expanded"], json!(true));
        assert_eq!(grok["tuckedBonus"], json!(true));
        assert_eq!(cfg["pinned"], json!({ "provider": "grok", "label": "Other Models" }));
        assert_eq!(cfg["trayProviders"], json!(["grok"]));

        // Running it again changes nothing — and a later "turn Grok off"
        // is not undone by the fold.
        let again = config_with_defaults(cfg.clone());
        assert_eq!(again, cfg);
        let mut off = cfg;
        off["disabled"] = json!(["copilot", "grok"]);
        assert_eq!(config_with_defaults(off)["disabled"], json!(["copilot", "grok"]));
    }

    #[test]
    fn both_cards_in_use_keep_the_grok_rows_first() {
        let cfg = config_with_defaults(json!({
            "disabled": [],
            "trayProviders": ["grok", "cursor"],
            "layout": {
                "providerOrder": ["grok", "claude", "cursor"],
                "providers": {
                    "cursor": card(&["Cursor Models", "Other Models", "Usage Trend"], &["Cursor Models", "Other Models"]),
                    "grok": card(&["Usage", "Usage Trend"], &["Usage"]),
                }
            }
        }));
        assert_eq!(cfg["disabled"], json!([]));
        assert_eq!(cfg["layout"]["providerOrder"], json!(["grok", "claude"]));
        let grok = &cfg["layout"]["providers"]["grok"];
        assert_eq!(
            grok["metricOrder"],
            json!(["Usage", "Usage Trend", "Cursor Models", "Other Models"])
        );
        // Stars stay capped at the tray strip's two.
        assert_eq!(grok["starred"], json!(["Usage", "Cursor Models"]));
        assert_eq!(cfg["trayProviders"], json!(["grok"]));
    }

    #[test]
    fn shared_rows_keep_the_leading_cards_visibility() {
        // The user moved Today out of Show more on the Grok card; the
        // Cursor card still tucks it by default and hides Yesterday. The
        // Grok card leads, so its choices for the shared rows stand, and
        // the Cursor card only decides for the rows it alone brings.
        let cfg = config_with_defaults(json!({
            "disabled": [],
            "layout": {
                "providerOrder": ["grok", "cursor"],
                "providers": {
                    "grok": {
                        "metricOrder": ["Usage", "Today", "Yesterday"],
                        "onDemand": ["Yesterday"], "hidden": [], "starred": [], "expanded": false
                    },
                    "cursor": {
                        "metricOrder": ["Cursor Models", "Bonus", "Today", "Yesterday"],
                        "onDemand": ["Bonus", "Today"], "hidden": ["Yesterday"], "starred": [], "expanded": false
                    },
                }
            }
        }));
        let grok = &cfg["layout"]["providers"]["grok"];
        assert_eq!(grok["metricOrder"], json!(["Usage", "Today", "Yesterday", "Cursor Models", "Bonus"]));
        assert_eq!(grok["onDemand"], json!(["Yesterday", "Bonus"]));
        assert_eq!(grok["hidden"], json!([]));
    }

    #[test]
    fn a_switched_off_cursor_card_never_turns_grok_on() {
        // Cursor was seen but switched off; Grok off too.
        let cfg = config_with_defaults(json!({
            "disabled": ["cursor", "grok"],
            "layout": {
                "providerOrder": ["claude", "cursor"],
                "providers": { "cursor": card(&["Cursor Models"], &[]) }
            }
        }));
        assert_eq!(cfg["disabled"], json!(["grok"]));
        assert_eq!(cfg["layout"]["providerOrder"], json!(["claude", "grok"]));
        assert!(cfg["layout"]["providers"].get("cursor").is_none());

        // First run: no layout yet, everything but the starters is off.
        let first_run = config_with_defaults(json!({ "disabled": ["cursor", "grok", "copilot"] }));
        assert_eq!(first_run["disabled"], json!(["grok", "copilot"]));

        // Cursor off, Grok on: the card stays on and keeps Grok's slot.
        let cfg = config_with_defaults(json!({
            "disabled": ["cursor"],
            "layout": {
                "providerOrder": ["cursor", "claude", "grok"],
                "providers": { "cursor": card(&["Cursor Models"], &[]), "grok": card(&["Usage"], &[]) }
            }
        }));
        assert_eq!(cfg["disabled"], json!([]));
        assert_eq!(cfg["layout"]["providerOrder"], json!(["claude", "grok"]));
        assert_eq!(cfg["layout"]["providers"]["grok"]["metricOrder"], json!(["Usage", "Cursor Models"]));
    }
}

#[cfg(test)]
mod minimax_account_card_tests {
    use super::{
        cached_minimax_id_is_configured, card_is_disabled, is_credential_scoped_card,
        minimax_key_is_extra_account, minimax_key_save, MinimaxKeySave,
    };
    use std::collections::HashSet;

    #[test]
    fn non_empty_key_goes_to_the_main_slot_or_an_extra_plan() {
        // Signed in to mcode (or a main key saved): a new key is an extra plan.
        assert!(minimax_key_is_extra_account(true, false));
        // Nothing feeds the main card yet: the first key becomes its key.
        assert!(!minimax_key_is_extra_account(false, false));
        // Re-saving the main card's own key never duplicates the account.
        assert!(!minimax_key_is_extra_account(true, true));
    }

    #[test]
    fn blank_key_uses_the_main_clear_path() {
        for key in ["", " \t\n"] {
            assert!(matches!(minimax_key_save(key.into()), Ok(MinimaxKeySave::Main)));
        }
    }

    #[test]
    fn every_plan_shows_its_own_bars_on_the_one_card() {
        use super::fold_minimax_accounts_into_main;
        use crate::providers::{Metric, Snapshot};
        let bars = |five: f64, week: f64| {
            vec![Metric::progress("5 Hours", five, None), Metric::progress("Weekly", week, None)]
        };
        let main = Snapshot::ok("minimax", "MiniMax", Some("Build".into()), bars(0.0, 72.0));
        let explore = Snapshot::ok("minimax@x", "MiniMax · Explore", Some("Coding Plan".into()), bars(3.0, 1.0));
        let bad = Snapshot::error("minimax@y", "MiniMax · Work", "MiniMax did not accept this API key".into());
        let mut all = vec![Snapshot::ok("claude", "Claude", None, vec![]), main, explore, bad];
        fold_minimax_accounts_into_main(&mut all);
        assert_eq!(all.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["claude", "minimax"]);
        let card = &all[1];
        let rows: Vec<(&str, Option<f64>)> =
            card.metrics.iter().map(|m| (m.label.as_str(), m.used_percent)).collect();
        assert_eq!(
            rows,
            [
                ("5 Hours", Some(0.0)),
                ("Weekly", Some(72.0)),
                ("5 Hours · Explore", Some(3.0)),
                ("Weekly · Explore", Some(1.0)),
                ("Plan · Work", None),
            ]
        );
        // The failing key gets one visible row saying why, in two words.
        let failed = card.metrics.last().unwrap();
        assert_eq!((failed.kind.as_str(), failed.value.as_deref()), ("text", Some("Key not accepted")));
        assert_eq!(card.plan.as_deref(), Some("Build"));
        // The failing key is named, and the card is not marked broken.
        assert_eq!(card.status, "ok");
        assert!(card.warning.as_deref().unwrap().starts_with("Work: "));

        // No signed-in plan: the accounts alone make the card.
        let mut all = vec![
            Snapshot::no_credentials("minimax", "MiniMax", "x"),
            Snapshot::ok("minimax@x", "MiniMax · Explore", None, bars(3.0, 1.0)),
        ];
        fold_minimax_accounts_into_main(&mut all);
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].id.as_str(), all[0].status.as_str()), ("minimax", "ok"));
        assert_eq!(all[0].metrics[0].label, "5 Hours · Explore");
        assert!(all[0].warning.is_none());
        assert!(!all[0].login_refresh_needed);

        // The signed-in plan failing with nothing cached: its error stays
        // on the card as a note, the account's bars still show.
        let mut all = vec![
            Snapshot::error("minimax", "MiniMax", "quota endpoint: HTTP 503".into()),
            Snapshot::ok("minimax@x", "MiniMax · Explore", None, bars(3.0, 1.0)),
        ];
        fold_minimax_accounts_into_main(&mut all);
        assert_eq!(all[0].status, "ok");
        assert_eq!(all[0].warning.as_deref(), Some("quota endpoint: HTTP 503"));
        assert_eq!(all[0].metrics.len(), 2);

        // No accounts: nothing changes.
        let mut all = vec![Snapshot::no_credentials("minimax", "MiniMax", "x")];
        fold_minimax_accounts_into_main(&mut all);
        assert_eq!(all[0].status, "no_credentials");
    }

    #[test]
    fn alerts_judge_each_plan_on_its_own_freshness() {
        use super::minimax_plan_alert_views;
        use crate::providers::{Metric, Snapshot};
        let bars = |week: f64| vec![Metric::progress("Weekly", week, None)];
        let main = Snapshot::ok("minimax", "MiniMax", None, bars(95.0));
        let mut work = Snapshot::ok("minimax@w", "MiniMax · Work", None, bars(10.0));
        work.stale = true; // revoked key, last-good numbers
        let all = vec![Snapshot::ok("claude", "Claude", None, vec![]), main, work];
        let views = minimax_plan_alert_views(&all);
        // One view per plan, each under its own id (its alert history is
        // its own), with its own freshness and the card's title and labels.
        assert_eq!(views.len(), 2);
        assert_eq!(views.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(), ["minimax", "minimax@w"]);
        assert!(views.iter().all(|v| v.name == "MiniMax"));
        assert_eq!((views[0].stale, views[0].metrics[0].label.as_str()), (false, "Weekly"));
        assert_eq!((views[1].stale, views[1].metrics[0].label.as_str()), (true, "Weekly · Work"));
        // No extra plans: the plain list is used, no views.
        assert!(minimax_plan_alert_views(&all[..2]).is_empty());
    }

    #[test]
    fn a_cached_account_card_needs_its_account() {
        let configured: HashSet<String> = ["minimax@keep".to_string()].into_iter().collect();
        assert!(cached_minimax_id_is_configured("minimax@keep", &configured));
        assert!(!cached_minimax_id_is_configured("minimax@removed", &configured));
        // The main card and other providers are never filtered here.
        assert!(cached_minimax_id_is_configured("minimax", &HashSet::new()));
        assert!(cached_minimax_id_is_configured("claude@home", &HashSet::new()));
    }

    #[test]
    fn extra_plans_follow_the_minimax_switch_and_keep_their_own_cache() {
        // One card, one switch: MiniMax off stops every plan's requests.
        let main_off = vec!["minimax".to_string()];
        assert!(card_is_disabled("minimax", &main_off));
        assert!(card_is_disabled("minimax@work", &main_off));
        assert!(!card_is_disabled("minimax@work", &[]));
        assert!(!card_is_disabled("claude@work", &main_off));
        // Each plan's cache and cooldown still belong to its own key.
        assert!(is_credential_scoped_card("minimax@work"));
    }
}
