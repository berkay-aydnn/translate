//! Karşılığı: daemon/src/engines/google.js
use super::OnlineResult;
use crate::{error::Result, http::HttpClient};
pub fn translate(_http: &dyn HttpClient, _text: &str, _from: &str, _to: &str, _dictionary: bool, _timeout_ms: u64) -> Result<OnlineResult> { todo!() }
