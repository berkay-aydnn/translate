import { lightFetch, describeNetError } from './http-client.js';
import { EventEmitter } from 'node:events';
import { googleTranslate } from './engines/google.js';
import { deeplTranslate } from './engines/deepl.js';
import { detectLanguage } from './engines/detect.js';
import { AppError, badRequest } from './errors.js';

const MAX_CHARS = 20000;

/** Sözlük modu yalnız tek kelimede (tireli/kesme işaretli kelimeler dahil) devreye girer. */
export function isSingleWord(text) {
  return /^[\p{L}\p{M}][\p{L}\p{M}'’-]{0,39}$/u.test(text.trim());
}
const CACHE_SIZE = 200;

/**
 * Motor seçimi:
 *   auto    → çevrimiçi sağlayıcı (Google/DeepL); ağ yoksa ya da hata olursa yerel Bergamot modeli
 *   online  → yalnız çevrimiçi
 *   offline → yalnız yerel model (internet hiç kullanılmaz)
 */
export class Translator extends EventEmitter {
  constructor({ config, packs, bergamot, history, plugins = null, fetchImpl = lightFetch }) {
    super();
    this.config = config;
    this.packs = packs;
    this.bergamot = bergamot;
    this.history = history;
    this.plugins = plugins;
    this.fetch = fetchImpl;
    this.cache = new Map();
    this.onlineDownUntil = 0;
    this.lastOnlineError = null;
  }

  status() {
    return {
      online: Date.now() >= this.onlineDownUntil,
      lastOnlineError: this.lastOnlineError,
      offlineEngineLoaded: this.bergamot.isLoaded,
      offlineModelsInMemory: this.bergamot.loadedModels(),
    };
  }

  async translate({ text, from = 'auto', to, engine, source } = {}) {
    if (typeof text !== 'string' || !text.trim()) throw badRequest('Çevrilecek metin boş', 'empty_text');
    text = text.trim();
    if (text.length > MAX_CHARS) throw badRequest(`Metin çok uzun (en fazla ${MAX_CHARS} karakter)`, 'too_long');

    const cfg = this.config.get();
    const mode = engine || cfg.engine;
    if (!['auto', 'online', 'offline'].includes(mode)) throw badRequest(`Geçersiz motor: ${mode}`);
    const target = to || cfg.targetLanguage;

    const dictionary = Boolean(this.plugins?.isEnabled('dictionary')) && isSingleWord(text);
    const key = JSON.stringify([mode, cfg.onlineProvider, from, target, dictionary, text]);
    const cached = this.cache.get(key);
    if (cached) {
      this.cache.delete(key);
      this.cache.set(key, cached);
      return this._finish(cached, true, source);
    }

    const started = Date.now();
    let result = null;
    let onlineError = null;

    if (mode === 'auto' && Date.now() < this.onlineDownUntil) {
      onlineError = new Error(`Çevrimiçi servise kısa süre önce ulaşılamadı (${this.lastOnlineError})`);
    } else if (mode !== 'offline') {
      try {
        result = await this._online(text, from, target, cfg, dictionary);
        this.onlineDownUntil = 0;
        this.lastOnlineError = null;
      } catch (err) {
        onlineError = err;
        this.lastOnlineError = describeNetError(err);
        if (!err.message) err.message = this.lastOnlineError;
        console.warn(`[çevrimiçi] başarısız, yerel modele geçiliyor: ${this.lastOnlineError}`);
        if (mode === 'online') throw err instanceof AppError ? err : new AppError(`Çevrimiçi çeviri başarısız: ${err.message}`, { status: 502, code: 'online_failed' });
        this.onlineDownUntil = Date.now() + cfg.onlineRetryAfterSeconds * 1000;
      }
    }

    if (!result) {
      try {
        result = await this._offline(text, from, target, cfg);
      } catch (err) {
        if (onlineError && err.code === 'no_pack') {
          throw new AppError(`İnternet yok ve uygun çevrimdışı paket kurulu değil. ${err.message}`, { status: 503, code: 'unavailable' });
        }
        throw err;
      }
      if (onlineError) result.fallbackReason = onlineError.message;
    }

    result.text = text;
    result.ms = Date.now() - started;
    // İnternet kesikken üretilen yedek çeviriyi önbelleğe almayalım; bağlantı gelince daha iyisi alınsın.
    if (!result.fallbackReason) this.cache.set(key, result);
    if (this.cache.size > CACHE_SIZE) this.cache.delete(this.cache.keys().next().value);
    return this._finish(result, false, source);
  }

  /** `source`: isteğin nereden geldiği (selection | ocr | manual | cli …); olaya ve geçmişe yansır. */
  _finish(result, cached, source) {
    const out = { ...result, cached };
    if (typeof source === 'string' && /^[a-z][a-z0-9-]{0,19}$/.test(source)) out.source = source;
    this.history.add({ text: out.text, translation: out.translation, from: out.from, to: out.to, engine: out.engine, source: out.source });
    this.emit('translation', out);
    return out;
  }

  async _online(text, from, target, cfg, dictionary) {
    const useDeepl = cfg.onlineProvider === 'deepl' && cfg.deeplApiKey;
    const call = (to) =>
      useDeepl
        ? deeplTranslate({ text, from, to, apiKey: cfg.deeplApiKey, timeoutMs: cfg.onlineTimeoutMs, fetchImpl: this.fetch })
        : googleTranslate({ text, from, to, dictionary, timeoutMs: cfg.onlineTimeoutMs, fetchImpl: this.fetch });

    let r = await call(target);
    // Metin zaten hedef dildeyse (ör. Türkçe seçildi) alternatif dile çevir.
    if (from === 'auto' && r.from === target && cfg.alternateLanguage !== target) {
      r = await call(cfg.alternateLanguage);
    }
    return { ...r, engine: 'online' };
  }

  async _offline(text, from, target, cfg) {
    const sources = this.packs.sourceLanguages();
    if (!sources.length) {
      throw new AppError('Hiç çevrimdışı dil paketi kurulu değil (ör. `translate-cli packs install en-tr`).', { status: 503, code: 'no_pack' });
    }
    const candidates = [...new Set([...sources, target, cfg.alternateLanguage])];
    const src = from === 'auto' ? detectLanguage(text, candidates) : from;
    const to = src === target ? cfg.alternateLanguage : target;
    if (src === to) {
      return { translation: text, from: src, to, dictionary: [], provider: 'none', engine: 'offline' };
    }

    const route = this.packs.route(src, to);
    if (!route) {
      throw new AppError(`${src} → ${to} için çevrimdışı paket yok.`, { status: 503, code: 'no_pack' });
    }
    const translation = await this.bergamot.translate(route, text);
    return {
      translation,
      from: src,
      to,
      dictionary: [], // sözlük modu çevrimdışında yok; düz çeviri döner
      provider: 'bergamot',
      engine: 'offline',
      pivot: route.length > 1 ? 'en' : undefined,
    };
  }
}
