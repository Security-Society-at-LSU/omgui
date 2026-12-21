use omgui_core_api::{Draft, ElementKind, IntoAttrs, Node, NodeId, attr, schema::native_attr};
use omgui_harness_api::{DraftAttachments, Prompt};
use omgui_util_api::error::Result;

pub trait JournalPrompt {
    fn journal_message(&self, turn: NodeId, attrs: impl IntoAttrs) -> Result<Draft>;
}

impl JournalPrompt for Prompt {
    fn journal_message(&self, turn: NodeId, attrs: impl IntoAttrs) -> Result<Draft> {
        let mut attrs = attrs.into_attrs();
        if let Some(context) = &self.context {
            attrs.insert(attr::APP_CONTEXT.into(), context.clone().into());
        }
        if !self.editor_files.is_empty() {
            attrs.insert(attr::EDITOR_FILES.into(), serde_json::to_string(&self.editor_files)?.into());
        }
        if !self.sent_images.is_empty() {
            attrs.insert(native_attr::SENT_IMAGES.into(), self.sent_images.clone().into());
        }
        Ok(Draft::insert(turn, ElementKind::Message, attrs, &self.text))
    }
}

pub trait MessageAttachments: Sized {
    fn from_message(node: &Node) -> Result<Self>;
}

impl MessageAttachments for DraftAttachments {
    fn from_message(node: &Node) -> Result<Self> {
        Ok(node.str_attr(attr::EDITOR_FILES).map(serde_json::from_str).transpose()?.unwrap_or_default())
    }
}
