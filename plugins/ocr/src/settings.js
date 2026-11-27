import { readFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import path from 'node:path';

export function settingsPath(env = process.env, home = homedir()) {
  const configDir = env.TRANSLATE_APP_HOME
    ? path.join(env.TRANSLATE_APP_HOME, 'config')
    : path.join(env.XDG_CONFIG_HOME || path.join(home, '.config'), 'translate');
  return path.join(configDir, 'plugins.json');
}

export async function readSettings(file = settingsPath()) {
  let contents;
  try {
    contents = await readFile(file, 'utf8');
  } catch (error) {
    if (error.code === 'ENOENT') return { enabled: false };
    throw new Error(`OCR ayarları okunamadı (${file}): ${error.message}`);
  }

  let settings;
  try {
    settings = JSON.parse(contents);
  } catch {
    throw new Error(`OCR ayarları geçerli JSON içermiyor (${file}). Ayarlardan OCR'ı açın.`);
  }

  if (settings?.ocr?.enabled !== true) return { enabled: false };

  const languages = settings.ocr.languages === undefined ? 'eng+tur' : settings.ocr.languages;
  if (typeof languages !== 'string'
    || !languages.split('+').every((language) => /^(?:script\/)?[a-zA-Z0-9_]+$/.test(language))) {
    throw new Error(`OCR dil ayarı geçersiz (${file}). eng+tur gibi Tesseract dil kodları girin.`);
  }
  return { enabled: true, languages };
}
