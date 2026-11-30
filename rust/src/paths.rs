use serde::Serialize;
use std::{env, path::PathBuf};

/// TRANSLATE_APP_HOME verilirse her şey onun altına yazılır (test/taşınabilir kurulum).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Paths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub config_file: PathBuf,
    pub packs_file: PathBuf,
    pub plugins_file: PathBuf,
    pub history_file: PathBuf,
    pub packs_dir: PathBuf,
    pub app_dir: PathBuf,
}
fn var(name: &str) -> Option<PathBuf> {
    env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}
impl Paths {
    pub fn resolve() -> Self {
        if let Some(home) = var("TRANSLATE_APP_HOME") {
            return Self::from_dirs(home.join("config"), home.join("data"));
        }
        let home = var("HOME").unwrap_or_default();
        let config = var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        let data = var("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
        Self::from_dirs(config.join("translate"), data.join("translate"))
    }
    pub fn from_dirs(config_dir: PathBuf, data_dir: PathBuf) -> Self {
        Self {
            config_file: config_dir.join("config.json"),
            packs_file: config_dir.join("packs.json"),
            plugins_file: config_dir.join("plugins.json"),
            history_file: data_dir.join("history.json"),
            packs_dir: data_dir.join("packs"),
            app_dir: data_dir.join("app"),
            config_dir,
            data_dir,
        }
    }
}
