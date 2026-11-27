import http from 'node:http';
import { AppError, badRequest, notFound } from './errors.js';

const MAX_BODY = 1024 * 1024;
export const API_VERSION = 1;

/**
 * Yalnızca 127.0.0.1'de dinleyen JSON HTTP API + Server-Sent Events.
 * Tarayıcıdaki web sayfalarının bu API'yi kullanamaması için Origin başlığı olan istekler ve
 * beklenmeyen Host başlıkları reddedilir (DNS rebinding / CSRF koruması).
 */
export function createServer({ app, port, version }) {
  const sseClients = new Set();
  const allowedHosts = new Set([`127.0.0.1:${port}`, `localhost:${port}`, `[::1]:${port}`]);

  const broadcast = (event, data) => {
    const payload = `event: ${event}\ndata: ${JSON.stringify(data)}\n\n`;
    for (const res of sseClients) res.write(payload);
  };

  const routes = [
    ['GET', /^\/v1\/health$/, () => ({ ok: true, name: 'translate-daemon', version, api: API_VERSION, pid: process.pid })],
    ['GET', /^\/v1\/status$/, () => app.status()],
    ['GET', /^\/v1\/config$/, () => app.config.publicView()],
    ['PATCH', /^\/v1\/config$/, async (_m, body) => {
      await app.config.update(body);
      return app.config.publicView();
    }],
    ['POST', /^\/v1\/translate$/, (_m, body) => app.translator.translate(body || {})],
    ['POST', /^\/v1\/translate-selection$/, async (_m, body) => {
      const text = await app.platform.readSelection();
      if (!text) throw badRequest('Seçili metin bulunamadı. Önce bir metin seçin.', 'no_selection');
      return app.translator.translate({ source: 'selection', ...(body || {}), text });
    }],
    ['POST', /^\/v1\/ocr-translate$/, (_m, body) => app.ocr.translate(body || {})],
    ['GET', /^\/v1\/selection$/, async () => ({ text: await app.platform.readSelection() })],
    ['POST', /^\/v1\/clipboard$/, async (_m, body) => {
      if (typeof body?.text !== 'string') throw badRequest('text alanı gerekli');
      return { ok: await app.platform.copyToClipboard(body.text) };
    }],
    ['GET', /^\/v1\/history$/, () => ({ items: app.history.list() })],
    ['DELETE', /^\/v1\/history$/, () => {
      app.history.clear();
      broadcast('history', { items: [] });
      return { ok: true };
    }],
    ['GET', /^\/v1\/packs$/, () => app.packs.status()],
    ['GET', /^\/v1\/packs\/catalog$/, async (_m, _b, url) => {
      const catalog = await app.packs.catalog({ refresh: url.searchParams.get('refresh') === '1' });
      return { packs: catalog.map(({ files, ...c }) => ({ ...c, installed: Boolean(app.packs.get(c.from, c.to)) })) };
    }],
    ['POST', /^\/v1\/packs$/, async (_m, body) => {
      if (typeof body?.from !== 'string' || typeof body?.to !== 'string') throw badRequest('from ve to alanları gerekli');
      const pack = await app.packs.install(body.from, body.to);
      await app.bergamot.forget(pack.id);
      return { id: pack.id, version: pack.version };
    }],
    ['DELETE', /^\/v1\/packs\/([a-z]{2,3}-[a-z]{2,3})$/, async (m) => {
      await app.bergamot.forget(m[1]);
      return app.packs.remove(m[1]);
    }],
    ['GET', /^\/v1\/plugins$/, () => ({ plugins: app.plugins.list(), processes: app.pluginHost.status() })],
    ['PATCH', /^\/v1\/plugins\/([a-z][a-z0-9-]{0,31})$/, async (m, body) => {
      await app.plugins.update(m[1], body);
      return { plugins: app.plugins.list(), processes: app.pluginHost.status() };
    }],
    ['POST', /^\/v1\/shutdown$/, () => {
      setTimeout(() => app.shutdown('api'), 50);
      return { ok: true };
    }],
  ];

  const server = http.createServer(async (req, res) => {
    const send = (status, data) => {
      const body = JSON.stringify(data);
      res.writeHead(status, { 'Content-Type': 'application/json; charset=utf-8', 'Cache-Control': 'no-store' });
      res.end(body);
    };

    try {
      if (req.headers.origin || !allowedHosts.has(req.headers.host || '')) {
        return send(403, { error: { code: 'forbidden', message: 'Yalnızca yerel istemciler kabul edilir' } });
      }
      const url = new URL(req.url, `http://${req.headers.host}`);

      if (req.method === 'GET' && url.pathname === '/v1/events') {
        res.writeHead(200, { 'Content-Type': 'text/event-stream; charset=utf-8', 'Cache-Control': 'no-store', Connection: 'keep-alive' });
        res.write(`event: hello\ndata: ${JSON.stringify({ version, api: API_VERSION })}\n\n`);
        sseClients.add(res);
        const ping = setInterval(() => res.write(': ping\n\n'), 25000);
        req.on('close', () => {
          clearInterval(ping);
          sseClients.delete(res);
        });
        return;
      }

      const route = routes.find(([method, re]) => method === req.method && re.test(url.pathname));
      if (!route) {
        const pathExists = routes.some(([, re]) => re.test(url.pathname));
        throw pathExists ? new AppError('Bu yöntem desteklenmiyor', { status: 405, code: 'method_not_allowed' }) : notFound('Bilinmeyen uç nokta');
      }
      const body = ['POST', 'PATCH', 'PUT'].includes(req.method) ? await readBody(req) : null;
      const result = await route[2](url.pathname.match(route[1]), body, url);
      send(200, result);
    } catch (err) {
      const status = err.status || 500;
      if (status >= 500 && !(err instanceof AppError)) console.error('[sunucu]', err);
      send(status, { error: { code: err.code || 'error', message: err.message } });
    }
  });

  server.keepAliveTimeout = 30000;
  return { server, broadcast, sseClients };
}

function readBody(req) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let size = 0;
    req.on('data', (c) => {
      size += c.length;
      if (size > MAX_BODY) {
        reject(new AppError('İstek gövdesi çok büyük', { status: 413, code: 'too_large' }));
        req.destroy();
      } else chunks.push(c);
    });
    req.on('end', () => {
      if (!chunks.length) return resolve({});
      try {
        resolve(JSON.parse(Buffer.concat(chunks).toString('utf8')));
      } catch {
        reject(badRequest('Geçersiz JSON'));
      }
    });
    req.on('error', reject);
  });
}
