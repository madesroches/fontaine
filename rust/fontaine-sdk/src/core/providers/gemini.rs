use std::sync::Arc;

use rig_core::providers::gemini::GeminiConfig;

use super::simple::SimpleConnected;
use super::{AccountClient, ConnectContext, CredentialPolicy, Provider, vendor};
use crate::core::transport::caused_client;
use crate::tools::error_chain::chain;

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

    fn connect(&self, ctx: ConnectContext<'_>) -> Result<Arc<dyn AccountClient>, String> {
        let mut config = GeminiConfig::new(ctx.api_key().unwrap_or_default());
        if let Some(url) = ctx.base_url() {
            config = config.with_base_url(url);
        }
        let client = config.connect(caused_client(ctx.network).map_err(|e| chain(&e))?);
        Ok(Arc::new(SimpleConnected::new(client, vendor("gcp.gemini"))))
    }
}
