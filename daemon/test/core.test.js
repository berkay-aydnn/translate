import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { buildCatalog, compareVersions, PackManager } from '../src/packs.js';
import { validatePatch, Config } from '../src/config.js';
import { detectLanguage } from '../src/engines/detect.js';
import { Translator } from '../src/translator.js';
import { History } from '../src/history.js';

const rec = (from, to, fileType, version, extra = {}) => ({
  fromLang: from,
  toLang: to,
  fileType,
  version,
  name: `${fileType}.${from}${to}`,
  attachment: { filename: `${fileType}.${from}${to}.bin`, location: `x/${fileType}-${version}.bin`, hash: 'h', size: 10 },
  ...extra,
});
const fullSet = (from, to, version, extra) => ['model', 'lex', 'vocab'].map((t) => rec(from, to, t, version, extra));

test('sürüm karşılaştırma: ön sürümler kararlıdan küçüktür', () => {
  assert.ok(compareVersions('2.0', '1.9') > 0);
  assert.ok(compareVersions('2.0a1', '2.0') < 0);
  assert.ok(compareVersions('2.1a1', '2.0') > 0);
  assert.equal(compareVersions('1.0', '1.0'), 0);
});

test('katalog: kararlı ve en yüksek sürüm seçilir, eksik dosyalı sürüm atlanır', () => {
  const records = [
    ...fullSet('en', 'tr', '1.0'),
    ...fullSet('en', 'tr', '2.0', { filter_expression: "env.channel == 'default' || env.channel == 'nightly'" }),
    rec('en', 'tr', 'model', '3.0'), // eksik
    ...fullSet('de', 'en', '1.0'),
    ...fullSet('de', 'en', '2.1'),
    ...fullSet('fr', 'en', '1.0', { filter_expression: "env.appinfo.OS == 'Android' " }), // yalnız Android
  ];
  const cat = buildCatalog(records, 'https://cdn.example/');
  assert.deepEqual(cat.map((c) => `${c.id}@${c.version}`), ['de-en@2.1', 'en-tr@1.0']);
  assert.equal(cat[1].files.model.url, 'https://cdn.example/x/model-1.0.bin');
  assert.equal(cat[1].experimental, false);
});

test('katalog: ayrı kaynak/hedef sözlüklü modeller desteklenir', () => {
  const records = ['model', 'lex', 'srcvocab', 'trgvocab'].map((t) => rec('en', 'ja', t, '2.3'));
  const [c] = buildCatalog(records, 'https://cdn.example/');
  assert.ok(c.files.srcvocab && c.files.trgvocab && !c.files.vocab);
});

test('ayarlar: geçersiz değerler reddedilir, geçerliler kabul edilir', () => {
  assert.deepEqual(validatePatch({ targetLanguage: 'de', engine: 'offline' }), { targetLanguage: 'de', engine: 'offline' });
  assert.throws(() => validatePatch({ engine: 'fast' }));
  assert.throws(() => validatePatch({ unknown: 1 }));
  assert.throws(() => validatePatch({ port: 80 }));
  assert.throws(() => validatePatch({ targetLanguage: 'Türkçe' }));
  assert.throws(() => validatePatch({ historyLimit: '5' }));
});

test('ayarlar: bozuk alan tüm dosyayı bozmaz, maskelenmiş anahtar gerçeğini ezmez', async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'tr-cfg-'));
  const file = path.join(dir, 'config.json');
  await fs.writeFile(file, JSON.stringify({ engine: 'nope', targetLanguage: 'de', deeplApiKey: 'secret-1234:fx' }));
  const cfg = await new Config(file).load();
  assert.equal(cfg.get().engine, 'auto');
  assert.equal(cfg.get().targetLanguage, 'de');
  assert.equal(cfg.publicView().deeplApiKey, '••••4:fx');
  await cfg.update({ deeplApiKey: cfg.publicView().deeplApiKey });
  assert.equal(cfg.get().deeplApiKey, 'secret-1234:fx');
});

test('dil tahmini: Türkçe ve İngilizce ayrılır', () => {
  assert.equal(detectLanguage('Bugün hava çok güzel, dışarı çıkalım mı?'), 'tr');
  assert.equal(detectLanguage('The weather is nice today, shall we go out?'), 'en');
  assert.equal(detectLanguage('Merhaba'), 'tr');
  assert.equal(detectLanguage('OK 123'), 'en'); // sinyal yoksa varsayılan en
  assert.equal(detectLanguage('Привет, как дела?', ['en', 'ru']), 'ru');
});

