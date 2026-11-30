//! Karşılığı: daemon/src/ocr.js
use crate::{error::Result, plugins::PluginManager};
use serde_json::Value;
use std::sync::Arc;

pub struct OcrBridge {}
impl OcrBridge {
    pub fn new(_plugins: Arc<PluginManager>, _port: u16) -> Self { todo!() }
    pub fn translate(&self, _body: &Value) -> Result<Value> { todo!() }
}
