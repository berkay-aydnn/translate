pub mod deepl;
pub mod google;
pub mod google_cloud;

use serde_json::Value;
#[derive(Debug, Clone)]
pub struct OnlineResult {
    pub translation: String,
    pub from: String,
    pub to: String,
    pub dictionary: Vec<Value>,
    pub provider: &'static str,
}
