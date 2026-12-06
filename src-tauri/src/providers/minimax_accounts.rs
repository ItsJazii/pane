//! Extra MiniMax plans, each tracked by its own plan API key.
//!
//! The account signed in to MiniMax Code (mcode) feeds the `minimax` card
//! and needs nothing here. Every further key saved in Settings' MiniMax
//! field is fetched and cached under an id of its own, `minimax@<id>`,
//! from that key's quota endpoint; its rows are then shown on the one
//! MiniMax card ("5 Hours · <name>"). Keys live in
//! `%APPDATA%\Pane\minimax-accounts.json`, written owner-only, and are sent
//! only to MiniMax's quota hosts.

use super::onenewapi::ids::new_id_avoiding;
use super::onenewapi::store::{atomic_write, restrict_owner_only};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub const FAMILY: &str = "minimax";
const FILE: &str = "minimax-accounts.json";
/// A cap on what the Settings list can grow to — each account is one
/// request per refresh.
pub const MAX_ACCOUNTS: usize = 20;
const MAX_NAME_CHARS: usize = 40;
const MAX_KEY_BYTES: usize = 4096;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoreFile {
    version: u32,
    /// Next number for an unnamed account ("Account 2", "Account 3", …).
    /// The mcode login is account one, so this starts at 2.
    next_ordinal: u32,
    accounts: Vec<Record>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    id: String,
    name: String,
    api_key: String,
}

impl Default for StoreFile {
    fn default() -> Self {
        Self { version: 1, next_ordinal: 2, accounts: Vec::new() }
    }
}

/// What Settings lists — never the key.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AccountDto {
    pub id: String,
    pub name: String,
    /// The id this account is fetched and cached under (`minimax@<id>`).
    pub card_id: String,
}

/// One account ready to fetch.
#[derive(Debug, Clone)]
pub struct AccountCard {
    pub id: String,
    pub name: String,
    pub api_key: String,
}

pub fn card_id(id: &str) -> String {
    format!("{FAMILY}@{id}")
}

pub fn card_name(name: &str) -> String {
    format!("MiniMax · {name}")
}

/// True for an extra account's snapshot id (`minimax@…`), false for the main
/// `minimax` card and every other provider.
pub fn is_account_card(id: &str) -> bool {
    id.strip_prefix(FAMILY).is_some_and(|rest| rest.starts_with('@'))
}

fn store_path(dir: &Path) -> PathBuf {
    dir.join(FILE)
}

fn load(dir: &Path) -> Result<StoreFile, String> {
    let path = store_path(dir);
    if !path.exists() {
        return Ok(StoreFile::default());
    }
    if path.is_file() {
        restrict_owner_only(&path)?;
    }
    let raw = super::read_small_text(&path, 1_048_576, FILE)?;
    let doc: StoreFile = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .map_err(|_| format!("{FILE} is unreadable"))?;
    if doc.version != 1 {
        return Err(format!("{FILE} has unsupported version {}", doc.version));
    }
    Ok(doc)
}

fn save(dir: &Path, doc: &StoreFile) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("create config dir: {e}"))?;
    let raw = serde_json::to_string_pretty(doc).map_err(|e| format!("serialize {FILE}: {e}"))?;
    atomic_write(&store_path(dir), &raw)
}

fn dto(record: &Record) -> AccountDto {
    AccountDto {
        id: record.id.clone(),
        name: record.name.clone(),
        card_id: card_id(&record.id),
    }
}

