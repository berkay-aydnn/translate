import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { AppError } from './errors.js';

/**
 * OCR eklentisi köprüsü. Asıl iş plugins/ocr/bin/translate-ocr.js'tedir (bölge seçimi → tesseract → POST /v1/translate).
 * Daemon bu CLI'ı yalnızca istek geldiğinde ve eklenti açıksa başlatır; kapalıyken hiçbir şey yüklenmez.
 */
const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
export const OCR_CLI = path.join(ROOT, 'plugins', 'ocr', 'bin', 'translate-ocr.js');
const TIMEOUT_MS = 120_000; // kullanıcı bölge seçerken bekleyebilir
const LANG_RE = /^[a-z]{2,3}$/;

export class OcrBridge {
  constructor({ plugins, port, cli = OCR_CLI, env = process.env }) {
    this.plugins = plugins;
    this.cli = cli;
    // CLI çeviri isteğini doğru porta göndersin.
    this.env = port ? { ...env, TRANSLATE_APP_PORT: String(port) } : env;
    this.running = null;
  }

  async translate({ from, to } = {}) {
    if (!this.plugins.isEnabled('ocr')) {
      throw new AppError('Ekrandan çeviri eklentisi kapalı. Ayarlar → Eklentiler bölümünden açın.', { status: 409, code: 'plugin_disabled' });
    }
    if (!existsSync(this.cli)) throw new AppError(`OCR eklentisi bulunamadı: ${this.cli}`, { status: 500, code: 'plugin_missing' });
    // Aynı anda iki bölge seçimi açılmasın.
    if (this.running) throw new AppError('Ekrandan çeviri zaten sürüyor', { status: 409, code: 'ocr_busy' });

    const args = [this.cli];
    if (from && from !== 'auto' && LANG_RE.test(from)) args.push('--from', from);
    if (to && LANG_RE.test(to)) args.push('--to', to);

    this.running = runCli(process.execPath, args, this.env);
    try {
      const { code, stdout, stderr } = await this.running;
      const message = stderr.trim().split('\n').filter(Boolean).pop() || '';
      if (code !== 0) {
        const cancelled = /seçilmedi|oluşmadı|iptal/i.test(message);
        throw new AppError(message || `OCR başarısız (çıkış kodu ${code})`, {
          status: cancelled ? 400 : 422,
          code: cancelled ? 'ocr_cancelled' : 'ocr_failed',
        });
      }
      const line = stdout.trim().split('\n').pop();
      let result;
      try {
        result = JSON.parse(line);
      } catch {
        throw new AppError(message || 'OCR geçerli bir sonuç döndürmedi', { status: 422, code: 'ocr_failed' });
      }
      // CLI'ın kendi çeviri isteği zaten geçmişe yazıldı; burada yalnız kaynağı işaretliyoruz.
      return { ...result, source: 'ocr' };
    } finally {
      this.running = null;
    }
  }
}

function runCli(cmd, args, env) {
  return new Promise((resolve, reject) => {
    const child = spawn(cmd, args, { env, stdio: ['ignore', 'pipe', 'pipe'] });
    const out = [];
    const err = [];
    const timer = setTimeout(() => child.kill('SIGTERM'), TIMEOUT_MS);
    child.stdout.on('data', (d) => out.push(d));
    child.stderr.on('data', (d) => err.push(d));
    child.on('error', (e) => {
      clearTimeout(timer);
      reject(new AppError(`OCR başlatılamadı: ${e.message}`, { status: 500, code: 'ocr_failed' }));
    });
    child.on('close', (code, signal) => {
      clearTimeout(timer);
      if (signal) return reject(new AppError('OCR zaman aşımına uğradı', { status: 504, code: 'ocr_timeout' }));
      resolve({ code, stdout: Buffer.concat(out).toString('utf8'), stderr: Buffer.concat(err).toString('utf8') });
    });
  });
}
