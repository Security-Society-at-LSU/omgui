use crate::digest::digest_of;
use crate::sessions::is_excluded;
use omgui_core_api::projects::ProjectSessions;
use crate::settings::FileSettingsStore;
use crate::model::{DigestContent, DigestState};
use omgui_util_api::error::{Error, Result};
use std::collections::BTreeMap;
use std::fmt::Write as _;

const RELEVANCE: f64 = 0.7;
const HALF_LIFE_MS: f64 = 7.0 * 24.0 * 3600.0 * 1000.0;
const CONTEXT_BUDGET: usize = 4_000;

pub(crate) struct Candidate {
    pub session: String,
    pub title: Option<String>,
    pub digest: DigestContent,
    pub state: DigestState,
    pub last_active: i64,
}

impl Candidate {
    fn fields(&self) -> impl Iterator<Item = &str> {
        let d = &self.digest;
        let files = d.files.iter().flat_map(|f| [f.path.as_str(), f.note.as_str()]);
        let lists = d.decisions.iter().chain(&d.open_items).map(String::as_str);
        self.title.as_deref().into_iter().chain([d.summary.as_str()]).chain(lists).chain(files)
    }

    fn section(&self) -> String {
        let d = &self.digest;
        let title = self.title.as_deref().unwrap_or("Untitled session");
        let mut out = format!("\n### {title} (session `{}`)\n\n", self.session);
        if self.state == DigestState::Stale {
            out.push_str("_This digest may be out of date._\n\n");
        }
        let _ = writeln!(out, "{}", d.summary.trim());
        let files: Vec<String> = d.files.iter().map(|f| if f.note.is_empty() { format!("`{}`", f.path) } else { format!("`{}`: {}", f.path, f.note) }).collect();
        for (heading, items) in [("Decisions", &d.decisions), ("Files", &files), ("Open items", &d.open_items)] {
            if !items.is_empty() {
                let _ = write!(out, "\n{heading}:\n");
            }
            for item in items {
                let _ = writeln!(out, "- {item}");
            }
        }
        if !d.pointers.is_empty() {
            let ids: Vec<String> = d.pointers.iter().map(ToString::to_string).collect();
            let _ = write!(out, "\nTurns: {}\n", ids.join(", "));
        }
        out
    }
}

fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    const STOP: &[&str] = &[
        "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "in", "into", "is", "it", "of", "on", "or", "that",
        "the", "this", "to", "was", "were", "with",
    ];
    let words = text.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().nth(1).is_some());
    words.map(str::to_lowercase).filter(|w| !STOP.contains(&w.as_str()))
}

fn bm25(ranked: &mut [(f64, &Candidate)], query: &str) -> f64 {
    const K1: f64 = 1.2;
    const B: f64 = 0.75;
    let mut terms: BTreeMap<_, Vec<(usize, usize)>> = words(query).map(|word| (word, Vec::new())).collect();
    if terms.is_empty() || ranked.is_empty() { return 1.0; }
    let mut lengths = vec![0usize; ranked.len()];
    for (i, (_, candidate)) in ranked.iter().enumerate() {
        for word in candidate.fields().flat_map(words) {
            lengths[i] += 1;
            let Some(hits) = terms.get_mut(&word) else { continue };
            match hits.last_mut() {
                Some((doc, count)) if *doc == i => *count += 1,
                _ => hits.push((i, 1)),
            }
        }
    }
    let n = ranked.len() as f64;
    let avg = (lengths.iter().sum::<usize>() as f64 / n).max(1.0);
    for hits in terms.into_values() {
        let df = hits.len() as f64;
        let idf = (1.0 + (n - df + 0.5) / (df + 0.5)).ln();
        for (i, tf) in hits {
            let tf = tf as f64;
            ranked[i].0 += idf * tf * (K1 + 1.0) / (tf + K1 * (1.0 - B + B * lengths[i] as f64 / avg));
        }
    }
    ranked.iter().map(|(score, _)| *score).reduce(f64::max).filter(|&best| best > 0.0).unwrap_or(1.0)
}

pub(crate) fn rank_and_pack<'a>(candidates: &'a [Candidate], query: &str, now: i64, mut budget: usize) -> impl Iterator<Item = (&'a str, String)> {
    let mut ranked: Vec<_> = candidates.iter().map(|c| (0.0, c)).collect();
    let best = bm25(&mut ranked, query);
    for (score, c) in &mut ranked {
        let recency = 0.5f64.powf(now.saturating_sub(c.last_active).max(0) as f64 / HALF_LIFE_MS);
        *score = RELEVANCE * (*score / best) + (1.0 - RELEVANCE) * recency;
    }
    ranked.sort_unstable_by(|(sa, a), (sb, b)| sb.total_cmp(sa).then(b.last_active.cmp(&a.last_active)).then_with(|| a.session.cmp(&b.session)));
    ranked.into_iter().filter_map(move |(_, c)| {
        if budget == 0 { return None; }
        let section = c.section();
        budget = budget.checked_sub(section.len().div_ceil(4))?;
        Some((c.session.as_str(), section))
    })
}

pub fn project_context(sessions: &dyn ProjectSessions, store: &FileSettingsStore, project: &str, session: Option<&str>, query: &str) -> Result<Option<String>> {
    let settings = store.load(project)?;
    let mut out = format!("# Project context: {project}\n");
    let title_len = out.len();
    let instructions = settings.instructions.trim();
    if !instructions.is_empty() {
        let _ = write!(out, "\n## Shared instructions\n\n{instructions}\n");
    }
    let warn = |error: &Error| tracing::warn!(project, %error, "leaving unreadable notes out of the project context");
    if settings.notes_in_context && let Ok(notes) = store.note_snapshot(project).inspect_err(warn)
        && let Ok(text) = notes.text().inspect_err(warn)
        && !text.trim().is_empty() && store.load(project)?.notes_in_context
    {
        let _ = write!(out, "\n## Project notes\n\nThe user's own notes for this project.\n\n{}\n", text.trim());
    }
    if !settings.pinned.is_empty() {
        out.push_str("\n## Pinned files\n\n");
    }
    for file in &settings.pinned {
        let note = file.note.as_deref().map(str::trim).filter(|n| !n.is_empty()).map(|n| format!(": {n}"));
        let _ = writeln!(out, "- `{}`{}", file.path, note.unwrap_or_default());
    }
    let header_len = out.len();
    let budget = CONTEXT_BUDGET.saturating_sub((header_len + DIGEST_HEADER.len()).div_ceil(4));
    let mut candidates = Vec::new();
    sessions.visit_project(project, &mut |info, dom| {
        if budget > 0 && session != Some(&info.id) && !is_excluded(dom) && let Some((digest, state)) = digest_of(dom) {
            candidates.push(Candidate { session: info.id.clone(), title: omgui_core_api::session::title(dom), digest, state, last_active: info.last_active });
        }
    })?;
    for (_, section) in rank_and_pack(&candidates, query, omgui_util_api::time::now_ms(), budget) {
        if out.len() == header_len { out.push_str(DIGEST_HEADER); }
        out.push_str(&section);
    }
    Ok((out.len() > title_len).then_some(out))
}

const DIGEST_HEADER: &str = "\n## Other sessions in this project\n\nDigests of other sessions. Call `project_search` to search \
    them, and `project_read` with a session id (and a node id from the turns listed) to read the full record.\n";
