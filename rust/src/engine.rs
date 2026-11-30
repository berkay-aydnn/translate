//! Karşılığı: daemon/src/engines/bergamot.js. Modeller ayrı süreçte (`translate-cli engine-worker`) çalışır.
use crate::{error::Result, packs::Pack};
use std::{path::PathBuf, sync::Arc};

/// Translator'ın gördüğü yüz; testlerde sahtesi verilir.
pub trait OfflineEngine: Send + Sync {
    /// Yol boş değildir; birden çok paket sırayla (pivot) uygulanır. Çağrılar sıraya alınır.
    fn translate(&self, route: &[Pack], text: &str) -> Result<String>;
    fn is_loaded(&self) -> bool;
    fn loaded_models(&self) -> Vec<String>;
}
pub struct Engine {}
impl Engine {
    /// worker_exe: engine-worker alt komutunu destekleyen binary (normalde current_exe).
    pub fn new(_worker_exe: PathBuf, _idle_seconds: u64) -> Arc<Self> { todo!() }
    pub fn set_idle_seconds(&self, _s: u64) { todo!() }
    /// Paket silindi/güncellendi: modelini bırak.
    pub fn forget(&self, _id: &str) { todo!() }
    /// Alt süreci kapatır ve toplar (zombi kalmaz).
    pub fn unload(&self) { todo!() }
}
impl OfflineEngine for Engine {
    fn translate(&self, _route: &[Pack], _text: &str) -> Result<String> { todo!() }
    fn is_loaded(&self) -> bool { todo!() }
    fn loaded_models(&self) -> Vec<String> { todo!() }
}
