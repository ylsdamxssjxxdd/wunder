//! Builtin browser providers.
//!
//! Each provider owns a native tool surface and is registered exclusively into
//! the process-wide registry (see [`super::provider::BrowserUseRegistry`]).

mod action_contract;
pub mod playwright;
mod preview;
pub mod webview;

pub(crate) use action_contract::browser_action_allowed_fields;
pub use playwright::PlaywrightProvider;
pub use webview::{install_webview_host, webview_available, WebViewHost, WebViewProvider};
