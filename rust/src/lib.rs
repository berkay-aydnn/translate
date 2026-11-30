//! Modül sözleşmesi: imzalar sabittir; modül sahibi yalnızca kendi dosyasını doldurur.
pub mod cli;
pub mod config;
pub mod daemon;
pub mod detect;
pub mod engine;
pub mod engine_worker;
pub mod error;
pub mod events;
pub mod history;
pub mod http;
pub mod jsonfile;
pub mod ocr;
pub mod ocr_cli;
pub mod online;
pub mod packs;
pub mod paths;
pub mod platform;
pub mod plugin_host;
pub mod plugins;
pub mod server;
pub mod translator;
pub mod tray;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
