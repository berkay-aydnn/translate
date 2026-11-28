import http from 'node:http';
import https from 'node:https';

/**
 * Yerleşik fetch yerine kullanılan küçük HTTP istemcisi.
 *
 * Neden:
 * - Node'un fetch'i (undici) yüklendiğinde daemon'a ~19 MB ekliyor ve içeride WebAssembly kullandığı için
 *   `node --jitless` ile çalışmıyor. node:http(s) ikisinden de etkilenmiyor.
 * - Bağlantılar açık tutulur (keep-alive): art arda çevirilerde TLS el sıkışması tekrarlanmaz.
 *
 * Not: Google, TLS'te ALPN göndermeyen istemcilere 429 ("otomatik sorgu") döndürüyor; bu yüzden ALPN zorunlu.
 *
 * Dönen nesne fetch Response'unun kullandığımız alt kümesidir: ok, status, json(), text(), stream (Node Readable).
 */
const agentOpts = { keepAlive: true, maxSockets: 4, timeout: 30_000 };
const agents = {
  'https:': new https.Agent({ ...agentOpts, ALPNProtocols: ['http/1.1'] }),
  'http:': new http.Agent(agentOpts),
};
const USER_AGENT = 'translate-daemon';
const MAX_REDIRECTS = 5;

export function lightFetch(url, { method = 'GET', headers = {}, body, signal } = {}, redirects = 0) {
  const u = new URL(url);
  const lib = u.protocol === 'https:' ? https : u.protocol === 'http:' ? http : null;
  if (!lib) return Promise.reject(new TypeError(`Desteklenmeyen adres: ${u.protocol}`));

  const payload = body === undefined ? undefined : Buffer.from(body);
  const allHeaders = { 'User-Agent': USER_AGENT, Accept: '*/*', ...headers };
  if (payload) allHeaders['Content-Length'] = payload.length;

  return new Promise((resolve, reject) => {
    const req = lib.request(u, { method, headers: allHeaders, agent: agents[u.protocol], signal }, (res) => {
      const status = res.statusCode;
      if (status >= 300 && status < 400 && res.headers.location && redirects < MAX_REDIRECTS) {
        res.resume();
        const next = new URL(res.headers.location, u).href;
        // 303 ve POST'tan dönen 301/302 GET'e çevrilir (fetch ile aynı davranış).
        const toGet = status === 303 || ((status === 301 || status === 302) && method === 'POST');
        resolve(lightFetch(next, toGet ? { method: 'GET', headers, signal } : { method, headers, body, signal }, redirects + 1));
        return;
      }
      resolve(new LightResponse(res));
    });
    req.on('error', (err) => {
      // Sunucu boştaki keep-alive soketini tam bu sırada kapattıysa: bir kez, yeni soketle tekrar dene
      // (Node belgelerinde önerilen yöntem: request.reusedSocket).
      if (req.reusedSocket && err.code === 'ECONNRESET' && !signal?.aborted) {
        resolve(lightFetch(url, { method, headers, body, signal }, redirects));
      } else reject(err);
    });
    req.end(payload);
  });
}

/** Ağ hataları bazen boş mesajla gelir (ör. IPv6/IPv4 denemelerinin hepsi başarısız → AggregateError). */
export function describeNetError(err) {
  if (err?.message) return err.message;
  const codes = [err?.code, ...(err?.errors || []).map((e) => e.code || e.message)].filter(Boolean);
  return codes.length ? `Ağ hatası (${[...new Set(codes)].join(', ')})` : 'Bilinmeyen ağ hatası';
}

class LightResponse {
  constructor(res) {
    this.status = res.statusCode;
    this.ok = this.status >= 200 && this.status < 300;
    this.headers = res.headers;
    /** İndirmeler için akış (paket dosyaları). json()/text() ile birlikte kullanılmaz. */
    this.stream = res;
    // Hata yanıtları çoğu zaman okunmadan atılır; soket keep-alive havuzuna dönebilsin diye hemen tüketilir.
    this._text = this.ok ? null : readAll(res);
    this._text?.catch(() => {});
  }

  text() {
    return this._text ?? (this._text = readAll(this.stream));
  }

  async json() {
    return JSON.parse(await this.text());
  }
}

async function readAll(stream) {
  const chunks = [];
  for await (const c of stream) chunks.push(c);
  return Buffer.concat(chunks).toString('utf8');
}