async function makeTranslator({ fetchImpl, engine = 'auto' }) {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'tr-t-'));
  const config = await new Config(path.join(dir, 'c.json')).load();
  await config.update({ engine });
  const packDir = path.join(dir, 'packs', 'en-tr');
  await fs.mkdir(packDir, { recursive: true });
  for (const f of ['m.bin', 'l.bin', 'v.spm']) await fs.writeFile(path.join(packDir, f), 'x');
  await fs.writeFile(path.join(packDir, 'pack.json'), JSON.stringify({ from: 'en', to: 'tr', files: { model: 'm.bin', lex: 'l.bin', vocab: 'v.spm' } }));
  const packs = await new PackManager({ packsFile: path.join(dir, 'packs.json'), packsDir: path.join(dir, 'packs') }).load();
  const calls = [];
  const bergamot = { isLoaded: false, loadedModels: () => [], translate: async (route, text) => (calls.push(route.map((p) => p.id)), `[offline] ${text}`) };
  const history = new History({ file: path.join(dir, 'h.json') });
  return { t: new Translator({ config, packs, bergamot, history, fetchImpl }), calls, packs };
}

const googleOk = (src, trans) => async () => new Response(JSON.stringify({ sentences: [{ trans }], src }), { status: 200 });

test('çeviri: çevrimiçi başarılıysa yerel motor kullanılmaz', async () => {
  const { t, calls } = await makeTranslator({ fetchImpl: googleOk('en', 'Merhaba dünya') });
  const r = await t.translate({ text: 'Hello world' });
  assert.equal(r.translation, 'Merhaba dünya');
  assert.equal(r.engine, 'online');
  assert.equal(calls.length, 0);
});

test('çeviri: ağ hatasında yerel pakete düşer ve sonraki istekte ağı beklemez', async () => {
  let netCalls = 0;
  const { t, calls } = await makeTranslator({ fetchImpl: async () => (netCalls++, Promise.reject(new TypeError('fetch failed'))) });
  const r = await t.translate({ text: 'Hello world' });
  assert.equal(r.engine, 'offline');
  assert.equal(r.translation, '[offline] Hello world');
  assert.match(r.fallbackReason, /fetch failed/);
  await t.translate({ text: 'Second text' });
  assert.equal(netCalls, 1, 'devre kesici ikinci istekte ağı denememeli');
  assert.deepEqual(calls, [['en-tr'], ['en-tr']]);
});

test('çeviri: metin zaten hedef dildeyse alternatif dile çevrilir', async () => {
  const seen = [];
  const fetchImpl = async (url) => {
    const tl = new URL(url).searchParams.get('tl');
    seen.push(tl);
    return new Response(JSON.stringify({ sentences: [{ trans: tl === 'en' ? 'Hello' : 'Merhaba' }], src: 'tr' }), { status: 200 });
  };
  const { t } = await makeTranslator({ fetchImpl });
  const r = await t.translate({ text: 'Merhaba' });
  assert.deepEqual(seen, ['tr', 'en']);
  assert.equal(r.translation, 'Hello');
  assert.equal(r.to, 'en');
});

test('çeviri: çevrimdışı modda paket yoksa anlaşılır hata verir', async () => {
  const { t } = await makeTranslator({ fetchImpl: googleOk('en', 'x'), engine: 'offline' });
  await assert.rejects(t.translate({ text: 'Merhaba dünya, nasılsın?' }), /tr → en için çevrimdışı paket yok/);
});

test('paketler: pivot yolu İngilizce üzerinden bulunur', async () => {
  const { packs } = await makeTranslator({ fetchImpl: googleOk('en', 'x') });
  packs.packs.set('de-en', { id: 'de-en', from: 'de', to: 'en' });
  assert.deepEqual(packs.route('de', 'tr').map((p) => p.id), ['de-en', 'en-tr']);
  assert.equal(packs.route('tr', 'de'), null);
});

test('paket kimliği: yazı sistemi alt etiketli diller ayrıştırılır', async () => {
  const { parsePairId } = await import('../src/packs.js');
  assert.deepEqual(parsePairId('en-tr'), ['en', 'tr']);
  assert.deepEqual(parsePairId('en-zh-Hans'), ['en', 'zh-Hans']);
  assert.deepEqual(parsePairId('zh-Hant-en'), ['zh-Hant', 'en']);
  assert.equal(parsePairId('en'), null);
  assert.equal(parsePairId('../etc'), null);
});
