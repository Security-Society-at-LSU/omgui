mod history;
mod inventory;

use std::{fmt, path::Path, time::Duration};

use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;

pub use history::fetch_history;
pub use inventory::merge;

#[derive(Clone, PartialEq)]
pub struct ResetTarget(String);

impl fmt::Debug for ResetTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("ResetTarget(..)") }
}

impl ResetTarget {
    fn matches(&self, provider: &str, credential_id: i64) -> bool {
        self.0.rsplit_once('/').is_some_and(|(source, id)| source == provider && id.parse::<i64>() == Ok(credential_id))
    }

    fn from_credential(provider: &str, credential: &Value) -> Option<Self> {
        match credential.as_str() {
            Some(id) => (!id.is_empty()).then(|| Self(format!("{provider}/{id}"))),
            None => credential.as_i64().map(|id| Self(format!("{provider}/{id}"))),
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        let (provider, id) = value.split_once('/')?;
        (!provider.is_empty() && provider.len() <= 128
            && provider.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            && id.bytes().all(|c| c.is_ascii_digit()) && id.parse::<i64>().is_ok_and(|id| id > 0))
            .then(|| Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str { &self.0 }
}

#[derive(Clone, Debug)]
pub struct Limit {
    pub label: String,
    pub window: String,
    pub fraction: Option<f32>,
    pub resets_at: Option<i64>,
    pub reported_at: Option<i64>,
    pub stale: bool,
}

fn limit(label: Option<&str>, window: &str, fraction: Option<f32>, reset: &Value, reported_at: Option<i64>) -> Limit {
    Limit { label: label.unwrap_or("Limit").into(), window: window.into(), fraction, resets_at: reset.as_i64(), reported_at, stale: false }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountSource { Report, UnlinkedReport, SignedIn, UnlinkedSignIn }

#[derive(Clone, PartialEq)]
struct Email(String);

impl fmt::Debug for Email {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("Email(..)") }
}

#[derive(Clone, Debug)]
pub struct Account {
    pub label: String,
    email: Option<Email>,
    pub source: AccountSource,
    pub reset_target: Option<ResetTarget>,
    pub reset_reported_at: Option<i64>,
    pub limits: Vec<Limit>,
    pub resets: (u64, u64),
}

impl Account {
    pub fn new(source: AccountSource, limits: Vec<Limit>) -> Self {
        Self::identified(source, limits, None, [])
    }

    fn identified<'a>(source: AccountSource, limits: Vec<Limit>, email: Option<&str>, names: impl IntoIterator<Item = &'a str>) -> Self {
        let label = email.map(mask_email).unwrap_or_else(|| names.into_iter().find_map(safe_account_name).unwrap_or("Email unavailable").into());
        Self { label, email: email.map(|s| Email(s.into())), source, reset_target: None, reset_reported_at: None, limits, resets: (0, 0) }
    }
}

#[derive(Clone, Debug)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub accounts: Vec<Account>,
    pub capacity: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Usage {
    pub generated_at: i64,
    pub providers: Vec<Provider>,
    pub report_error: Option<String>,
}

impl Usage {
    fn add(&mut self, id: &str, service: Option<String>, account: Account) {
        if let Some(p) = self.providers.iter_mut().find(|p| p.id == id) {
            p.accounts.push(account);
        } else {
            let name = service.filter(|s| display_text(s).is_some()).unwrap_or_else(|| provider_name(id));
            self.providers.push(Provider { id: id.into(), name, accounts: vec![account], capacity: None });
        }
    }
}

pub fn parse(json: &str) -> Result<Usage, String> {
    let root = decode(json)?;
    if !root["reports"].is_array() && !root["accountsWithoutUsage"].is_array() {
        return Err("omp did not return a usage report.".to_owned());
    }
    let mut usage = Usage { generated_at: root["generatedAt"].as_i64().unwrap_or_default(), ..Usage::default() };
    for report in rows(&root["reports"]) {
        let id = text(&report["provider"]).unwrap_or("unknown");
        let reported_at = timestamp(&report["fetchedAt"]);
        let limits = rows(&report["limits"]).map(|l| {
            let window = text(&l["window"]["id"]);
            limit(text(&l["label"]).or(window), window.unwrap_or_default(), used_fraction(&l["amount"]), &l["window"]["resetsAt"], reported_at)
        }).collect();
        let mut account = report_account(id, &report["metadata"], AccountSource::Report, limits);
        account.reset_reported_at = timestamp(report.get("fetchedAt").unwrap_or(&root["generatedAt"]));
        let credits = &report["resetCredits"];
        account.resets = (credits["availableCount"].as_u64().unwrap_or(0), credits["redeemableCount"].as_u64().unwrap_or(0));
        usage.add(id, None, account);
    }
    for meta in rows(&root["accountsWithoutUsage"]) {
        let id = text(&meta["provider"]).unwrap_or("unknown");
        usage.add(id, None, report_account(id, meta, AccountSource::SignedIn, Vec::new()));
    }
    for p in &mut usage.providers {
        let parts: Vec<String> = rows(&root["capacity"][&p.id]).filter_map(|w| {
            let accounts = w["accounts"].as_f64().filter(|n| *n > 0.0)?;
            let used = w["usedAccounts"].as_f64()? / accounts;
            let meter = text(&w["meter"]).map(|m| format!(" {m}")).unwrap_or_default();
            let window = text(&w["window"]).unwrap_or("");
            Some(format!("{window}{meter} {:.0}% used", used * 100.0))
        }).collect();
        p.capacity = (!parts.is_empty()).then(|| parts.join(" · "));
    }
    Ok(usage)
}

fn decode(json: &str) -> Result<Value, String> {
    serde_json::from_str(json).map_err(|error| format!("omp usage printed invalid JSON at line {}, column {}.", error.line(), error.column()))
}

fn rows(v: &Value) -> impl Iterator<Item = &Value> { v.as_array().into_iter().flatten() }
fn timestamp(v: &Value) -> Option<i64> { v.as_i64().filter(|&at| at > 0) }
fn text(v: &Value) -> Option<&str> { display_text(v.as_str()?) }

fn display_text(value: &str) -> Option<&str> {
    Some(value.trim()).filter(|text| !text.is_empty() && !text.contains('@') && !text.chars().any(char::is_control))
}

fn report_account(id: &str, meta: &Value, source: AccountSource, limits: Vec<Limit>) -> Account {
    let display = meta["displayName"].as_str();
    let email = meta["email"].as_str().and_then(email_in).or_else(|| display.and_then(email_in));
    let names = [meta["orgName"].as_str(), display].into_iter().flatten().filter(|name| {
        !["credentialId", "accountId", "orgId", "organizationId", "apiKey", "token", "accessToken", "refreshToken"]
            .iter().filter_map(|key| meta[*key].as_str()).map(str::trim)
            .any(|secret| !secret.is_empty() && name.contains(secret))
    });
    Account { reset_target: ResetTarget::from_credential(id, &meta["credentialId"]), ..Account::identified(source, limits, email, names) }
}

fn safe_account_name(value: &str) -> Option<&str> {
    let name = display_text(value)?;
    let mut has_word = false;
    let mut after_account = false;
    if name.chars().count() > 64 { return None; }
    for word in name.split_whitespace() {
        if matches!(word, "&" | "and") { continue; }
        if word.bytes().all(|b| b.is_ascii_digit()) {
            if after_account || word.len() > 4 { return None; }
            continue;
        }
        if word.chars().count() > 24 || !word.chars().all(|c| c.is_alphabetic() || matches!(c, '\'' | '’' | '.')) {
            return None;
        }
        after_account = word.trim_end_matches('.').eq_ignore_ascii_case("account");
        has_word |= !after_account && word.chars().any(char::is_alphabetic);
    }
    has_word.then_some(name)
}

fn only<T>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let first = values.next()?;
    values.next().is_none().then_some(first)
}

fn email_in(value: &str) -> Option<&str> {
    let address_char = |c: char| c.is_ascii_alphanumeric() || (!c.is_ascii() && !c.is_whitespace() && !c.is_control());
    let parts = value.split(|c: char| c.is_whitespace() || "<>()[]\",;:=·—–|，；".contains(c));
    only(parts.map(|part| part.trim_end_matches('.')).filter(|part| {
        let Some((local, domain)) = part.split_once('@') else { return false };
        !local.is_empty() && local.chars().all(|c| address_char(c) || ".!#$%&'*+-/=?^_`{}~".contains(c))
            && domain.split('.').all(|word| !word.is_empty() && word.chars().all(|c| c == '-' || address_char(c)))
    }))
}

fn mask_email(email: &str) -> String {
    fn initial(part: &str) -> &str {
        part.graphemes(true).next().filter(|s| s.len() < part.len() && s.starts_with(char::is_alphanumeric)).unwrap_or("")
    }
    let (local, domain) = email.split_once('@').expect("validated mailbox");
    let suffix = domain.rsplit_once('.')
        .filter(|(_, tld)| tld.len() <= 24 && tld.chars().all(char::is_alphabetic))
        .map_or("", |(prefix, _)| &domain[prefix.len()..]);
    let base = local.split('+').next().unwrap_or_default();
    let first_domain_label = domain.split('.').next().unwrap_or_default();
    format!("{}•••@{}•••{suffix}", initial(base), initial(first_domain_label))
}

fn valid_fraction(value: f64) -> Option<f32> {
    let fraction = value as f32;
    (fraction.is_finite() && fraction >= 0.0).then_some(fraction)
}

fn used_fraction(amount: &Value) -> Option<f32> {
    let limit = amount["limit"].as_f64().filter(|n| *n > 0.0)
        .or_else(|| (amount["unit"] == "percent").then_some(100.0));
    let used = amount["usedFraction"].as_f64().or_else(|| Some(amount["used"].as_f64()? / limit?));
    let remaining = amount["remainingFraction"].as_f64().filter(|n| (0.0..=1.0).contains(n));
    valid_fraction(used.or_else(|| remaining.map(|n| 1.0 - n))?)
}

fn provider_name(id: &str) -> String {
    if id == "openai" { return "OpenAI".into(); }
    if id == "openai-codex" { return "OpenAI Codex".into(); }
    let mut chars = id.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

async fn omp(program: &Path, args: &[String], failure: &str) -> Result<String, String> {
    let command = omgui_exec::exec::command(program, args, &[], None);
    let command = omgui_exec::exec::track_job(command, format!("OMP {} {}", args[0], args[1])).map_err(|_| failure.to_owned())?;
    tokio::time::timeout(Duration::from_secs(30), omgui_exec::exec::run_checked(command))
        .await.map_err(|_| failure.to_owned())?.map_err(|_| failure.to_owned())
}

pub async fn fetch_live(program: &Path) -> Result<Usage, String> {
    parse(&omp(program, &["usage".into(), "--json".into()], "Could not read usage from omp.").await?)
}

pub async fn redeem_reset(program: &Path, target: &ResetTarget) -> Result<(), String> {
    omp(program, &["usage".into(), "reset".into(), target.0.clone()], "Could not use a reset.").await.map(drop)
}
