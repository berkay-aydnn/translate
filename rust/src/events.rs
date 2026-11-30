use serde_json::Value;
use std::sync::{mpsc, Mutex};

pub type Event = (String, Value);

/// Süreç içi olay yayını; SSE istemcileri buna abone olur.
/// Olay adları: translation, config, packs, pack-progress, plugins, history, shortcuts.
#[derive(Default)]
pub struct EventBus {
    subs: Mutex<Vec<mpsc::SyncSender<Event>>>,
}
impl EventBus {
    pub fn subscribe(&self) -> mpsc::Receiver<Event> {
        let (tx, rx) = mpsc::sync_channel(256);
        self.subs.lock().unwrap().push(tx);
        rx
    }
    /// Engellemez: kuyruğu dolu abone bu olayı kaçırır, kopmuş abone silinir.
    pub fn emit(&self, name: &str, data: Value) {
        self.subs.lock().unwrap().retain(|tx| {
            !matches!(tx.try_send((name.to_string(), data.clone())), Err(mpsc::TrySendError::Disconnected(_)))
        });
    }
}
