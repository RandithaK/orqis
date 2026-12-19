pub mod fake;
pub mod llama_cpp;
pub mod ollama;

pub use fake::{FakeOllama, FakeProvider, ScriptedChunk, ScriptedReply};
pub use llama_cpp::{parse_arguments, LlamaCppProvider, ThinkTagParser};
pub use ollama::{find_ollama, OllamaProvider};

use crate::traits::InferenceProvider;
use orqis_protocol::{ModelsConfig, ProviderKind, RuntimeConfig};
use std::path::Path;
use std::sync::Arc;

/// Returns `true` when compiled with `--features test-fakes` and not explicitly disabled
/// via `ORQIS_TEST_FAKES=0` / `false`.
pub fn fakes_active() -> bool {
    #[cfg(feature = "test-fakes")]
    {
        match std::env::var("ORQIS_TEST_FAKES") {
            Ok(val) => !matches!(
                val.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "no" | "off"
            ),
            Err(_) => true,
        }
    }
    #[cfg(not(feature = "test-fakes"))]
    {
        false
    }
}

/// Construct the configured inference provider (`FakeProvider` when `test-fakes` is active).
pub fn create_provider(runtime: &RuntimeConfig, data_dir: &Path) -> Arc<dyn InferenceProvider> {
    if fakes_active() {
        return Arc::new(FakeProvider::from_env());
    }
    match runtime.provider {
        ProviderKind::Ollama => {
            Arc::new(OllamaProvider::new(runtime.clone(), data_dir.to_path_buf()))
        }
        ProviderKind::LlamaCpp => Arc::new(LlamaCppProvider::new(
            runtime.clone(),
            data_dir.join("logs"),
        )),
    }
}

/// Convenience wrapper accepting `ModelsConfig`.
pub fn create_provider_from_config(
    config: &ModelsConfig,
    data_dir: &Path,
) -> Arc<dyn InferenceProvider> {
    create_provider(&config.runtime, data_dir)
}
