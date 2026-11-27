import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { OcrBridge } from '../src/ocr.js';

const plugins = (on) => ({ isEnabled: (n) => n === 'ocr' && on });

async function fakeCli(body) {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'tr-ocr-'));
  const file = path.join(dir, 'cli.js');
  await fs.writeFile(file, body);
  return file;
}

test('ocr: eklenti kapalıyken CLI hiç çalıştırılmaz', async () => {
  const bridge = new OcrBridge({ plugins: plugins(false), cli: '/yok/cli.js' });
  await assert.rejects(bridge.translate(), (e) => e.code === 'plugin_disabled' && e.status === 409);
});

test('ocr: CLI çıktısı sonuç olarak döner ve kaynak işaretlenir, argümanlar geçirilir', async () => {
  const cli = await fakeCli(`console.log(JSON.stringify({ translation: 'Merhaba', from: 'en', to: process.argv.at(-1), args: process.argv.slice(2) }));`);
  const r = await new OcrBridge({ plugins: plugins(true), cli }).translate({ from: 'en', to: 'tr' });
  assert.equal(r.translation, 'Merhaba');
  assert.equal(r.source, 'ocr');
  assert.deepEqual(r.args, ['--from', 'en', '--to', 'tr']);
});

test('ocr: iptal ve hata ayrı kodlarla bildirilir', async () => {
  const cancel = await fakeCli(`console.error('Ekran bölgesi seçilmedi.'); process.exit(1);`);
  await assert.rejects(new OcrBridge({ plugins: plugins(true), cli: cancel }).translate(), (e) => e.code === 'ocr_cancelled');
  const fail = await fakeCli(`console.error('Tesseract bulunamadı.'); process.exit(1);`);
  await assert.rejects(new OcrBridge({ plugins: plugins(true), cli: fail }).translate(), (e) => e.code === 'ocr_failed' && /Tesseract/.test(e.message));
});
