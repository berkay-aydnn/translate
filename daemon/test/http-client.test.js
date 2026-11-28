import { test } from 'node:test';
import assert from 'node:assert/strict';
import http from 'node:http';
import { lightFetch } from '../src/http-client.js';

async function withServer(handler, fn) {
  const srv = http.createServer(handler);
  await new Promise((r) => srv.listen(0, '127.0.0.1', r));
  try {
    return await fn(`http://127.0.0.1:${srv.address().port}`);
  } finally {
    srv.closeAllConnections();
    await new Promise((r) => srv.close(r));
  }
}

test('lightFetch: POST gövdesi, başlıklar ve JSON yanıt', () =>
  withServer((req, res) => {
    let body = '';
    req.on('data', (c) => (body += c));
    req.on('end', () => res.end(JSON.stringify({ method: req.method, body, type: req.headers['content-type'], ua: req.headers['user-agent'] })));
  }, async (base) => {
    const r = await lightFetch(`${base}/x`, { method: 'POST', headers: { 'Content-Type': 'text/plain' }, body: 'çeviri' });
    assert.equal(r.ok, true);
    assert.deepEqual(await r.json(), { method: 'POST', body: 'çeviri', type: 'text/plain', ua: 'translate-daemon' });
  }));

test('lightFetch: yönlendirmeyi izler, POST 302 sonrası GET olur', () =>
  withServer((req, res) => {
    if (req.url === '/old') return res.writeHead(302, { Location: '/new' }).end();
    res.end(req.method);
  }, async (base) => {
    const r = await lightFetch(`${base}/old`, { method: 'POST', body: 'x' });
    assert.equal(await r.text(), 'GET');
  }));

test('lightFetch: hata yanıtı okunmasa da bağlantı havuza döner, gövdesi okunabilir', () =>
  withServer((req, res) => res.writeHead(429).end('yavaş'), async (base) => {
    const r1 = await lightFetch(`${base}/a`);
    assert.equal(r1.ok, false);
    assert.equal(r1.status, 429);
    const r2 = await lightFetch(`${base}/b`); // ilki okunmadı; ikinci istek takılmamalı
    assert.equal(await r2.text(), 'yavaş');
  }));

test('lightFetch: zaman aşımı sinyaliyle iptal edilir', () =>
  withServer(() => {}, async (base) => {
    await assert.rejects(lightFetch(`${base}/slow`, { signal: AbortSignal.timeout(100) }), /abort|timeout/i);
  }));

test('lightFetch: sunucu yeniden kullanılan soketi kapatırsa istek bir kez tekrarlanır', async () => {
  let n = 0;
  await withServer((req, res) => {
    n++;
    if (n === 2) return req.socket.destroy(); // ikinci istek: keep-alive soketi koparılır
    res.end(`yanıt ${n}`);
  }, async (base) => {
    assert.equal(await (await lightFetch(`${base}/a`)).text(), 'yanıt 1');
    assert.equal(await (await lightFetch(`${base}/b`)).text(), 'yanıt 3');
  });
});

test('describeNetError: boş mesajlı ağ hatalarında kodları gösterir', async () => {
  const { describeNetError } = await import('../src/http-client.js');
  const agg = new AggregateError([Object.assign(new Error(''), { code: 'ENETUNREACH' }), Object.assign(new Error(''), { code: 'ETIMEDOUT' })], '');
  assert.equal(describeNetError(agg), 'Ağ hatası (ENETUNREACH, ETIMEDOUT)');
  assert.equal(describeNetError(new Error('zaman aşımı')), 'zaman aşımı');
});
