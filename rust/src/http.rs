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
            Err(ureq::Error::Transport(t)) => Err(t.to_string()),
        }
    }
}
