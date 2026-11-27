import { readJson, writeJsonAtomic } from './jsonfile.js';

/** Son çeviriler; veritabanı yerine küçük bir JSON dosyası. Yazmalar birleştirilir (debounce). */
export class History {
  constructor({ file, limit = 100 }) {
    this.file = file;
    this.limit = limit;
    this.items = [];
    this.saveTimer = null;
  }

  async load() {
    const data = await readJson(this.file, { items: [] });
    this.items = Array.isArray(data.items) ? data.items.slice(0, this.limit) : [];
    return this;
  }

  setLimit(limit) {
    this.limit = limit;
    if (this.items.length > limit) {
      this.items.length = limit;
      this._scheduleSave();
    }
  }

  add(entry) {
    if (!this.limit) return null;
    const item = { id: `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`, time: new Date().toISOString(), ...entry };
    // Aynı metin art arda çevrilirse tekrar eklemeyelim.
    const top = this.items[0];
    if (top && top.text === item.text && top.to === item.to) this.items.shift();
    this.items.unshift(item);
    if (this.items.length > this.limit) this.items.length = this.limit;
    this._scheduleSave();
    return item;
  }

  list() {
    return this.items;
  }

  clear() {
    this.items = [];
    this._scheduleSave();
  }

  _scheduleSave() {
    clearTimeout(this.saveTimer);
    this.saveTimer = setTimeout(() => this.flush(), 1500);
    this.saveTimer.unref();
  }

  async flush() {
    clearTimeout(this.saveTimer);
    await writeJsonAtomic(this.file, { items: this.items }).catch((err) => console.warn('[uyarı] Geçmiş kaydedilemedi:', err.message));
  }
}
