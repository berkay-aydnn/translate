//! Karşılığı: daemon/src/history.js
use crate::error::Result;
use serde_json::Value;
use std::{path::PathBuf, sync::Arc};

pub struct History {}
impl History {
    pub fn load(_file: PathBuf, _limit: usize) -> Result<Arc<Self>> { todo!() }
    pub fn set_limit(&self, _limit: usize) { todo!() }
    /// entry: {text, translation, from, to, engine, source?}; id ve time eklenir. Kayıt 1,5 sn debounce edilir.
    pub fn add(self: &Arc<Self>, _entry: Value) { todo!() }
    pub fn list(&self) -> Vec<Value> { todo!() }
    pub fn clear(&self) { todo!() }
    pub fn flush(&self) { todo!() }
}
