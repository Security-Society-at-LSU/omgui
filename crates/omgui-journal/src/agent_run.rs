use omgui_core_api::schema::{attr, native_attr};
use omgui_core_api::Node;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Activity {
    Thinking,
    WritingResponse,
    WritingCall,
    RunningTool,
    Waiting,
    Retrying,
}

fn unreported<T: Default + PartialEq>(value: &T) -> bool {
    value == &T::default()
}

macro_rules! run_record {
    ($name:ident $(($required:ident: $required_ty:ty))? { $($ty:ty => $($field:ident),+;)+ }) => {
        #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        pub struct $name {
            $(pub $required: $required_ty,)?
            $($(
                #[serde(default, skip_serializing_if = "unreported")]
                pub $field: $ty,
            )+)+
        }
    };
    (patch $name:ident { $($ty:ty => $($field:ident),+;)+ }) => {
        run_record!($name { $($ty => $($field),+;)+ });
        impl $name {
            pub fn merge(&mut self, incoming: Self) {
                $($(run_record!(@apply self, incoming, $field);)+)+
            }
        }
    };
    (@apply $base:ident, $patch:ident, result) => {
        if let Some(result) = $patch.result {
            $base.result.get_or_insert_default().merge(result);
        }
    };
    (@apply $base:ident, $patch:ident, $field:ident) => {
        if !unreported(&$patch.$field) {
            $base.$field = $patch.$field;
        }
    };
}

run_record!(RunTool(name: String) {
    Option<String> => preview, intent;
    Option<i64> => started_ms, end_ms, added, removed;
    Option<bool> => error;
});

run_record!(RunRetry {
    Option<i64> => attempt, max_attempts, delay_ms;
    Option<String> => reason;
});

run_record!(patch RunResult {
    Option<String> => output, stderr, error, abort_reason, structured_status;
    Option<bool> => aborted, truncated, isolated, branch_available, patch_available;
});

run_record!(patch RunDetails {
    Option<String> => description, task, assignment, source, model_role, thinking_level,
        model_route, stage, last_intent;
    Option<i64> => index, last_update_ms, completion_percent, requests, tool_count;
    Option<bool> => background, transcript_available, model_fallback, advisor;
    Vec<String> => model_override;
    Option<Activity> => activity;
    Option<RunTool> => current_tool;
    Vec<RunTool> => recent_tools;
    Vec<String> => recent_output;
    Option<RunRetry> => retry, retry_failure;
    Option<RunResult> => result;
    Option<bool> => pending;
});

impl RunDetails {
    pub fn encode(&self) -> String {
        serde_json::to_string(self).expect("RunDetails serializes as a flat JSON object")
    }

    pub fn from_job(job: &Node) -> Option<Self> {
        serde_json::from_str(job.str_attr(attr::RUN_DETAILS)?).ok()
    }
}

pub fn transcript_ref(job: &Node) -> Option<&str> {
    [native_attr::OMP_SESSION_FILE, attr::SESSION].into_iter().find_map(|name| {
        job.str_attr(name).map(str::trim).filter(|value| !value.is_empty())
    })
}

#[cfg(test)]
mod tests;
