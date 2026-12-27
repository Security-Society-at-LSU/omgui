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

    fn valid(value: &str) -> bool {
        let Some((provider, id)) = value.split_once('/') else { return false };
        (1..=128).contains(&provider.len())
            && provider.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            && id.bytes().all(|c| c.is_ascii_digit()) && id.parse::<i64>().is_ok_and(|id| id > 0)
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::valid(value).then(|| Self(value.to_owned()))
    }

    fn validated(self) -> Option<String> { Self::valid(&self.0).then_some(self.0) }
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Limit {
    pub label: String,
    pub window: String,
    pub fraction: Option<f32>,
    pub resets_at: Option<i64>,
    pub reported_at: Option<i64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub stale: bool,
}

fn limit(label: Option<&str>, window: &str, fraction: Option<f64>, reset: &Value, reported_at: Option<i64>) -> Limit {
    let fraction = fraction.map(|n| n as f32).filter(|n| n.is_finite() && *n >= 0.0);
    let label = label.unwrap_or("Limit").replace(" · ", ": ");
    Limit { label, window: window.into(), fraction, resets_at: reset.as_i64(), reported_at, stale: false }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AccountSource { Report, UnlinkedReport, SignedIn, UnlinkedSignIn }

#[derive(Clone, PartialEq)]
struct Email(String);

impl fmt::Debug for Email {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("Email(..)") }
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub label: String,
    #[serde(rename = "status")]
    pub source: AccountSource,
    pub limits: Vec<Limit>,
    pub saved_resets: u64,
    pub usable_resets: u64,
    #[serde(skip)]
    email: Option<Email>,
    #[serde(skip)]
    reset_target: Option<ResetTarget>,
    #[serde(skip)]
    pub reset_reported_at: Option<i64>,
    #[serde(rename = "resetTarget")]
    authorized_target: Option<String>,
    reset_unavailable: Option<&'static str>,
    reset_expires_at: Option<i64>,
}

impl Account {
    pub fn new(source: AccountSource, limits: Vec<Limit>) -> Self {
        Self::identified(source, limits, None, [])
    }

    fn identified<'a>(source: AccountSource, limits: Vec<Limit>, email: Option<&str>, names: impl IntoIterator<Item = &'a str>) -> Self {
        let label = email.map_or_else(|| names.into_iter().find_map(safe_account_name).unwrap_or("Email unavailable").into(), mask_email);
        Self {
            label, source, limits, email: email.map(|s| Email(s.into())),
            saved_resets: 0, usable_resets: 0, reset_target: None, reset_reported_at: None,
            authorized_target: None, reset_unavailable: None, reset_expires_at: None,
        }
    }

    fn from_metadata(id: &str, meta: &Value, source: AccountSource, limits: Vec<Limit>) -> Self {
        let email = ["email", "displayName"].into_iter().find_map(|key| email_in(meta[key].as_str()?));
        let names = ["orgName", "displayName"].into_iter().filter_map(|key| meta[key].as_str()).filter(|name| {
            !["credentialId", "accountId", "orgId", "organizationId", "apiKey", "token", "accessToken", "refreshToken"]
                .iter().filter_map(|key| meta[*key].as_str()).map(str::trim)
                .any(|secret| !secret.is_empty() && name.contains(secret))
        });
        let credential = &meta["credentialId"];
        let reset_target = credential.as_str().filter(|key| !key.is_empty()).map(|key| ResetTarget(format!("{id}/{key}")))
            .or_else(|| credential.as_i64().map(|key| ResetTarget(format!("{id}/{key}"))));
        Self { reset_target, ..Self::identified(source, limits, email, names) }
    }
}

