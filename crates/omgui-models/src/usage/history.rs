use std::collections::BTreeMap;
use std::path::Path;

use super::{Account, AccountSource, Usage, decode, email_in, limit, omp, text, timestamp, valid_fraction};

pub async fn fetch_history(program: &Path) -> Result<Usage, String> {
    let args = ["usage", "--history", "--days", "1", "--json"].map(str::to_owned);
    let root = decode(&omp(program, &args, "Could not read recorded usage from omp.").await?)?;
    let entries = root["entries"].as_array().ok_or("omp did not return usage history.")?;
    let mut accounts = BTreeMap::<_, BTreeMap<_, _>>::new();
    for entry in entries {
        let (Some(provider), Some(account), Some(id), Some(at)) = (
            text(&entry["provider"]), entry["accountKey"].as_str(), entry["limitId"].as_str(), timestamp(&entry["recordedAt"]),
        ) else { continue };
        let row = accounts.entry((provider, account)).or_default().entry(id).or_insert((at, entry));
        if at >= row.0 { *row = (at, entry); }
    }
    let mut report = Usage::default();
    for ((provider, _account), windows) in accounts {
        let email = windows.values().filter_map(|(at, entry)| Some((*at, email_in(entry["email"].as_str()?)?)))
            .max_by_key(|(at, _)| *at).map(|(_, email)| email);
        let limits = windows.into_iter().map(|(id, (at, entry))| {
            report.generated_at = report.generated_at.max(at);
            let window = text(&entry["windowLabel"]).unwrap_or_default();
            let window = match window.to_ascii_lowercase().as_str() {
                "" => id.rsplit(':').next().filter(|s| matches!(*s, "5h" | "7d")).unwrap_or_default(),
                "5h" | "5 hour" | "5 hours" => "5h",
                "7d" | "7 day" | "7 days" => "7d",
                _ => window,
            };
            limit(text(&entry["label"]), window, entry["usedFraction"].as_f64().and_then(valid_fraction), &entry["resetsAt"], Some(at))
        }).collect();
        report.add(provider, None, Account::identified(AccountSource::Report, limits, email, []));
    }
    Ok(report)
}
