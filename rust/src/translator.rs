//! Karşılığı: daemon/src/translator.js
use crate::{config::Config, engine::OfflineEngine, error::Result, events::EventBus, history::History, http::HttpClient, packs::PackManager, plugins::PluginManager};
use serde_json::Value;
use std::sync::Arc;

pub struct Translator {}
impl Translator {
    pub fn new(_config: Arc<Config>, _packs: Arc<PackManager>, _engine: Arc<dyn OfflineEngine>, _history: Arc<History>, _plugins: Arc<PluginManager>, _bus: Arc<EventBus>, _http: Arc<dyn HttpClient>) -> Self { todo!() }
    /// req: POST /translate gövdesi. Dönüş: TranslationResult; "translation" olayı yayınlanır.
    pub fn translate(&self, _req: &Value) -> Result<Value> { todo!() }
    /// {online, lastOnlineError, offlineEngineLoaded, offlineModelsInMemory}
    pub fn status(&self) -> Value { todo!() }
}