/// A display name: control characters dropped, whitespace collapsed,
/// capped in length. The name becomes part of the plan's row labels
/// ("5 Hours · Work"), so it never contains the characters those labels
/// are split on: the middle dot (the label's own separator), `|`
/// (Customize's row ids) and `::` (the tray-pin id).
fn clean_name(raw: &str) -> String {
    let mut collapsed = raw
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if matches!(c, '·' | '|') { '-' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    while collapsed.contains("::") {
        collapsed = collapsed.replace("::", ":");
    }
    collapsed.chars().take(MAX_NAME_CHARS).collect()
}

fn name_taken(doc: &StoreFile, name: &str, except: Option<&str>) -> bool {
    doc.accounts
        .iter()
        .any(|a| except != Some(a.id.as_str()) && a.name.eq_ignore_ascii_case(name))
}

/// The name to store: the cleaned one when given (must be free), else the
/// next unused "Account N".
fn assign_name(doc: &mut StoreFile, raw: &str, except: Option<&str>) -> Result<String, String> {
    let name = clean_name(raw);
    if !name.is_empty() {
        if name_taken(doc, &name, except) {
            return Err("an account with this name already exists".into());
        }
        return Ok(name);
    }
    loop {
        let n = doc.next_ordinal.max(2);
        doc.next_ordinal = n
            .checked_add(1)
            .ok_or_else(|| "could not allocate an account name".to_string())?;
        let candidate = format!("Account {n}");
        if !name_taken(doc, &candidate, except) {
            return Ok(candidate);
        }
    }
}

/// The name of the saved plan that uses `key`, if any.
pub fn plan_name_for_key_in(dir: &Path, key: &str) -> Result<Option<String>, String> {
    let key = key.trim();
    Ok(load(dir)?.accounts.into_iter().find(|a| a.api_key == key).map(|a| a.name))
}

pub fn list_in(dir: &Path) -> Result<Vec<AccountDto>, String> {
    Ok(load(dir)?.accounts.iter().map(dto).collect())
}

pub fn add_in(dir: &Path, name: &str, api_key: &str) -> Result<AccountDto, String> {
    let key = api_key.trim();
    if key.is_empty() {
        return Err("API key is required".into());
    }
    if key.len() > MAX_KEY_BYTES || key.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("that does not look like an API key".into());
    }
    let mut doc = load(dir)?;
    if doc.accounts.len() >= MAX_ACCOUNTS {
        return Err(format!("at most {MAX_ACCOUNTS} extra MiniMax plans can be added"));
    }
    if doc.accounts.iter().any(|a| a.api_key == key) {
        return Err("this API key is already added".into());
    }
    let name = assign_name(&mut doc, name, None)?;
    let occupied: HashSet<String> = doc.accounts.iter().map(|a| a.id.clone()).collect();
    let record = Record {
        id: new_id_avoiding(&occupied)?,
        name,
        api_key: key.to_string(),
    };
    let out = dto(&record);
    doc.accounts.push(record);
    save(dir, &doc)?;
    Ok(out)
}

pub fn rename_in(dir: &Path, id: &str, name: &str) -> Result<AccountDto, String> {
    let mut doc = load(dir)?;
    if !doc.accounts.iter().any(|a| a.id == id) {
        return Err("account not found".into());
    }
    let name = assign_name(&mut doc, name, Some(id))?;
    let record = doc
        .accounts
        .iter_mut()
        .find(|a| a.id == id)
        .ok_or_else(|| "account not found".to_string())?;
    record.name = name;
    let out = dto(record);
    save(dir, &doc)?;
    Ok(out)
}

pub fn remove_in(dir: &Path, id: &str) -> Result<(), String> {
    let mut doc = load(dir)?;
    let before = doc.accounts.len();
    doc.accounts.retain(|a| a.id != id);
    if doc.accounts.len() == before {
        return Err("account not found".into());
    }
    save(dir, &doc)
}

pub fn cards_in(dir: &Path) -> Result<Vec<AccountCard>, String> {
    Ok(load(dir)?
        .accounts
        .into_iter()
        .map(|a| AccountCard {
            id: card_id(&a.id),
            name: card_name(&a.name),
            api_key: a.api_key,
        })
        .collect())
}

pub fn plan_name_for_key(key: &str) -> Result<Option<String>, String> {
    plan_name_for_key_in(&super::config_dir(), key)
}

/// Whether `key` is saved as an extra plan. An unreadable store counts as
/// "no" — the caller's fallback then behaves as it did before plans.
pub fn has_key(key: &str) -> bool {
    plan_name_for_key(key).ok().flatten().is_some()
}

pub fn list() -> Result<Vec<AccountDto>, String> {
    list_in(&super::config_dir())
}

pub fn add(name: &str, api_key: &str) -> Result<AccountDto, String> {
    add_in(&super::config_dir(), name, api_key)
}

pub fn rename(id: &str, name: &str) -> Result<AccountDto, String> {
    rename_in(&super::config_dir(), id, name)
}

pub fn remove(id: &str) -> Result<(), String> {
    remove_in(&super::config_dir(), id)
}