#[derive(Clone, Debug, serde::Serialize)]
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
    pub fn report(mut self, show_summary: bool) -> impl serde::Serialize {
        const RESET_TTL: i64 = 300_000;
        let now = omgui_util_api::time::now_ms();

        #[derive(serde::Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Report {
            generated_at: Option<i64>,
            show_summary: bool,
            providers: Vec<Provider>,
            report_error: Option<String>,
        }

        for account in self.providers.iter_mut().flat_map(|provider| &mut provider.accounts) {
            account.email = None;
            let credential = account.reset_target.take();
            if account.usable_resets == 0 { continue; }
            let expires = account.reset_reported_at.and_then(|at| at.checked_add(RESET_TTL))
                .filter(|&at| self.report_error.is_none() && at > now && at <= now + RESET_TTL + 60_000);
            if expires.is_none() {
                account.reset_unavailable = Some("refresh-required");
            } else if let Some(target) = credential.and_then(ResetTarget::validated) {
                account.authorized_target = Some(target);
                account.reset_expires_at = expires;
            } else {
                account.reset_unavailable = Some("invalid-credential");
            }
        }
        Report {
            generated_at: Some(self.generated_at).filter(|&at| at > 0),
            show_summary,
            providers: self.providers,
            report_error: self.report_error,
        }
    }

    pub fn add(&mut self, id: &str, service: Option<String>, account: Account) {
        if let Some(p) = self.providers.iter_mut().find(|p| p.id == id) {
            return p.accounts.push(account);
        }
        let name = service.filter(|s| display_text(s).is_some()).unwrap_or_else(|| provider_name(id));
        self.providers.push(Provider { id: id.into(), name, accounts: vec![account], capacity: None });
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
        let mut account = Account::from_metadata(id, &report["metadata"], AccountSource::Report, limits);
        account.reset_reported_at = timestamp(report.get("fetchedAt").unwrap_or(&root["generatedAt"]));
        let credits = &report["resetCredits"];
        [account.saved_resets, account.usable_resets] = ["availableCount", "redeemableCount"].map(|key| credits[key].as_u64().unwrap_or(0));
        usage.add(id, None, account);
    }
    for meta in rows(&root["accountsWithoutUsage"]) {
        let id = text(&meta["provider"]).unwrap_or("unknown");
        usage.add(id, None, Account::from_metadata(id, meta, AccountSource::SignedIn, Vec::new()));
    }
    for p in &mut usage.providers {
        p.capacity = rows(&root["capacity"][&p.id]).filter_map(|w| {
            let used = w["usedAccounts"].as_f64()? / w["accounts"].as_f64().filter(|n| *n > 0.0)?;
            let meter = text(&w["meter"]).map_or_else(String::new, |m| format!(" {m}"));
            let window = text(&w["window"]).unwrap_or("");
            Some(format!("{window}{meter} {:.0}% used", used * 100.0))
        }).reduce(|summary, part| summary + ", " + &part);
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

fn safe_account_name(value: &str) -> Option<&str> {
    let name = display_text(value).filter(|name| name.chars().count() <= 64)?;
    let mut has_word = false;
    let mut after_account = false;
    for word in name.split_whitespace().filter(|w| !matches!(*w, "&" | "and")) {
        if !after_account && word.len() <= 4 && word.bytes().all(|b| b.is_ascii_digit()) { continue; }
        let letter = |c: char| c.is_alphabetic() || matches!(c, '\'' | '’' | '.');
        if word.chars().count() > 24 || !word.chars().all(letter) { return None; }
        after_account = word.trim_end_matches('.').eq_ignore_ascii_case("account");
        has_word |= !after_account && word.chars().any(char::is_alphabetic);
    }
    has_word.then_some(name)
}

fn only<T>(mut values: impl Iterator<Item = T>) -> Option<T> {
    values.next().filter(|_| values.next().is_none())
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
    fn initial(value: &str, separator: char) -> &str {
        let part = value.split(separator).next().unwrap_or_default();
        part.graphemes(true).next().filter(|s| s.len() < part.len() && s.starts_with(char::is_alphanumeric)).unwrap_or("")
    }
    let (local, domain) = email.split_once('@').expect("validated mailbox");
    let suffix = domain.rsplit_once('.')
        .filter(|(_, tld)| tld.len() <= 24 && tld.chars().all(char::is_alphabetic))
        .map_or("", |(prefix, _)| &domain[prefix.len()..]);
    format!("{}•••@{}•••{suffix}", initial(local, '+'), initial(domain, '.'))
}

fn used_fraction(amount: &Value) -> Option<f64> {
    let limit = amount["limit"].as_f64().filter(|n| *n > 0.0)
        .or_else(|| (amount["unit"] == "percent").then_some(100.0));
    amount["usedFraction"].as_f64().or_else(|| Some(amount["used"].as_f64()? / limit?))
        .or_else(|| amount["remainingFraction"].as_f64().filter(|n| (0.0..=1.0).contains(n)).map(|n| 1.0 - n))
}

fn provider_name(id: &str) -> String {
    if id == "openai" { return "OpenAI".into(); }
    if id == "openai-codex" { return "OpenAI Codex".into(); }
    let mut chars = id.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

async fn omp(program: &Path, args: &[String], failure: &str) -> Result<String, String> {
    let command = omgui_exec::exec::command(program, args, &[], None);
    let command = omgui_exec::exec::track_job(command, format!("OMP {} {}", args[0], args[1])).map_err(|_| failure)?;
    tokio::time::timeout(Duration::from_secs(30), omgui_exec::exec::run_checked(command))
        .await.ok().and_then(Result::ok).ok_or_else(|| failure.to_owned())
}

pub async fn fetch_live(program: &Path) -> Result<Usage, String> {
    parse(&omp(program, &["usage".into(), "--json".into()], "Could not read usage from omp.").await?)
}

pub async fn redeem_reset(program: &Path, target: &ResetTarget) -> Result<(), String> {
    omp(program, &["usage".into(), "reset".into(), target.0.clone()], "Could not use a reset.").await.map(drop)
}
