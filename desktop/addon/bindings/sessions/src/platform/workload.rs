pub(crate) const REPORT_UNAVAILABLE: bool = cfg!(any(windows, target_os = "linux"));
pub(crate) const TERMINAL_SIGNALS: bool = !cfg!(windows);
pub(crate) const EMPTY_GROUP: &str = if cfg!(windows) { "No live processes" } else { "No live tasks" };
