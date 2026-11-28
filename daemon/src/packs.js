import { lightFetch } from './http-client.js';
import { EventEmitter } from 'node:events';
import { createHash } from 'node:crypto';
import { createWriteStream } from 'node:fs';
import fs from 'node:fs/promises';
import path from 'node:path';
import { Readable, Transform } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import { readJson, writeJsonAtomic } from './jsonfile.js';
import { AppError, badRequest, notFound } from './errors.js';

/**
 * Dil paketleri = Mozilla'nın Firefox çevirisinde kullandığı Bergamot modelleri.
 * Katalog Firefox Remote Settings'ten okunur; kurulu paketler packs.json dosyasında tutulur.
 *
 * Paket klasörü yapısı (Mozilla veya özel paket fark etmez):
 *   <klasör>/pack.json   { from, to, version, files: { model, lex, vocab | srcvocab+trgvocab }, config? }
 *   <klasör>/<dosyalar>  (düz ya da .gz sıkıştırılmış)
 */

const RS_BASE = 'https://firefox.settings.services.mozilla.com/v1';
const RS_RECORDS = `${RS_BASE}/buckets/main/collections/translations-models/records`;
const CATALOG_TTL_MS = 60 * 60 * 1000;
/** Dil kodu: "tr", "en" ya da yazı sistemi alt etiketli "zh-Hans" / "zh-Hant". */
const LANG = '[a-z]{2,3}(?:-[A-Z][a-z]{3})?';
const PAIR_RE = new RegExp(`^${LANG}$`);
const PACK_ID_RE = new RegExp(`^(${LANG})-(${LANG})$`);

/** "en-zh-Hans" → ["en", "zh-Hans"]; geçersizse null. */
export function parsePairId(id) {
  const m = PACK_ID_RE.exec(String(id));
  return m ? [m[1], m[2]] : null;
}

export const FILE_TYPES = ['model', 'lex', 'vocab', 'srcvocab', 'trgvocab'];

export function pairId(from, to) {
  return `${from}-${to}`;
}

/** "2.1a1" → [2, 1, -1, 1]; ön sürümler (a/b) kararlı sürümden küçük sayılır. */
export function parseVersion(v) {
  const m = /^(\d+)\.(\d+)(?:([ab])(\d*))?$/.exec(String(v));
  if (!m) return [0, 0, -2, 0];
  return [Number(m[1]), Number(m[2]), m[3] ? (m[3] === 'a' ? -2 : -1) : 0, Number(m[4] || 0)];
}

export function compareVersions(a, b) {
  const pa = parseVersion(a);
  const pb = parseVersion(b);
  for (let i = 0; i < pa.length; i++) if (pa[i] !== pb[i]) return pa[i] - pb[i];
  return 0;
}

/** Masaüstü Firefox kararlı sürümünde de gösterilen kayıtlar. */
function isReleaseRecord(r) {
  const f = (r.filter_expression || '').trim();
  return f === '' || f === "env.appinfo.OS != 'Android' || env.channel != 'release'";
}

function isDesktopRecord(r) {
  return !(r.filter_expression || '').includes("env.appinfo.OS == 'Android'");
}

function hasAllFiles(files) {
  return Boolean(files.model && files.lex && (files.vocab || (files.srcvocab && files.trgvocab)));
}

/** Remote Settings kayıtlarını dil çifti başına tek (en uygun) sürüme indirger. */
export function buildCatalog(records, attachmentsBase) {
  const groups = new Map(); // "en-tr@1.0" → { from, to, version, release, files }
  for (const r of records) {
    if (!FILE_TYPES.includes(r.fileType) || !r.attachment || !isDesktopRecord(r)) continue;
    const key = `${pairId(r.fromLang, r.toLang)}@${r.version}`;
    let g = groups.get(key);
    if (!g) {
      g = { from: r.fromLang, to: r.toLang, version: r.version, release: true, files: {} };
      groups.set(key, g);
    }
    g.release &&= isReleaseRecord(r);
    g.files[r.fileType] = {
      name: r.attachment.filename || r.name,
      url: new URL(r.attachment.location, attachmentsBase).href,
      sha256: r.attachment.hash,
      size: r.attachment.size,
    };
  }

  const best = new Map();
  for (const g of groups.values()) {
    if (!hasAllFiles(g.files)) continue;
    const id = pairId(g.from, g.to);
    const cur = best.get(id);
    // Kararlı kayıtlar deneysel olanlardan önce gelir; sonra yüksek sürüm kazanır.
    if (!cur || (g.release && !cur.release) || (g.release === cur.release && compareVersions(g.version, cur.version) > 0)) {
      best.set(id, g);
    }
  }

  return [...best.values()]
    .map((g) => {
      if (g.files.vocab) {
        delete g.files.srcvocab;
        delete g.files.trgvocab;
      }
      return {
        id: pairId(g.from, g.to),
        from: g.from,
        to: g.to,
        version: g.version,
        experimental: !g.release,
        size: Object.values(g.files).reduce((n, f) => n + f.size, 0),
        files: g.files,
      };
    })
    .sort((a, b) => a.id.localeCompare(b.id));
}

