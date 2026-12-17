use std::sync::Arc;

use rig_core::providers::gemini::GeminiConfig;

use super::simple::SimpleConnected;
use super::{AccountClient, ConnectContext, ConnectError, CredentialPolicy, Provider, vendor};

pub struct Gemini;

impl Provider for Gemini {
    fn name(&self) -> &'static str {
        "gemini"
    }

    fn credential(&self) -> CredentialPolicy {
        CredentialPolicy::Required
    }

    fn default_endpoint(&self) -> Option<&'static str> {
        Some("https://generativelanguage.googleapis.com")
    }

    fn connect(&self, ctx: ConnectContext<'_>) -> Result<Arc<dyn AccountClient>, ConnectError> {
        let mut config = GeminiConfig::new(ctx.api_key().unwrap_or_default());
        if let Some(url) = ctx.base_url() {
            config = config.with_base_url(url);
        }
        let client = config.connect(ctx.http()?);
        Ok(Arc::new(SimpleConnected::new(client, vendor("gcp.gemini"))))
    }
}
