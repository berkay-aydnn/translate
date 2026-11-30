//! Modül sözleşmesi: imzalar sabittir; modül sahibi yalnızca kendi dosyasını doldurur.

// std::println!/eprintln! günlük borusu kapanınca (EPIPE) panikler: kapanış yarıda kalır, kilitler zehirlenir.
// Bu sürümler yazma hatasını yok sayar ve bütün modüllerde std'dekilerin yerine geçer (testlerde gerekmez).
#[cfg(not(test))]
macro_rules! println {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = std::writeln!(std::io::stdout(), $($arg)*);
    }};
}
#[cfg(not(test))]
macro_rules! eprintln {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = std::writeln!(std::io::stderr(), $($arg)*);
    }};
}

pub mod cli;
pub mod config;
pub mod daemon;
pub mod dictionary;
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
pub mod setup;
pub mod shortcuts;
pub mod translator;
pub mod tray;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