/// The accounts to fetch this refresh. An unreadable store yields none —
/// the main card is unaffected, and Settings reports the error.
pub fn cards() -> Vec<AccountCard> {
    cards_in(&super::config_dir()).unwrap_or_else(|e| {
        eprintln!("[pane] minimax accounts: {e}");
        Vec::new()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "pane-minimax-accounts-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn add_list_rename_remove_round_trip() {
        let dir = temp_dir("roundtrip");
        assert!(list_in(&dir).unwrap().is_empty());
        assert!(cards_in(&dir).unwrap().is_empty());

        let work = add_in(&dir, "  Work \t plan ", " sk-cp-work-0000000000 ").unwrap();
        assert_eq!(work.name, "Work plan");
        assert_eq!(work.card_id, format!("minimax@{}", work.id));
        // Unnamed accounts count on from the mcode login ("account one").
        let second = add_in(&dir, "", "sk-cp-second-000000000").unwrap();
        assert_eq!(second.name, "Account 2");
        let third = add_in(&dir, "   ", "sk-cp-third-0000000000").unwrap();
        assert_eq!(third.name, "Account 3");
        assert_ne!(work.id, second.id);

        let cards = cards_in(&dir).unwrap();
        assert_eq!(cards.len(), 3);
        assert_eq!(cards[0].id, work.card_id);
        assert_eq!(cards[0].name, "MiniMax · Work plan");
        // The stored key is trimmed and goes out only through cards().
        assert_eq!(cards[0].api_key, "sk-cp-work-0000000000");
        let listed = serde_json::to_string(&list_in(&dir).unwrap()).unwrap();
        assert!(!listed.contains("sk-cp"), "{listed}");

        let renamed = rename_in(&dir, &second.id, "Personal").unwrap();
        assert_eq!((renamed.id.as_str(), renamed.name.as_str()), (second.id.as_str(), "Personal"));
        // Renaming to its own name is fine; to another account's is not.
        assert!(rename_in(&dir, &second.id, "personal").is_ok());
        assert!(rename_in(&dir, &second.id, "work PLAN").is_err());
        assert!(rename_in(&dir, "nope", "x").is_err());

        remove_in(&dir, &work.id).unwrap();
        assert!(remove_in(&dir, &work.id).is_err());
        let left: Vec<String> = list_in(&dir).unwrap().into_iter().map(|a| a.name).collect();
        // (its own-name rename above stored the lowercase spelling)
        assert_eq!(left, ["personal", "Account 3"]);
        // A freed number is not handed out again.
        assert_eq!(add_in(&dir, "", "sk-cp-fourth-000000000").unwrap().name, "Account 4");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_bad_and_duplicate_keys() {
        let dir = temp_dir("reject");
        assert!(add_in(&dir, "a", "   ").is_err());
        assert!(add_in(&dir, "a", "has space in it").is_err());
        assert!(add_in(&dir, "a", "line\nbreak").is_err());
        assert!(add_in(&dir, "a", &"k".repeat(MAX_KEY_BYTES + 1)).is_err());

        add_in(&dir, "one", "sk-cp-dup-00000000000").unwrap();
        let dup = add_in(&dir, "two", "sk-cp-dup-00000000000").unwrap_err();
        assert!(dup.contains("already added"), "{dup}");
        assert!(add_in(&dir, "ONE", "sk-cp-other-000000000").unwrap_err().contains("name"));

        // Looking a key up gives its plan's name, and nothing for others.
        assert_eq!(plan_name_for_key_in(&dir, " sk-cp-dup-00000000000 ").unwrap().as_deref(), Some("one"));
        assert_eq!(plan_name_for_key_in(&dir, "sk-cp-other-000000000").unwrap(), None);
        assert_eq!(list_in(&dir).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn caps_the_list_and_cleans_names() {
        let dir = temp_dir("cap");
        for i in 0..MAX_ACCOUNTS {
            add_in(&dir, "", &format!("sk-cp-key-{i:012}")).unwrap();
        }
        let full = add_in(&dir, "", "sk-cp-one-too-many-000").unwrap_err();
        assert!(full.contains("at most"), "{full}");

        let dir2 = temp_dir("names");
        let long = add_in(&dir2, &"x".repeat(200), "sk-cp-long-0000000000").unwrap();
        assert_eq!(long.name.chars().count(), MAX_NAME_CHARS);
        let ctl = add_in(&dir2, "a\u{7}b\u{0}c", "sk-cp-ctl-00000000000").unwrap();
        assert_eq!(ctl.name, "abc");
        let dot = add_in(&dir2, "My · Work", "sk-cp-dot-00000000000").unwrap();
        assert_eq!(dot.name, "My - Work");
        // Customize splits row ids on `|`, the tray pin on `::`.
        let split = add_in(&dir2, "a|b::::c:d", "sk-cp-split-000000000").unwrap();
        assert_eq!(split.name, "a-b:c:d");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn an_unreadable_store_is_an_error_not_an_empty_list() {
        let dir = temp_dir("corrupt");
        std::fs::write(dir.join(FILE), "{ not json").unwrap();
        assert!(list_in(&dir).is_err());
        assert!(cards_in(&dir).is_err());
        // Adding must not overwrite a file it could not read.
        assert!(add_in(&dir, "a", "sk-cp-any-00000000000").is_err());
        assert_eq!(std::fs::read_to_string(dir.join(FILE)).unwrap(), "{ not json");
        std::fs::write(dir.join(FILE), r#"{"version":9,"nextOrdinal":2,"accounts":[]}"#).unwrap();
        assert!(list_in(&dir).unwrap_err().contains("unsupported version"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn account_card_ids() {
        assert!(is_account_card("minimax@abc"));
        assert!(!is_account_card("minimax"));
        assert!(!is_account_card("minimaxx@abc"));
        assert!(!is_account_card("claude@abc"));
        assert_eq!(card_id("abc"), "minimax@abc");
    }
}
