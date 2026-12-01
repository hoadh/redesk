//! Prompt broker: typed prompts from sessions to the UI, validated answers back, plus the
//! sanitized wrapper for server-provided text.

pub mod broker;
pub mod server_text;
pub mod types;

pub use broker::{PromptBroker, PromptRequest, PromptSink};
pub use server_text::ServerText;
pub use types::{
    CredentialField, CredentialsPrompt, CredentialsReason, FirstConnectPrompt,
    KeyboardInteractiveItem, KeyboardInteractivePrompt, Prompt, PromptResponse, ResponseKind,
};
