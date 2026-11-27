import { EventEmitter } from 'node:events';
import { watch } from 'node:fs';
import path from 'node:path';
import { readJson, writeJsonAtomic } from './jsonfile.js';
import { badRequest, notFound } from './errors.js';

/**
 * İsteğe bağlı özellikler ("eklentiler") için tek açma/kapama kaynağı: <configDir>/plugins.json
 *
 *   {
 *     "dictionary": { "enabled": false },
 *     "tray":       { "enabled": false },
 *     "ocr":        { "enabled": false, "languages": "eng+tur" }
 *   }
 *
 * Kurallar:
 * - Hepsi varsayılan olarak KAPALI. Kapalı eklentinin kodu yüklenmez, süreci başlatılmaz.
 * - Dosyadaki bilinmeyen anahtarlar ve eklentiye özgü alanlar korunur (her eklenti kendi şemasını yönetir).
 * - Dosya elle (ya da başka bir araçla) değiştirilirse daemon değişikliği algılar ve uygular.
 */
export const PLUGIN_DEFAULTS = Object.freeze({
  dictionary: { enabled: false },
  tray: { enabled: false },
  ocr: { enabled: false, languages: 'eng+tur' },
});

export const PLUGIN_INFO = Object.freeze({
  dictionary: 'Tek kelimelik seçimlerde kelime türü ve eş anlamlılarını gösterir (yalnız çevrimiçi).',
  tray: 'Sistem tepsisinde simge gösterir (KDE/StatusNotifierItem).',
  ocr: 'Ekranın seçilen bölgesindeki yazıyı tanıyıp çevirir (tesseract gerekir).',
});

const NAME_RE = /^[a-z][a-z0-9-]{0,31}$/;

export class PluginManager extends EventEmitter {
  constructor(file) {
    super();
    this.file = file;
    this.data = {};
    this.watcher = null;
    this.selfWriteAt = 0;
    this.reloadTimer = null;
  }

  async load() {
    const stored = await readJson(this.file, {});
    this.data = normalize(stored);
    if (JSON.stringify(stored) !== JSON.stringify(this.data)) await this._save();
    return this;
  }

  /** Dosyayı izle (inotify; yoklama yok, boşta kaynak harcamaz). */
  watch() {
    if (this.watcher) return;
    const dir = path.dirname(this.file);
    const base = path.basename(this.file);
    try {
      this.watcher = watch(dir, { persistent: false }, (_ev, name) => {
        if (name !== base || Date.now() - this.selfWriteAt < 500) return;
        clearTimeout(this.reloadTimer);
        this.reloadTimer = setTimeout(() => this._reload(), 200);
      });
    } catch (err) {
      console.warn('[eklenti] plugins.json izlenemiyor:', err.message);
    }
  }

  async _reload() {
    const before = JSON.stringify(this.data);
    this.data = normalize(await readJson(this.file, {}));
    if (JSON.stringify(this.data) !== before) {
      console.log('[eklenti] plugins.json dışarıdan değişti, uygulanıyor');
      this.emit('change', this.list());
    }
  }

  isEnabled(name) {
    return this.data[name]?.enabled === true;
  }

  get(name) {
    return this.data[name] ? { ...this.data[name] } : null;
  }

  list() {
    return Object.entries(this.data).map(([name, cfg]) => ({
      name,
      description: PLUGIN_INFO[name] || '',
      known: name in PLUGIN_DEFAULTS,
      ...cfg,
    }));
  }

  async update(name, patch) {
    if (!NAME_RE.test(name)) throw badRequest('Geçersiz eklenti adı');
    if (!(name in this.data)) throw notFound(`Bilinmeyen eklenti: ${name}`);
    if (!patch || typeof patch !== 'object' || Array.isArray(patch)) throw badRequest('Eklenti ayarı bir JSON nesnesi olmalı');
    if ('enabled' in patch && typeof patch.enabled !== 'boolean') throw badRequest('enabled true/false olmalı');
    for (const [k, v] of Object.entries(patch)) {
      const def = PLUGIN_DEFAULTS[name]?.[k];
      if (def !== undefined && typeof v !== typeof def) throw badRequest(`${name}.${k} için ${typeof def} bekleniyordu`);
    }
    this.data[name] = { ...this.data[name], ...patch };
    await this._save();
    this.emit('change', this.list());
    return this.get(name);
  }

  async _save() {
    this.selfWriteAt = Date.now();
    await writeJsonAtomic(this.file, this.data);
  }

  close() {
    this.watcher?.close();
    clearTimeout(this.reloadTimer);
  }
}

function normalize(stored) {
  const out = {};
  const src = stored && typeof stored === 'object' && !Array.isArray(stored) ? stored : {};
  for (const [name, def] of Object.entries(PLUGIN_DEFAULTS)) {
    const cur = src[name] && typeof src[name] === 'object' ? src[name] : {};
    out[name] = { ...def, ...cur, enabled: cur.enabled === true };
  }
  // Başka araçların eklediği eklentileri silme.
  for (const [name, cfg] of Object.entries(src)) {
    if (!(name in out) && NAME_RE.test(name) && cfg && typeof cfg === 'object') out[name] = { ...cfg, enabled: cfg.enabled === true };
  }
  return out;
}
