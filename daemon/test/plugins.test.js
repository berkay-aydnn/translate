import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { PluginManager } from '../src/plugins.js';
import { isSingleWord } from '../src/translator.js';
import { googleTranslate } from '../src/engines/google.js';

const tmpFile = async () => path.join(await fs.mkdtemp(path.join(os.tmpdir(), 'tr-pl-')), 'plugins.json');

test('eklentiler: dosya yoksa hepsi kapalı olarak oluşturulur', async () => {
  const file = await tmpFile();
  const pm = await new PluginManager(file).load();
  assert.deepEqual(pm.list().map((p) => [p.name, p.enabled]), [['dictionary', false], ['tray', false], ['ocr', false]]);
  const disk = JSON.parse(await fs.readFile(file, 'utf8'));
  assert.equal(disk.ocr.languages, 'eng+tur');
});

test('eklentiler: başka araçların alanları ve eklentileri korunur, enabled yalnız true ise açık', async () => {
  const file = await tmpFile();
  await fs.writeFile(file, JSON.stringify({ ocr: { enabled: true, languages: 'eng', engine: 'tesseract' }, tray: { enabled: 'yes' }, custom: { enabled: true, x: 1 } }));
  const pm = await new PluginManager(file).load();
  assert.equal(pm.isEnabled('ocr'), true);
  assert.equal(pm.get('ocr').engine, 'tesseract');
  assert.equal(pm.isEnabled('tray'), false);
  assert.equal(pm.get('custom').x, 1);
});

test('eklentiler: güncelleme tip doğrular ve diske yazar', async () => {
  const file = await tmpFile();
  const pm = await new PluginManager(file).load();
  await pm.update('dictionary', { enabled: true });
  assert.equal(JSON.parse(await fs.readFile(file, 'utf8')).dictionary.enabled, true);
  await assert.rejects(pm.update('dictionary', { enabled: 1 }));
  await assert.rejects(pm.update('ocr', { languages: 5 }));
  await assert.rejects(pm.update('yok', { enabled: true }));
});

test('sözlük: yalnız tek kelimede devreye girer', () => {
  for (const w of ['bank', 'well-being', "don't", 'çalışmak', 'İstanbul']) assert.ok(isSingleWord(w), w);
  for (const w of ['two words', 'hello.', '123', '']) assert.ok(!isSingleWord(w), w);
});

test('google: sözlük kapalıyken dt=bd istenmez, açıkken eş anlamlılar ayrıştırılır', async () => {
  const urls = [];
  const fetchImpl = async (url) => {
    urls.push(url);
    return new Response(JSON.stringify({
      sentences: [{ trans: 'banka' }],
      src: 'en',
      dict: [{ pos: 'noun', entry: [{ word: 'banka', reverse_translation: ['bank', 'banking house'], score: 0.5 }] }],
    }));
  };
  const off = await googleTranslate({ text: 'bank', to: 'tr', fetchImpl });
  assert.ok(!urls[0].includes('dt=bd'));
  assert.deepEqual(off.dictionary, []);
  const on = await googleTranslate({ text: 'bank', to: 'tr', dictionary: true, fetchImpl });
  assert.ok(urls[1].includes('dt=bd'));
  assert.deepEqual(on.dictionary, [{ pos: 'noun', terms: [{ word: 'banka', synonyms: ['bank', 'banking house'], score: 0.5 }] }]);
});
