//! Gerçek ağa çıkmayan sahte HTTP istemcisi (yalnız testler).
use crate::http::{HttpClient, Response};
use serde_json::Value;
use std::{sync::Mutex, time::Duration};

#[derive(Debug, Clone)]
pub(crate) struct Call {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub timeout: Duration,
}
type Handler = Box<dyn Fn(&Call) -> Result<(u16, String), String> + Send + Sync>;

pub(crate) struct FakeHttp {
    pub calls: Mutex<Vec<Call>>,
    handler: Handler,
}
impl FakeHttp {
    pub fn new(handler: impl Fn(&Call) -> Result<(u16, String), String> + Send + Sync + 'static) -> Self {
        Self { calls: Mutex::new(Vec::new()), handler: Box::new(handler) }
    }
    pub fn reply(status: u16, body: Value) -> Self {
        let body = body.to_string();
        Self::new(move |_| Ok((status, body.clone())))
    }
    pub fn count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}
impl HttpClient for FakeHttp {
    fn request(&self, method: &str, url: &str, headers: &[(&str, &str)], body: Option<&[u8]>, timeout: Duration) -> Result<Response, String> {
        let call = Call {
            method: method.into(),
            url: url.into(),
            headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            body: String::from_utf8(body.unwrap_or_default().to_vec()).unwrap(),
            timeout,
        };
        self.calls.lock().unwrap().push(call.clone());
        let (status, body) = (self.handler)(&call)?;
        Ok(Response { status, body: Box::new(std::io::Cursor::new(body.into_bytes())) })
    }
}
