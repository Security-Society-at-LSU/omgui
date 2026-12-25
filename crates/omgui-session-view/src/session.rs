use omgui_core_api::schema::{ElementKind, attr};
use omgui_core_api::{Dom, Op, Patch};
use omgui_core_api::NodeId;

use omgui_core_api::session::{explicit_title, prompt_line};
const UNTITLED: &str = "New session";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub project: Option<String>,
    pub node: String,
    pub waiting: bool,
    pub updated: i64,
}

impl SessionSummary {
    pub fn from_dom(dom: &Dom) -> Option<Self> {
        Self::project(dom).map(|(summary, _)| summary)
    }

    pub fn project(dom: &Dom) -> Option<(Self, TitleSource)> {
        let root = dom.root().filter(|n| n.kind == ElementKind::Session)?;
        let id = root.str_attr(attr::ID)?.to_owned();
        let node = root.str_attr(attr::NODE)?.to_owned();
        let waiting = dom.waiting_decisions().len() != 0;
        let mut first = None;
        let updated = dom.iter().filter_map(|entry| {
            if entry.is_user_message() {
                first.get_or_insert(entry);
                Some(entry.created)
            } else if entry.kind == ElementKind::Turn {
                entry.int_attr(attr::ENDED)
            } else { None }
        }).fold(root.int_attr(attr::CREATED).unwrap_or(0), i64::max);
        let name = explicit_title(dom);
        let title = name.map_or_else(|| prompt_title(first), str::to_owned);
        let source = TitleSource { prompt: first.map(|e| e.id), named: name.is_some() };
        Some((Self { id, title, project: root.str_attr(attr::PROJECT).map(str::to_owned), node, waiting, updated }, source))
    }
}

#[derive(Default)]
pub struct TitleSource {
    prompt: Option<NodeId>,
    named: bool,
}

impl TitleSource {
    pub fn refresh(&mut self, dom: &Dom, title: &mut String) {
        if let Some(name) = explicit_title(dom) {
            if name != title.as_str() { name.clone_into(title); }
            self.named = true;
        } else if self.named {
            *title = prompt_title(self.prompt.and_then(|id| dom.get(id)));
            self.named = false;
        }
    }
}

fn prompt_title(first: Option<&omgui_core_api::Node>) -> String {
    first.and_then(|prompt| prompt_line(&prompt.text)).unwrap_or_else(|| UNTITLED.to_owned())
}

pub fn is_summary_neutral_progress(patch: &Patch) -> bool {
    matches!(&patch.op, Op::Set { name, .. } if matches!(name.as_str(),
        attr::MODEL | attr::CONTEXT_TOKENS | attr::CONTEXT_WINDOW | attr::CURRENT_TOOL |
        attr::RUN_DETAILS | attr::INPUT_TOKENS | attr::OUTPUT_TOKENS | attr::CACHE_READ_TOKENS |
        attr::CACHE_WRITE_TOKENS | attr::TOTAL_TOKENS | attr::COST | attr::DURATION_MS))
}
