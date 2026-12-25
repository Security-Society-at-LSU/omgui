use omgui_util_api::error::{Errc, Result, err, fail};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AccessLevel {
    ReadOnly,
    Ask,
    Edits,
    Full,
}

impl AccessLevel {
    pub const ALL: [Self; 4] = [Self::ReadOnly, Self::Ask, Self::Edits, Self::Full];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::Ask => "ask",
            Self::Edits => "edits",
            Self::Full => "full",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        let value = if value == "plan" { Self::ReadOnly.as_str() } else { value };
        Self::ALL.into_iter().find(|level| level.as_str() == value)
            .ok_or_else(|| err(Errc::InvalidArgument, "unknown_access_level"))
    }

    pub fn for_child(self, requested: Option<Self>, supported: &[Self]) -> Result<Self> {
        match requested {
            Some(level) if level > self => return fail(Errc::InvalidArgument, "access_escalation_denied"),
            Some(level) => supported.contains(&level).then_some(level),
            None => supported.iter().copied().filter(|level| *level <= self).max(),
        }
        .ok_or_else(|| err(Errc::Unsupported, "target_access_unsupported"))
    }

    pub fn can_cancel(self, subtree: impl IntoIterator<Item = Self>) -> bool {
        subtree.into_iter().all(|level| level <= self)
    }
}

#[cfg(test)]
mod tests;
