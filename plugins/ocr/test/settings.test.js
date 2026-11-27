import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { readSettings, settingsPath } from '../src/settings.js';

test('ayar yolu varsayılanı, XDG ve taşınabilir kurulum önceliğini izler', () => {
  assert.equal(settingsPath({}, '/home/test'), '/home/test/.config/translate/plugins.json');
  assert.equal(settingsPath({ XDG_CONFIG_HOME: '/xdg/config' }), '/xdg/config/translate/plugins.json');
  assert.equal(settingsPath({
    XDG_CONFIG_HOME: '/xdg/config',
    TRANSLATE_APP_HOME: '/portable',
  }), '/portable/config/plugins.json');
});

async function settingsFile(t) {
  const dir = await mkdtemp(path.join(tmpdir(), 'translate-ocr-test-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  return path.join(dir, 'plugins.json');
}

test('OCR yalnızca enabled açıkça true olduğunda çalışır', async (t) => {
  const file = await settingsFile(t);
  assert.deepEqual(await readSettings(file), { enabled: false });
  for (const settings of [{}, { ocr: { enabled: false } }, { ocr: { enabled: 'true' } }]) {
    await writeFile(file, JSON.stringify(settings));
    assert.deepEqual(await readSettings(file), { enabled: false });
  }
  await writeFile(file, '{"ocr":{"enabled":true}}');
  assert.deepEqual(await readSettings(file), { enabled: true, languages: 'eng+tur' });
  await writeFile(file, '{"ocr":{"enabled":true,"languages":"tur"}}');
  assert.deepEqual(await readSettings(file), { enabled: true, languages: 'tur' });
});

test('bozuk JSON ve geçersiz dil ayarı anlaşılır hata verir', async (t) => {
  const file = await settingsFile(t);
  await writeFile(file, '{');
  await assert.rejects(readSettings(file), /geçerli JSON/);
  await writeFile(file, '{"ocr":{"enabled":true,"languages":"eng+"}}');
  await assert.rejects(readSettings(file), /dil ayarı geçersiz/);
});
