#!/usr/bin/env node
import { execFile } from 'node:child_process';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { constants, tmpdir } from 'node:os';
import path from 'node:path';
import { parseArgs, promisify } from 'node:util';
import { captureRegion } from '../src/capture.js';
import { readSettings, settingsPath } from '../src/settings.js';
import { cleanText } from '../src/text.js';

const run = promisify(execFile);
/** Daemon portu: TRANSLATE_APP_PORT → config.json içindeki port → 47321. */
async function daemonPort(env = process.env) {
  const fromEnv = Number(env.TRANSLATE_APP_PORT);
  if (Number.isInteger(fromEnv) && fromEnv > 0) return fromEnv;
  try {
    const cfg = JSON.parse(await readFile(path.join(path.dirname(settingsPath(env)), 'config.json'), 'utf8'));
    if (Number.isInteger(cfg.port) && cfg.port > 0) return cfg.port;
  } catch {}
  return 47321;
}
const port = await daemonPort();
const daemonAddr = `127.0.0.1:${port}`;
const daemonUrl = `http://${daemonAddr}/v1/translate`;
const installTesseract = 'Fedora: sudo dnf install tesseract tesseract-langpack-eng tesseract-langpack-tur';

async function tesseract(args, signal) {
  try {
    const { stdout } = await run('tesseract', args, { signal, encoding: 'utf8' });
    return stdout;
  } catch (error) {
    if (signal.aborted) throw error;
    if (error.code === 'ENOENT') throw new Error(`Tesseract bulunamadı. ${installTesseract}`);
    const detail = error.stderr?.trim() || error.message;
    throw new Error(`Tesseract çalıştırılamadı. OCR dil paketlerini kontrol edin. ${installTesseract}\n${detail}`);
  }
}

async function readScreen(languages, signal) {
  await tesseract(['--version'], signal);
  const dir = await mkdtemp(path.join(tmpdir(), 'translate-ocr-'));
  try {
    const png = path.join(dir, 'region.png');
    await captureRegion(png, { signal });
    return cleanText(await tesseract([png, '-', '-l', languages], signal));
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

async function translate(payload, controller) {
  const timeout = setTimeout(() => {
    controller.abort(new Error('Çeviri daemon’u 30 saniye içinde yanıt vermedi.'));
  }, 30_000);
  try {
    let response;
    try {
      response = await fetch(daemonUrl, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload),
        redirect: 'error',
        signal: controller.signal,
      });
    } catch (error) {
      controller.signal.throwIfAborted();
      if (error.cause?.code === 'ECONNREFUSED') {
        throw new Error(`Çeviri daemon’u çalışmıyor (${daemonAddr}). Translate uygulamasını veya daemon’u başlatın.`);
      }
      throw new Error(`Çeviri daemon’una bağlanılamadı (${daemonAddr}).`, { cause: error });
    }

    const data = await response.json().catch(() => {
      controller.signal.throwIfAborted();
      throw new Error(`Çeviri daemon’u geçerli JSON döndürmedi (HTTP ${response.status}).`);
    });
    if (!response.ok) throw new Error(data?.error?.message || `Çeviri başarısız (HTTP ${response.status}).`);
    if (typeof data?.translation !== 'string') {
      throw new Error('Daemon yanıtında çeviri metni eksik.');
    }
    return data;
  } finally {
    clearTimeout(timeout);
  }
}

const escapeMarkup = (text) => text.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;');
const shorten = (text, max) => (text.length > max ? `${text.slice(0, max - 1).trimEnd()}…` : text);

async function notify(message, { title = 'Ekrandan çeviri', original } = {}) {
  // Çeviri üstte, okunan özgün metin altta italik ve kısaltılmış olarak gösterilir.
  let body = escapeMarkup(message);
  if (original) body += `\n\n<i>${escapeMarkup(shorten(original, 280))}</i>`;
  try {
    await run('notify-send', ['--app-name=Translate', '--icon=accessories-dictionary', '--', title, body], { timeout: 5000 });
  } catch (error) {
    if (error.code === 'ENOENT') {
      console.error('notify-send bulunamadı. Fedora: sudo dnf install libnotify');
    } else {
      console.error('Masaüstü bildirimi gönderilemedi.');
    }
  }
}

async function main() {
  const { values } = parseArgs({
    options: {
      help: { type: 'boolean', short: 'h' },
      notify: { type: 'boolean' },
      from: { type: 'string' },
      to: { type: 'string' },
    },
  });
  if (values.help) {
    console.log('Kullanım: translate-ocr.js [--notify] [--from <dil>] [--to <dil>]');
    return;
  }

  const controller = new AbortController();
  const { signal } = controller;
  const signals = ['SIGINT', 'SIGTERM', 'SIGHUP'];
  let interrupted = false;
  const interrupt = (name) => {
    interrupted = true;
    process.exitCode = 128 + constants.signals[name];
    controller.abort();
  };
  for (const name of signals) process.on(name, interrupt);

  const report = async (message) => {
    console.error(message);
    if (values.notify) await notify(message);
  };

  try {
    const settings = await readSettings();
    signal.throwIfAborted();
    if (!settings.enabled) {
      await report("Ayarlardan OCR'ı açın.");
      return;
    }
    if (process.platform !== 'linux') {
      throw new Error("Ekrandan OCR şu anda yalnızca Linux'ta destekleniyor.");
    }
    const text = await readScreen(settings.languages, signal);
    if (!text) throw new Error('Seçilen bölgede metin bulunamadı.');

    const result = await translate({ text, from: values.from, to: values.to, source: 'ocr' }, controller);
    signal.throwIfAborted();
    console.log(JSON.stringify(result));
    if (values.notify) {
      const langs = result.from && result.to ? ` (${result.from} → ${result.to})` : '';
      await notify(result.translation, { title: `Ekrandan çeviri${langs}`, original: text });
    }
  } catch (error) {
    if (!interrupted) {
      process.exitCode = 1;
      await report(error.message);
    }
  } finally {
    for (const name of signals) process.off(name, interrupt);
  }
}

await main().catch((error) => {
  console.error(error.message);
  process.exitCode = 1;
});
