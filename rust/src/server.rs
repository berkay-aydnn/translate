//! Karşılığı: daemon/src/server.js — iş parçacığı başına bağlantı, httparse, SSE.
use crate::{config::Config, engine::Engine, events::EventBus, history::History, ocr::OcrBridge, packs::PackManager, plugin_host::PluginHost, plugins::PluginManager, paths::Paths, translator::Translator};
use std::{net::TcpListener, sync::Arc};

pub struct App {
    pub paths: Paths,
    pub port: u16,
    pub config: Arc<Config>,
    pub packs: Arc<PackManager>,
    pub engine: Arc<Engine>,
    pub history: Arc<History>,
    pub plugins: Arc<PluginManager>,
    pub plugin_host: Arc<PluginHost>,
    pub ocr: OcrBridge,
    pub translator: Translator,
    pub bus: Arc<EventBus>,
    pub shutdown: Box<dyn Fn(&str) + Send + Sync>,
}
pub fn serve(_listener: TcpListener, _app: Arc<App>) { todo!() }
