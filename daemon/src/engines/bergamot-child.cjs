/**
 * Bergamot worker'ını worker_threads yerine ayrı bir Node SÜRECİNDE çalıştıran ince katman.
 * Neden: WASM belleği bir thread kapansa bile ana süreçte kalıyor; ayrı süreç kapanınca bellek
 * tamamen işletim sistemine geri verilir. Boştayken daemon ~50 MB'ta kalır.
 *
 * translator-worker.cjs, `self` tanımlıysa kendi Node uyarlamasını atlar. Tarayıcı worker'ındaki gibi
 * `self === globalThis` olmalı; çünkü worker `self.Module = Module` atar ve Emscripten kodu
 * global `Module`'ü okur.
 */
const fs = require('node:fs');
const path = require('node:path');

const VENDOR = path.join(__dirname, '..', '..', 'vendor', 'bergamot');
const nodeFetch = globalThis.fetch;
const { gunzipSync } = require('node:zlib');

async function readFile(file) {
  let buf = await fs.promises.readFile(file);
  if (file.endsWith('.gz')) buf = gunzipSync(buf);
  return buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength);
}

async function readModelFiles({ paths, config }) {
  const [model, shortlist, ...vocabs] = await Promise.all([paths.model, paths.lex, ...paths.vocabs].map(readFile));
  return { model, shortlist, vocabs, config };
}

Object.assign(globalThis, {
  addEventListener(name, cb) {
    if (name !== 'message') return;
    process.on('message', async (data) => {
      // Model dosyalarını ana süreç yerine burada oku: büyük tamponlar daemon'un belleğine hiç girmez.
      if (data.name === 'loadTranslationModel' && data.args[1]?.paths) {
        try {
          data.args[1] = await readModelFiles(data.args[1]);
        } catch (error) {
          return process.send({ id: data.id, error: { name: error.name, message: error.message } });
        }
      }
      cb({ data });
    });
  },
  postMessage(msg) {
    process.send(msg);
  },
  importScripts(...scripts) {
    for (const s of scripts) (0, eval)(fs.readFileSync(path.join(VENDOR, s), 'utf8'));
  },
  async fetch(url, opts) {
    const u = url instanceof URL ? url : new URL(url);
    if (u.protocol !== 'file:') return nodeFetch(u, opts);
    const buf = await fs.promises.readFile(u);
    return new Response(buf, { status: 200, headers: { 'Content-Type': 'application/wasm' } });
  },
});
Object.defineProperty(globalThis, 'location', {
  value: new URL(`file://${path.join(VENDOR, 'translator-worker.cjs')}`),
});
globalThis.self = globalThis;

// Ana süreç ölürse bu süreç de kapanmalı (yetim kalmasın).
process.on('disconnect', () => process.exit(0));

require(path.join(VENDOR, 'translator-worker.cjs'));
