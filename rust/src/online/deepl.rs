//! Karşılığı: daemon/src/engines/deepl.js
use super::OnlineResult;
use crate::{error::Result, http::HttpClient};
pub fn translate(_http: &dyn HttpClient, _text: &str, _from: &str, _to: &str, _api_key: &str, _timeout_ms: u64) -> Result<OnlineResult> { todo!() }
