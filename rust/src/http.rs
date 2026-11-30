//! Giden HTTP. Google, ALPN göndermeyen istemcilere 429 döndürdüğü için ALPN zorunlu.
use std::{io::Read, sync::{Arc, OnceLock}, time::Duration};

pub struct Response {
    pub status: u16,
    pub body: Box<dyn Read + Send>,
}
impl Response {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
    pub fn json(self) -> Result<serde_json::Value, String> {
        serde_json::from_reader(self.body.take(64 << 20)).map_err(|e| e.to_string())
    }
}

/// Testlerde sahte istemci verilebilsin diye trait. `Err` yalnız ağ hatasıdır; HTTP 4xx/5xx `Ok` döner.
pub trait HttpClient: Send + Sync {
    fn request(&self, method: &str, url: &str, headers: &[(&str, &str)], body: Option<&[u8]>, timeout: Duration) -> Result<Response, String>;
}

pub struct RealHttp;

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .expect("TLS sürümleri")
            .with_root_certificates(roots)
            .with_no_client_auth();
        tls.alpn_protocols = vec![b"http/1.1".to_vec()];
        ureq::AgentBuilder::new().tls_config(Arc::new(tls)).user_agent("translate-daemon").max_idle_connections(4).build()
    })
}

impl HttpClient for RealHttp {
    fn request(&self, method: &str, url: &str, headers: &[(&str, &str)], body: Option<&[u8]>, timeout: Duration) -> Result<Response, String> {
        let mut req = agent().request(method, url).timeout(timeout);
        for (k, v) in headers {
            req = req.set(k, v);
        }
        let res = match body {
            Some(b) => req.send_bytes(b),
            None => req.call(),
        };
        match res {
            Ok(r) | Err(ureq::Error::Status(_, r)) => Ok(Response { status: r.status(), body: r.into_reader() }),
            Err(ureq::Error::Transport(t)) => Err(describe_transport(&t)),
        }
    }
}

/// URL sızdırmadan kısa Türkçe ağ hata metni üretir; hata kodunu korur.
fn describe_transport(t: &ureq::Transport) -> String {
    use std::error::Error as _;
    let io_err = t.source().and_then(|s| s.downcast_ref::<std::io::Error>());
    let io_kind = io_err.map(std::io::Error::kind);

    if matches!(io_kind, Some(std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock)) {
        return "Ağ isteği zaman aşımına uğradı (timeout)".into();
    }
    if io_err
        .and_then(std::io::Error::get_ref)
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
        .is_some()
    {
        return "TLS bağlantı hatası (tls)".into();
    }
    match t.kind() {
        ureq::ErrorKind::Dns => "Sunucu adresi çözümlenemedi (DNS)".into(),
        ureq::ErrorKind::ConnectionFailed => match io_kind {
            Some(std::io::ErrorKind::ConnectionRefused) => "Sunucuya bağlanılamadı (ECONNREFUSED)".into(),
            Some(std::io::ErrorKind::ConnectionReset) => "Bağlantı sıfırlandı (ECONNRESET)".into(),
            Some(std::io::ErrorKind::NetworkUnreachable) => "Ağa ulaşılamıyor (ENETUNREACH)".into(),
            Some(std::io::ErrorKind::HostUnreachable) => "Sunucuya ulaşılamıyor (EHOSTUNREACH)".into(),
            _ => match io_err.and_then(std::io::Error::raw_os_error) {
                Some(code) => format!("Sunucuya bağlanılamadı (os error {code})"),
                None => "Sunucuya bağlanılamadı (connection_failed)".into(),
            },
        },
        ureq::ErrorKind::Io => match io_kind {
            Some(std::io::ErrorKind::ConnectionReset) => "Bağlantı sıfırlandı (ECONNRESET)".into(),
            Some(std::io::ErrorKind::ConnectionAborted) => "Bağlantı kesildi (ECONNABORTED)".into(),
            Some(std::io::ErrorKind::BrokenPipe) => "Bağlantı koptu (EPIPE)".into(),
            Some(std::io::ErrorKind::UnexpectedEof) => "Bağlantı beklenmedik şekilde kapandı (EOF)".into(),
            _ => match io_err.and_then(std::io::Error::raw_os_error) {
                Some(code) => format!("Ağ hatası (os error {code})"),
                None => "Ağ hatası (io)".into(),
            },
        },
        ureq::ErrorKind::TooManyRedirects => "Çok fazla yönlendirme (too_many_redirects)".into(),
        ureq::ErrorKind::BadStatus | ureq::ErrorKind::BadHeader => "Geçersiz HTTP yanıtı (protocol)".into(),
        ureq::ErrorKind::InvalidUrl | ureq::ErrorKind::UnknownScheme => "Geçersiz adres (invalid_url)".into(),
        ureq::ErrorKind::ProxyConnect | ureq::ErrorKind::ProxyUnauthorized | ureq::ErrorKind::InvalidProxyUrl => {
            "Vekil sunucu hatası (proxy)".into()
        }
        ureq::ErrorKind::InsecureRequestHttpsOnly => "Güvenli bağlantı gerekli (https_only)".into(),
        ureq::ErrorKind::HTTP => "HTTP hatası (http)".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn transport_errors_omit_url_and_keep_code() {
        let closed_port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let secret_url = format!("http://127.0.0.1:{closed_port}/gizli?api_key=XYZ");
        let err = RealHttp.request("GET", &secret_url, &[], None, Duration::from_secs(2)).err().unwrap();
        assert!(!err.contains("http://") && !err.contains("127.0.0.1") && !err.contains("gizli") && !err.contains("XYZ"), "{err}");
        assert!(err.contains("ECONNREFUSED"), "{err}");

        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let silent_port = silent.local_addr().unwrap().port();
        let timeout_url = format!("http://127.0.0.1:{silent_port}/yavas?token=ABC");
        let err = RealHttp.request("GET", &timeout_url, &[], None, Duration::from_millis(120)).err().unwrap();
        assert!(!err.contains("http://") && !err.contains("127.0.0.1") && !err.contains("token"), "{err}");
        assert!(err.contains("timeout"), "{err}");

        let err = RealHttp.request("GET", "bozuk/gizli-yol?q=1", &[], None, Duration::from_secs(1)).err().unwrap();
        assert!(!err.contains("bozuk") && !err.contains("gizli-yol") && !err.contains("q=1"), "{err}");
        assert!(err.contains("invalid_url"), "{err}");
    }
}

