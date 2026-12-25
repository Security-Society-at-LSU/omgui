use omgui_core_api::Node;

pub const USAGE_MODE: &str = "x-omgui-usage-mode";

omgui_util_api::str_enum! {
    pub UsageMode {
        Step => "step",
        Cumulative => "cumulative",
    }
}

impl UsageMode {
    pub fn recorded(node: &Node) -> Option<Self> {
        Self::parse(node.str_attr(USAGE_MODE)?)
    }
}
