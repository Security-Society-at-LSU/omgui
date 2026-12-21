pub(super) fn check_delegation_limits(
    ancestors: &[impl AsRef<str>], child: &str, live_siblings: usize, live_total: usize,
    max_depth: usize, max_children: usize, max_live: usize,
) -> Result<(), &'static str> {
    let reason = if ancestors.is_empty() {
        "parent_not_active"
    } else if ancestors.iter().any(|id| id.as_ref() == child) {
        "ancestor_loop"
    } else if ancestors.len() > max_depth {
        "depth_exceeded"
    } else if live_siblings >= max_children || live_total >= max_live {
        "too_many_children"
    } else {
        return Ok(());
    };
    Err(reason)
}

#[cfg(test)]
mod tests;
