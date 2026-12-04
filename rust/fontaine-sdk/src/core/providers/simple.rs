//! The connector for kinds whose account needs nothing beyond a key, an optional base URL and
//! the catalog's facts for unlisted models.

use futures::FutureExt;
use futures::future::BoxFuture;
use rig_core::DynModel;
use rig_core::catalog::ModelFacts;
use rig_core::error::ProviderError;
use rig_core::model::ModelList;
use rig_core::operation::Completion;
use rig_core::providers::gemini::Gemini;
use rig_core::providers::openai::OpenAI;
use rig_core::providers::registry::ProviderId;

use super::derived_facts::unlisted_facts;
use super::{AccountClient, list_ids};

/// A rig client with no per-kind behavior. rig has no trait over the clients' wires, so this is
/// the bridge.
pub(super) trait SimpleClient: Send + Sync + 'static {
    fn completion_with(&self, model: &str, facts: Option<ModelFacts>) -> DynModel<Completion>;
    fn list_models(&self) -> BoxFuture<'_, Result<ModelList, ProviderError>>;
}

impl SimpleClient for OpenAI {
    fn completion_with(&self, model: &str, facts: Option<ModelFacts>) -> DynModel<Completion> {
        let mut built = self.completion(model);
        if let Some(facts) = facts {
            built.wire = built.wire.with_facts(facts);
        }
        built.erase()
    }

    fn list_models(&self) -> BoxFuture<'_, Result<ModelList, ProviderError>> {
        OpenAI::list_models(self).boxed()
    }
}

impl SimpleClient for Gemini {
    fn completion_with(&self, model: &str, facts: Option<ModelFacts>) -> DynModel<Completion> {
        let mut built = self.completion(model);
        if let Some(facts) = facts {
            built.wire = built.wire.with_facts(facts);
        }
        built.erase()
    }

    fn list_models(&self) -> BoxFuture<'_, Result<ModelList, ProviderError>> {
        Gemini::list_models(self).boxed()
    }
}

pub(super) struct SimpleConnected<C> {
    client: C,
    vendor: ProviderId,
}

impl<C> SimpleConnected<C> {
    pub(super) fn new(client: C, vendor: ProviderId) -> Self {
        Self { client, vendor }
    }
}

impl<C: SimpleClient> AccountClient for SimpleConnected<C> {
    fn completion(&self, model: &str) -> DynModel<Completion> {
        self.client
            .completion_with(model, unlisted_facts(self.vendor, model))
    }

    fn catalog_vendor(&self) -> Option<ProviderId> {
        Some(self.vendor)
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<String>, Box<ProviderError>>> {
        list_ids(self.client.list_models()).boxed()
    }
}
