//! Çevrimiçi sağlayıcılar: yalnız kullanıcının kendi API anahtarıyla DeepL ve Google Cloud.
use crate::error::AppError;

pub mod deepl;
pub mod google_cloud;
#[cfg(test)]
pub(crate) mod fake;

/// İç hata kodu: ağ hatası ya da okunamayan yanıt. Translator istemciye `online_failed` olarak gösterir.
pub(crate) const NETWORK_ERROR: &str = "network_error";
/// İç hata kodu: sağlayıcının 5xx yanıtı. Translator istemciye `online_failed` olarak gösterir.
pub(crate) const SERVER_ERROR: &str = "server_error";

pub(crate) fn network_error(message: String) -> AppError {
    let message = if message.is_empty() { "Bilinmeyen ağ hatası".to_string() } else { message };
    AppError::new(502, NETWORK_ERROR, message)
}

/// Kendiliğinden geçebilecek hatalar; devre kesici yalnız bunlarda açılır.
pub(crate) fn is_transient(code: &str) -> bool {
    [NETWORK_ERROR, SERVER_ERROR, "rate_limited", "quota_exceeded"].contains(&code)
}

#[derive(Debug, Clone)]
pub struct OnlineResult {
    pub translation: String,
    pub from: String,
    pub to: String,
    pub provider: &'static str,
}