export class PackManager extends EventEmitter {
  constructor({ packsFile, packsDir, fetchImpl = lightFetch }) {
    super();
    this.packsFile = packsFile;
    this.packsDir = packsDir;
    this.fetch = fetchImpl;
    this.packs = new Map(); // id → kayıt
    this.installing = new Map(); // id → Promise
    this.progress = new Map(); // id → { received, total }
    this._catalog = null;
    this._catalogAt = 0;
  }

  async load() {
    const stored = await readJson(this.packsFile, { packs: [] });
    this.packs.clear();
    for (const p of stored.packs || []) {
      try {
        const pack = await this._readPackDir(p.dir, p.source || 'custom');
        this.packs.set(pack.id, pack);
      } catch (err) {
        console.warn(`[uyarı] Paket yüklenemedi (${p.id || p.dir}): ${err.message}`);
      }
    }
    await this._scanDropIns();
    await this._save();
    return this;
  }

  /** packsDir altına elle bırakılmış, packs.json'da olmayan paket klasörlerini bulur. */
  async _scanDropIns() {
    const entries = await fs.readdir(this.packsDir, { withFileTypes: true }).catch(() => []);
    for (const e of entries) {
      if (!e.isDirectory() || e.name.startsWith('.')) continue;
      const dir = path.join(this.packsDir, e.name);
      if ([...this.packs.values()].some((p) => p.dir === dir)) continue;
      try {
        const pack = await this._readPackDir(dir, 'custom');
        if (!this.packs.has(pack.id)) {
          this.packs.set(pack.id, pack);
          console.log(`[paket] Özel paket bulundu: ${pack.id} (${dir})`);
        }
      } catch {
        // pack.json olmayan klasörler (ör. yarım kalmış indirme) yok sayılır.
      }
    }
  }

  async _readPackDir(dir, source) {
    if (!dir || !path.isAbsolute(dir)) throw new Error('Paket klasörü mutlak bir yol olmalı');
    const meta = await readJson(path.join(dir, 'pack.json'), null);
    if (!meta) throw new Error(`${dir}/pack.json bulunamadı`);
    if (!PAIR_RE.test(meta.from) || !PAIR_RE.test(meta.to)) throw new Error('pack.json: from/to geçerli dil kodu değil');
    const files = meta.files || {};
    if (!hasAllFiles(files)) throw new Error('pack.json: files içinde model, lex ve vocab (ya da srcvocab+trgvocab) olmalı');
    for (const t of FILE_TYPES) {
      if (!files[t]) continue;
      if (path.basename(files[t]) !== files[t]) throw new Error(`pack.json: ${t} dosya adı klasör içermemeli`);
      await fs.access(path.join(dir, files[t]));
    }
    return {
      id: pairId(meta.from, meta.to),
      from: meta.from,
      to: meta.to,
      version: String(meta.version || 'custom'),
      source: meta.source || source,
      dir,
      files,
      config: meta.config && typeof meta.config === 'object' ? meta.config : {},
    };
  }

  async _save() {
    const packs = [...this.packs.values()].map(({ id, from, to, version, source, dir }) => ({ id, from, to, version, source, dir }));
    await writeJsonAtomic(this.packsFile, { packs });
  }

  list() {
    return [...this.packs.values()].map((p) => ({ ...p }));
  }

  get(from, to) {
    return this.packs.get(pairId(from, to)) || null;
  }

  sourceLanguages() {
    return [...new Set([...this.packs.values()].map((p) => p.from))];
  }

  /** Doğrudan paket yoksa İngilizce üzerinden iki aşamalı (pivot) çeviri yolu arar. */
  route(from, to) {
    if (from === to) return [];
    const direct = this.get(from, to);
    if (direct) return [direct];
    if (from !== 'en' && to !== 'en') {
      const a = this.get(from, 'en');
      const b = this.get('en', to);
      if (a && b) return [a, b];
    }
    return null;
  }

