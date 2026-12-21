use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::sync::Arc;

use crate::{USER, board::{Event, Unread}};

use super::{ root_of, runner, Runtime};

#[derive(Default)]
pub(super) struct Queue {
    pending: BTreeMap<String, Pending>,
    steering: std::collections::HashMap<String, Pending>,
}

struct Pending { root: String, pings: Vec<Arc<String>>, urgent: bool, capacity_blocked: bool }

pub(crate) fn event(app: &mut Runtime, event: Event) {
    let (root, author, channel, mentions, post, reply, direct) = match event {
        Event::Posted { root, post, channel, author, mentions } if !mentions.is_empty() => (root, author, channel, mentions, Some(post), None, Vec::new()),
        Event::Replied { root, post, reply, channel, author, post_author, mentions } => (root, author, channel, mentions, Some(post), Some(reply), vec![post_author]),
        Event::Channel { root, name, by, added } => (root, by, name, Vec::new(), None, None, added),
        _ => return,
    };
    let Ok(board) = app.services.boards.load(&root) else { return };
    let mut seen = HashSet::new();
    let channel_add = post.is_none().then_some(channel.as_str());
    let targets: Vec<_> = direct.iter().map(String::as_str).chain(mentions.iter().filter_map(|label| board.by_label(label).map(|member| member.id.as_str())))
        .filter(|&id| id != USER && id != author && board.can_see(id, &channel) && seen.insert(id)
            && !runner::suppress_ping(app, id, channel_add)).collect();
    if targets.is_empty() { return; }
    let label = board.label(&author);
    let notice = if let Some(post) = post {
        let Some(thread) = board.post(&post) else { return };
        if let Some(reply) = reply {
            format!("{channel} {post}/{reply} @{} replied: {}", label, thread.title)
        } else {
            format!("{channel} {post} @{} mentioned you: {}", label, thread.title)
        }
    } else { format!("@{label} added you to {channel}.") };
    let notice = Arc::new(notice);
    let queue = &mut app.state.pings.pending;
    for &id in &targets {
        let pending = queue.entry(id.to_owned()).or_insert_with(|| Pending { root: root.clone(), pings: Vec::new(), urgent: false, capacity_blocked: false });
        if pending.root != root {
            pending.root.clone_from(&root);
            pending.capacity_blocked = false;
            pending.urgent = false;
            pending.pings.clear();
        }
        pending.pings.push(Arc::clone(&notice));
        pending.urgent |= channel_add.is_none();
    }
    for id in targets { release(app, id); }
}

pub(super) fn discard(app: &mut Runtime, member: &str) { app.state.pings.pending.remove(member); }

pub(super) fn release(app: &mut Runtime, member: &str) {
    let queue = &app.state.pings;
    let Some(pending) = queue.pending.get(member) else { return };
    if queue.steering.contains_key(member) { return; }
    if runner::suppress_ping(app, member, None) || root_of(app, member).as_deref() != Some(pending.root.as_str()) {
        discard(app, member);
        return;
    }
    let steer = member == pending.root && pending.urgent;
    let text = pending.prompt();
    let context = if root_of(app, member).as_deref() == Some(member) { None } else { context(app, member) };
    if !app.notice(member, text, context, Some("ping"), steer) {
        app.state.pings.pending.get_mut(member).unwrap().capacity_blocked = true;
        return;
    }
    let queue = &mut app.state.pings;
    let (key, pending) = queue.pending.remove_entry(member).unwrap();
    queue.steering.insert(key, pending);
}

pub(super) fn delivered(app: &mut Runtime, id: &str, rejected: bool) {
    let queue = &mut app.state.pings;
    if let Some(pending) = queue.steering.remove(id) && rejected { queue.requeue_rejected(id, pending); }
    release(app, id)
}

impl Pending {
    fn prompt(&self) -> String {
        let mut text = String::from("Jam board pings:");
        for ping in &self.pings { let _ = write!(text, "\n- {ping}"); }
        text
    }
}

impl Queue {
    fn requeue_rejected(&mut self, member: &str, mut rejected: Pending) {
        if let Some(newer) = self.pending.get_mut(member) {
            if newer.root == rejected.root {
                rejected.pings.append(&mut newer.pings);
                newer.pings = rejected.pings;
            }
        } else {
            rejected.urgent = false;
            rejected.capacity_blocked = false;
            self.pending.insert(member.to_owned(), rejected);
        }
    }
}

pub(crate) fn release_blocked(app: &mut Runtime, skip: &str) {
    let blocked: Vec<_> = app.state.pings.pending.iter().filter(|(member, pending)| pending.capacity_blocked && member.as_str() != skip)
        .map(|(member, _)| member.clone()).collect();
    for id in blocked { release(app, &id); }
}

pub(super) fn context(app: &mut Runtime, member: &str) -> Option<String> {
    let root = root_of(app, member)?;
    super::board::join(app, &root, member).ok()?;
    let board = app.services.boards.load(&root).ok()?;
    let effective = runner::effective_settings(app, &root, &board).ok()?;
    let unread = board.unread(member);
    let mut text = String::new();
    digest(&mut text, &unread, effective.jam.digest_items);
    (!text.is_empty()).then_some(text)
}

pub(super) fn digest(text: &mut String, unread: &[Unread], max_items: usize) {
    if unread.is_empty() { return; }
    let _ = write!(text, "Board: {} unread", unread.len());
    for item in unread.iter().take(max_items) {
        let _ = write!(text, "\n- {} {}", item.channel, item.post);
        if let Some(reply) = &item.reply { let _ = write!(text, "/{reply}"); }
        let _ = write!(text, " @{}: {}", item.author, item.title);
        if item.mentions_me { text.push_str(" [mentions you]"); }
    }
    if unread.len() > max_items { let _ = write!(text, "\n+{} more", unread.len() - max_items); }
}

#[cfg(test)]
mod tests;
