//! Karşılığı: daemon/src/packs.js
use crate::{error::Result, events::EventBus, http::HttpClient};
use serde_json::{Map, Value};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

#[derive(Debug, Clone)]
pub struct Pack {
    pub id: String,
    pub from: String,
    pub to: String,
    pub version: String,
    pub source: String,
    pub dir: PathBuf,
    /// model, lex, vocab | srcvocab + trgvocab → dosya adı
    pub files: BTreeMap<String, String>,
    pub config: Map<String, Value>,
}
pub fn pair_id(from: &str, to: &str) -> String { format!("{from}-{to}") }
pub fn parse_pair_id(_id: &str) -> Option<(String, String)> { todo!() }

pub struct PackManager {}
impl PackManager {
    pub fn load(_packs_file: PathBuf, _packs_dir: PathBuf, _bus: Arc<EventBus>, _http: Arc<dyn HttpClient>) -> Result<Arc<Self>> { todo!() }
    pub fn list(&self) -> Vec<Pack> { todo!() }
    pub fn get(&self, _from: &str, _to: &str) -> Option<Pack> { todo!() }
    pub fn source_languages(&self) -> Vec<String> { todo!() }
    /// Doğrudan ya da İngilizce üzerinden yol; from == to ise boş vektör.
    pub fn route(&self, _from: &str, _to: &str) -> Option<Vec<Pack>> { todo!() }
    /// GET /packs/catalog öğeleri (files alanı olmadan, installed ile).
    pub fn catalog_view(&self, _refresh: bool) -> Result<Vec<Value>> { todo!() }
    pub fn status(&self) -> Value { todo!() }
    /// Aynı id için eşzamanlı çağrılar tek indirmeyi paylaşır. "pack-progress" ve "packs" yayınlar.
    pub fn install(&self, _from: &str, _to: &str) -> Result<Pack> { todo!() }
    pub fn remove(&self, _id: &str) -> Result<Value> { todo!() }
}
