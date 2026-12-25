pub(super) fn check_delegation_limits(
    ancestors: &[impl AsRef<str>], child: &str, live_siblings: usize, live_total: usize,
    max_depth: usize, max_children: usize, max_live: usize,
) -> Result<(), &'static str> {
    match ancestors {
        [] => Err("parent_not_active"),
        _ if ancestors.iter().any(|id| id.as_ref() == child) => Err("ancestor_loop"),
        _ if ancestors.len() > max_depth => Err("depth_exceeded"),
        _ if live_siblings >= max_children || live_total >= max_live => Err("too_many_children"),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests;
