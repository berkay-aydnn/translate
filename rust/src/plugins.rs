//! Karşılığı: daemon/src/plugins.js
use crate::{error::Result, events::EventBus};
use serde_json::Value;
use std::{path::PathBuf, sync::Arc};

pub struct PluginManager {}
impl PluginManager {
    pub fn load(_file: PathBuf, _bus: Arc<EventBus>) -> Result<Arc<Self>> { todo!() }
    /// Her değişiklikten sonra (update ya da dış dosya değişikliği) çağrılır; kilit tutulmadan.
    pub fn on_change(&self, _f: Box<dyn Fn() + Send + Sync>) { todo!() }
    /// inotify ile izler (yoklama yok), kendi iş parçacığında.
    pub fn watch(self: &Arc<Self>) { todo!() }
    pub fn is_enabled(&self, _name: &str) -> bool { todo!() }
    pub fn list(&self) -> Vec<Value> { todo!() }
    /// Kaydeder, bus'a "plugins" {plugins:[...]} yayınlar, on_change çağırır.
    pub fn update(&self, _name: &str, _patch: &Value) -> Result<()> { todo!() }
}
