//! Karşılığı: daemon/src/plugin-host.js
use crate::plugins::PluginManager;
use serde_json::Value;
use std::sync::Arc;

pub struct PluginHost {}
impl PluginHost {
    pub fn new(_plugins: Arc<PluginManager>, _port: u16) -> Arc<Self> { todo!() }
    pub fn sync(self: &Arc<Self>) { todo!() }
    pub fn status(&self) -> Value { todo!() }
    pub fn stop_all(&self) { todo!() }
}
