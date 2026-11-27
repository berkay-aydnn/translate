import { EventEmitter } from 'node:events';
import { readJson, writeJsonAtomic } from './jsonfile.js';

export const DEFAULT_PORT = 47321;

export const DEFAULTS = Object.freeze({
  /** Daemon'un dinlediği yerel port (yalnızca 127.0.0.1). */
  port: DEFAULT_PORT,
  /** Çevirinin varsayılan hedef dili. */
  targetLanguage: 'tr',
  /** Kaynak metin zaten hedef dildeyse bu dile çevrilir (tr metin → en). */
  alternateLanguage: 'en',
  /** auto: önce çevrimiçi, olmazsa çevrimdışı | online: yalnız çevrimiçi | offline: yalnız yerel model */
  engine: 'auto',
  /** google (anahtarsız) | deepl (deeplApiKey gerekir) */
  onlineProvider: 'google',
  deeplApiKey: '',
  /** Çevrimiçi isteğin zaman aşımı; aşılırsa çevrimdışı motora geçilir. */
  onlineTimeoutMs: 3500,
  /** Ağ hatasından sonra bu süre boyunca çevrimiçi denenmez (gereksiz bekleme olmasın). */
  onlineRetryAfterSeconds: 30,
  /** Yerel model bu kadar saniye kullanılmazsa bellekten tamamen atılır. 0 = hiç atma. */
  offlineIdleUnloadSeconds: 180,
  /** Geçmişte tutulacak çeviri sayısı. 0 = geçmiş kapalı. */
  historyLimit: 100,
  /** Popup arayüzünün çalıştırılabilir dosyası. Boşsa bilinen konumlarda aranır. */
  popupCommand: '',
});

const ENUMS = {
  engine: ['auto', 'online', 'offline'],
  onlineProvider: ['google', 'deepl'],
};

const LANG_RE = /^[a-z]{2,3}(-[A-Za-z]{2,4})?$/;

/** Bilinmeyen anahtarları atar, tipleri ve değer aralıklarını doğrular. Hatalı alanlar sessizce yok sayılmaz, hata fırlatılır. */
export function validatePatch(patch) {
  if (!patch || typeof patch !== 'object' || Array.isArray(patch)) {
    throw new ConfigError('Ayar güncellemesi bir JSON nesnesi olmalı');
  }
  const clean = {};
  for (const [key, value] of Object.entries(patch)) {
    if (!(key in DEFAULTS)) throw new ConfigError(`Bilinmeyen ayar: ${key}`);
    const expected = typeof DEFAULTS[key];
    if (typeof value !== expected) throw new ConfigError(`${key} için ${expected} bekleniyordu`);
    if (ENUMS[key] && !ENUMS[key].includes(value)) {
      throw new ConfigError(`${key} şunlardan biri olmalı: ${ENUMS[key].join(', ')}`);
    }
    if ((key === 'targetLanguage' || key === 'alternateLanguage') && !LANG_RE.test(value)) {
      throw new ConfigError(`${key} geçerli bir dil kodu değil: ${value}`);
    }
    if (expected === 'number' && (!Number.isFinite(value) || value < 0)) {
      throw new ConfigError(`${key} negatif olmayan bir sayı olmalı`);
    }
    if (key === 'port' && (!Number.isInteger(value) || value < 1024 || value > 65535)) {
      throw new ConfigError('port 1024-65535 arasında bir tam sayı olmalı');
    }
    clean[key] = typeof value === 'string' ? value.trim() : value;
  }
  return clean;
}

export class ConfigError extends Error {
  constructor(message) {
    super(message);
    this.name = 'ConfigError';
    this.status = 400;
  }
}

export class Config extends EventEmitter {
  constructor(file) {
    super();
    this.file = file;
    this.data = { ...DEFAULTS };
  }

  async load() {
    const stored = await readJson(this.file, null);
    if (stored === null) {
      await this.save();
      return this;
    }
    // Elle düzenlenmiş dosyadaki hatalı alanlar tüm ayarları bozmasın: alan alan doğrula.
    for (const [key, value] of Object.entries(stored)) {
      try {
        Object.assign(this.data, validatePatch({ [key]: value }));
      } catch (err) {
        console.warn(`[uyarı] config.json: ${err.message} (varsayılan kullanılıyor)`);
      }
    }
    return this;
  }

  get() {
    return { ...this.data };
  }

  /** Dışarıya (UI'ye) gönderilecek hali: API anahtarı maskelenir. */
  publicView() {
    const view = this.get();
    view.deeplApiKey = view.deeplApiKey ? '••••' + view.deeplApiKey.slice(-4) : '';
    view.hasDeeplApiKey = Boolean(this.data.deeplApiKey);
    return view;
  }

  async update(patch) {
    const clean = validatePatch(patch);
    // UI maskelenmiş anahtarı geri gönderirse gerçek anahtarı ezmeyelim.
    if (typeof clean.deeplApiKey === 'string' && clean.deeplApiKey.startsWith('••••')) {
      delete clean.deeplApiKey;
    }
    Object.assign(this.data, clean);
    await this.save();
    this.emit('change', this.get());
    return this.get();
  }

  async save() {
    await writeJsonAtomic(this.file, this.data);
  }
}
