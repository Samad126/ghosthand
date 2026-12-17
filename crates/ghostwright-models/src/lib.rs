//! Model providers: Anthropic, OpenAI-compatible, Gemini and a scripted mock.

pub mod anthropic;
pub mod gemini;
pub mod http;
pub mod mock;
pub mod openai;
pub mod sse;

pub use anthropic::Anthropic;
pub use gemini::Gemini;
pub use mock::MockProvider;
pub use openai::OpenAi;

use ghostwright_core::config::{ProviderConfig, ProviderKind};
use ghostwright_core::model::ModelProvider;
use ghostwright_core::{Error, Result};
use std::sync::Arc;

/// Build the provider described by `cfg`. API keys come from the config or its env var.
pub fn build_provider(cfg: &ProviderConfig) -> Result<Arc<dyn ModelProvider>> {
    let key = cfg.resolve_api_key();
    let missing = |env: &str| Error::Config(format!("no API key: set ${env} or provider.api_key"));
    match cfg.kind {
        ProviderKind::Anthropic => {
            let key = key.ok_or_else(|| missing(ProviderKind::Anthropic.default_key_env()))?;
            Ok(Arc::new(Anthropic::new(cfg.base_url(), key, cfg.model())))
        }
        ProviderKind::Openai => {
            // Local OpenAI-compatible servers (llama.cpp, Ollama, vLLM) need no key; the real
            // OpenAI endpoint does.
            let is_default_host = cfg.base_url.is_none();
            if key.is_none() && is_default_host {
                return Err(missing(ProviderKind::Openai.default_key_env()));
            }
            Ok(Arc::new(OpenAi::new(cfg.base_url(), key, cfg.model())))
        }
        ProviderKind::Gemini => {
            let key = key.ok_or_else(|| missing(ProviderKind::Gemini.default_key_env()))?;
            Ok(Arc::new(Gemini::new(cfg.base_url(), key, cfg.model())))
        }
        ProviderKind::Mock => Ok(Arc::new(MockProvider::new(vec![]))),
    }
}
