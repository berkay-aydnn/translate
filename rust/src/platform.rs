//! Karşılığı: daemon/src/platform/{linux,run}.js (yalnız Linux)
use crate::{error::Result, paths::Paths};
use std::{path::PathBuf, time::Duration};

pub struct Output { pub code: Option<i32>, pub stdout: String, pub stderr: String }
/// Komut yoksa Ok(None). Süre aşılırsa süreç öldürülür (code None).
pub fn run(_cmd: &str, _args: &[&str], _timeout: Duration, _input: Option<&str>) -> Result<Option<Output>> { todo!() }
pub fn spawn_detached(_cmd: &std::path::Path, _args: &[String]) -> Result<u32> { todo!() }
pub fn read_selection() -> Result<String> { todo!() }
pub fn copy_to_clipboard(_text: &str) -> bool { todo!() }
pub fn notify(_title: &str, _body: &str) { todo!() }
pub fn popup_candidates(_paths: &Paths) -> Vec<PathBuf> { todo!() }
