/**
 * Translate daemon HTTP API ve SSE olay akışı istemcisi.
 * Bellek için yerleşik fetch (undici, ~8 MB) yerine node:http kullanılır; Origin başlığı gönderilmez.
 */
import http from 'node:http';

/** Basit JSON isteği + akış için yanıt nesnesi döndüren yardımcı. */
function httpRequest(url, { method = 'GET', headers = {}, body, signal } = {}) {
  return new Promise((resolve, reject) => {
    const req = http.request(url, { method, headers, signal }, resolve);
    req.on('error', reject);
    if (body !== undefined) req.write(body);
    req.end();
  });
}

async function readJson(res) {
  let raw = '';
  res.setEncoding('utf8');
  for await (const chunk of res) raw += chunk;
  return JSON.parse(raw);
}

const INITIAL_BACKOFF_MS = 1000;
const MAX_BACKOFF_MS = 30000;
const REQUEST_TIMEOUT_MS = 5000;

export class DaemonClient {
  constructor(port) {
    this.port = port;
    this.baseUrl = `http://127.0.0.1:${port}/v1`;
    this._stopped = false;
    this._sseController = null;
    this._reconnectTimer = null;
  }

  async _request(method, route, body) {
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), REQUEST_TIMEOUT_MS);
    try {
      const res = await httpRequest(`${this.baseUrl}${route}`, {
        method,
        headers: body !== undefined ? { 'Content-Type': 'application/json' } : {},
        body: body !== undefined ? JSON.stringify(body) : undefined,
        signal: controller.signal,
      });
      const ok = res.statusCode >= 200 && res.statusCode < 300;
      let data = null;
      try {
        data = await readJson(res);
      } catch {}
      if (!ok) throw new Error(data?.error?.message || `HTTP ${res.statusCode}`);
      return data;
    } finally {
      clearTimeout(timer);
    }
  }

  /** Güncel daemon yapılandırmasını getirir. */
  getConfig() {
    return this._request('GET', '/config');
  }

  /** Çeviri motorunu günceller (auto | online | offline). */
  setEngine(engine) {
    return this._request('PATCH', '/config', { engine });
  }

  /** Sistem tepsisi eklentisini kapatır (daemon bu süreci sonlandırır). */
  disableTray() {
    return this._request('PATCH', '/plugins/tray', { enabled: false });
  }

  /**
   * GET /v1/events SSE akışına abone olur.
   * Bağlantı koparsa üstel geri çekilmeyle (en fazla 30 sn) yeniden bağlanır.
   */
  startEvents({ onConfig, onConnected } = {}) {
    if (this._stopped) return;
    let backoffMs = INITIAL_BACKOFF_MS;

    const scheduleReconnect = () => {
      if (this._stopped) return;
      const delay = backoffMs;
      backoffMs = Math.min(backoffMs * 2, MAX_BACKOFF_MS);
      this._reconnectTimer = setTimeout(() => {
        this._reconnectTimer = null;
        connect();
      }, delay);
    };

    const connect = async () => {
      if (this._stopped) return;
      const controller = new AbortController();
      this._sseController = controller;

      try {
        const res = await httpRequest(`${this.baseUrl}/events`, {
          headers: { Accept: 'text/event-stream' },
          signal: controller.signal,
        });

        if (res.statusCode !== 200) {
          res.resume();
          throw new Error(`SSE bağlantı hatası: HTTP ${res.statusCode}`);
        }

        // Bağlantı kuruldu: geri çekilme süresini sıfırla ve güncel durumu eşitle.
        backoffMs = INITIAL_BACKOFF_MS;
        if (onConnected) {
          Promise.resolve(onConnected()).catch(() => {});
        }

        const decoder = new TextDecoder('utf-8');
        let buffer = '';
        let eventName = '';
        let dataLines = [];

        const dispatch = () => {
          if (dataLines.length > 0) {
            const name = eventName || 'message';
            const raw = dataLines.join('\n');
            if (name === 'config' && onConfig) {
              try {
                onConfig(JSON.parse(raw));
              } catch {}
            }
          }
          eventName = '';
          dataLines = [];
        };

        for await (const chunk of res) {
          if (this._stopped) break;
          buffer += decoder.decode(chunk, { stream: true });

          let newlineIdx;
          while ((newlineIdx = buffer.indexOf('\n')) !== -1) {
            let line = buffer.slice(0, newlineIdx);
            buffer = buffer.slice(newlineIdx + 1);
            if (line.endsWith('\r')) line = line.slice(0, -1);

            if (line === '') {
              dispatch();
            } else if (line.startsWith(':')) {
              // Yorum / ping satırı yok sayılır.
            } else if (line.startsWith('event:')) {
              eventName = line.slice(6).trim();
            } else if (line.startsWith('data:')) {
              const value = line.slice(5);
              dataLines.push(value.startsWith(' ') ? value.slice(1) : value);
            }
          }
        }
      } catch (err) {
        if (this._stopped || err?.name === 'AbortError') return;
      } finally {
        if (this._sseController === controller) {
          this._sseController = null;
        }
      }

      scheduleReconnect();
    };

    connect();
  }

  /** SSE akışını ve bekleyen yeniden bağlantı zamanlayıcısını durdurur. */
  stop() {
    this._stopped = true;
    if (this._reconnectTimer) {
      clearTimeout(this._reconnectTimer);
      this._reconnectTimer = null;
    }
    if (this._sseController) {
      this._sseController.abort();
      this._sseController = null;
    }
  }
}