  async catalog({ refresh = false } = {}) {
    if (!refresh && this._catalog && Date.now() - this._catalogAt < CATALOG_TTL_MS) return this._catalog;
    try {
      const [server, records] = await Promise.all([
        this._getJson(`${RS_BASE}/`),
        this._getJson(RS_RECORDS),
      ]);
      const base = server?.capabilities?.attachments?.base_url;
      if (!base) throw new Error('Ek dosya adresi alınamadı');
      this._catalog = buildCatalog(records.data || [], base);
      this._catalogAt = Date.now();
      return this._catalog;
    } catch (err) {
      if (this._catalog) return this._catalog;
      throw new AppError(`Paket kataloğu alınamadı (internet gerekli): ${err.message}`, { status: 502, code: 'catalog_failed' });
    }
  }

  async _getJson(url) {
    const res = await this.fetch(url, { signal: AbortSignal.timeout(15000) });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    return res.json();
  }

  status() {
    return {
      installed: this.list().map(({ dir, files, config, ...rest }) => rest),
      installing: [...this.progress.entries()].map(([id, p]) => ({ id, ...p })),
    };
  }

  async install(from, to) {
    if (!PAIR_RE.test(from) || !PAIR_RE.test(to)) throw badRequest('Geçersiz dil kodu');
    const id = pairId(from, to);
    if (this.installing.has(id)) return this.installing.get(id);
    const job = this._install(id).finally(() => {
      this.installing.delete(id);
      this.progress.delete(id);
    });
    this.installing.set(id, job);
    return job;
  }

  async _install(id) {
    const entry = (await this.catalog()).find((c) => c.id === id);
    if (!entry) throw notFound(`Katalogda ${id} paketi yok`, 'pack_not_found');

    const dir = path.join(this.packsDir, id);
    const tmpDir = path.join(this.packsDir, `.${id}.partial`);
    await fs.rm(tmpDir, { recursive: true, force: true });
    await fs.mkdir(tmpDir, { recursive: true });

    const progress = { received: 0, total: entry.size };
    this.progress.set(id, progress);
    this.emit('progress', { id, ...progress });

    try {
      const files = {};
      for (const [type, f] of Object.entries(entry.files)) {
        await this._download(f, path.join(tmpDir, f.name), (n) => {
          progress.received += n;
          this.emit('progress', { id, ...progress });
        });
        files[type] = f.name;
      }
      await writeJsonAtomic(path.join(tmpDir, 'pack.json'), {
        from: entry.from,
        to: entry.to,
        version: entry.version,
        source: 'mozilla',
        files,
      });
      await fs.rm(dir, { recursive: true, force: true });
      await fs.rename(tmpDir, dir);
    } catch (err) {
      await fs.rm(tmpDir, { recursive: true, force: true });
      throw err instanceof AppError ? err : new AppError(`${id} indirilemedi: ${err.message}`, { status: 502, code: 'download_failed' });
    }

    const pack = await this._readPackDir(dir, 'mozilla');
    this.packs.set(id, pack);
    await this._save();
    this.emit('change', this.status());
    return pack;
  }

  async _download(file, dest, onChunk) {
    const res = await this.fetch(file.url, { signal: AbortSignal.timeout(10 * 60 * 1000) });
    if (!res.ok) throw new Error(`HTTP ${res.status} (${file.name})`);
    const hash = createHash('sha256');
    const meter = new Transform({
      transform(chunk, _enc, cb) {
        hash.update(chunk);
        onChunk(chunk.length);
        cb(null, chunk);
      },
    });
    // lightFetch Node akışı verir; fetch uyumlu bir sahte (testler) Web akışı verebilir.
    const source = res.stream ?? Readable.fromWeb(res.body);
    await pipeline(source, meter, createWriteStream(dest));
    const digest = hash.digest('hex');
    if (file.sha256 && digest !== file.sha256) {
      throw new Error(`${file.name} doğrulanamadı (sha256 uyuşmuyor)`);
    }
  }

  async remove(id) {
    const pack = this.packs.get(id);
    if (!pack) throw notFound(`${id} paketi kurulu değil`, 'pack_not_found');
    this.packs.delete(id);
    // Yalnızca kendi paket klasörümüzdekileri sileriz; başka yerdeki özel paketlerin yalnızca kaydı kaldırılır.
    const rel = path.relative(this.packsDir, pack.dir);
    if (rel && !rel.startsWith('..') && !path.isAbsolute(rel)) {
      await fs.rm(pack.dir, { recursive: true, force: true });
    }
    await this._save();
    this.emit('change', this.status());
    return { id, removed: true };
  }
}
