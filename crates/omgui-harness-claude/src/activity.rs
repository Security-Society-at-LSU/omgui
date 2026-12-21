use omgui_core_api::NodeId;
use std::time::Duration;
use tokio::time::Instant;

const STALL_LIMIT: Duration = Duration::from_secs(5 * 60);
const RETRY_LIMIT: Duration = Duration::from_secs(2 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Failure {
    Stalled,
    RetryExpired,
}

impl Failure {
    pub fn notice(self) -> &'static str {
        match self {
            Self::Stalled => "Claude sent no foreground progress for 5 minutes",
            Self::RetryExpired => "Claude API retry time budget exhausted",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Deadline {
    pub turn: NodeId,
    pub at: Instant,
    pub failure: Failure,
}

#[derive(Default)]
pub(super) struct Activity {
    stall: Option<(NodeId, Instant)>,
    retry: Option<(NodeId, Instant)>,
}

impl Activity {
    pub fn observe(&mut self, turn: Option<NodeId>, retry: Option<NodeId>, progress: bool) -> Option<Deadline> {
        let Some(turn) = turn else {
            *self = Self::default();
            return None;
        };
        let now = Instant::now();
        let stall = match self.stall {
            Some((old, at)) if old == turn => if progress { now + STALL_LIMIT } else { at },
            _ => {
                self.retry = None;
                now + STALL_LIMIT
            }
        };
        self.stall = Some((turn, stall));
        self.retry = retry.map(|id| self.retry.filter(|(old, _)| *old == id).unwrap_or((id, now + RETRY_LIMIT)));
        let (at, failure) = match self.retry {
            Some((_, retry)) if retry <= stall => (retry, Failure::RetryExpired),
            _ => (stall, Failure::Stalled),
        };
        Some(Deadline { turn, at, failure })
    }
}
