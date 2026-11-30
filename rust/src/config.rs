//! Karşılığı: daemon/src/config.js
use crate::{error::Result, events::EventBus};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{path::PathBuf, sync::{Arc, Mutex}};

pub const DEFAULT_PORT: u16 = 47321;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigData {
    pub port: u16,
    pub target_language: String,
    pub alternate_language: String,
    pub engine: String,
    pub online_provider: String,
    pub deepl_api_key: String,
    pub online_timeout_ms: u64,
    pub online_retry_after_seconds: u64,
    pub offline_idle_unload_seconds: u64,
    pub history_limit: usize,
    pub popup_command: String,
}
pub struct Config {
    pub file: PathBuf,
    pub data: Mutex<ConfigData>,
    pub bus: Arc<EventBus>,
}
impl Config {
    pub fn load(_file: PathBuf, _bus: Arc<EventBus>) -> Result<Self> { todo!() }
    pub fn get(&self) -> ConfigData { self.data.lock().unwrap().clone() }
    pub fn public_view(&self) -> Value { todo!() }
    /// Doğrular, kaydeder ve bus'a "config" olayını (public_view) yayınlar.
    pub fn update(&self, _patch: &Value) -> Result<ConfigData> { todo!() }
}
