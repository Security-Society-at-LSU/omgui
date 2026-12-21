use crate::service::SubscriptionAccount;

use super::{Account, AccountSource, Usage, account_identity, display_text, email_in, provider_entry};

pub fn merge(usage: &mut Usage, mut accounts: Vec<SubscriptionAccount>) {
    use AccountSource::*;
    for provider in &mut usage.providers {
        if provider.id.starts_with("native:") || !accounts.iter().any(|a| a.provider == provider.id) { continue; }
        for row in &mut provider.accounts {
            let mut linked = false;
            if let Some(target) = &row.reset_target {
                accounts.retain(|a| {
                    if a.provider != provider.id || !a.credential_id.is_some_and(|id| target.matches(&provider.id, id)) { return true; }
                    linked = true;
                    if row.email.is_none() && let Some(email) = a.account.as_deref().and_then(email_in) {
                        (row.label, row.email) = account_identity(Some(email), []);
                    }
                    false
                });
            }
            row.source = match (row.source, linked) {
                (Report | UnlinkedReport, true) => Report,
                (Report | UnlinkedReport, false) => UnlinkedReport,
                (_, true) => SignedIn,
                (_, false) => UnlinkedSignIn,
            };
        }
        for i in 0..provider.accounts.len() {
            let row = &provider.accounts[i];
            if row.source != UnlinkedSignIn || row.reset_target.is_some() { continue; }
            let Some(email) = &row.email else { continue };
            if provider.accounts.iter().filter(|r| r.email == row.email).count() != 1 { continue; }
            let mut matches = accounts.iter().enumerate().filter(|(_, a)| a.provider == provider.id && a.account.as_deref().map(str::trim) == Some(email.0.as_str()));
            if let (Some((j, _)), None) = (matches.next(), matches.next()) {
                accounts.remove(j);
                provider.accounts[i].source = SignedIn;
            }
        }
    }

    for SubscriptionAccount { provider, service, account, .. } in accounts {
        let id = display_text(&provider).filter(|&id| id == provider).unwrap_or("unknown");
        let account = account.as_deref();
        let identity = account_identity(account.and_then(email_in), account);
        provider_entry(&mut usage.providers, id, Some(service)).accounts.push(Account::identified(SignedIn, Vec::new(), identity));
    }
}

#[cfg(test)]
mod tests;
