import { fork } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { AppError } from '../errors.js';
import { parsePairId } from '../packs.js';

const CHILD_PATH = fileURLToPath(new URL('./bergamot-child.cjs', import.meta.url));

/**
 * Aynı anda bellekte tutulacak model sayısı. WASM belleği hiç küçülmediği için modelleri sık sık
 * atıp yeniden yüklemek belleği azaltmaz, parçalanmayla büyütür. İki yön (en→tr, tr→en) birlikte
 * tutulduğunda alt süreç ~400 MB'ta sabit kalır. Asıl tasarruf: boşta alt süreç tamamen kapanır.
 * Pivot çeviride (ör. de→en→tr) yoldaki modeller her zaman birlikte tutulur.
 */
const MAX_LOADED_MODELS = 2;

/**
 * Mozilla Bergamot (Marian) motoru, WASM olarak ayrı bir alt süreçte çalışır.
 * - Model ilk çeviride yüklenir (tembel yükleme).
 * - Belirli süre kullanılmazsa alt süreç kapatılır → model belleği tamamen işletim sistemine döner.
 */
export class BergamotEngine {
  constructor({ idleSeconds = 60 } = {}) {
    this.idleSeconds = idleSeconds;
    this.worker = null;
    this.ready = null;
    this.loaded = new Map(); // "from-to" → son kullanım zamanı
    this.pending = new Map();
    this.seq = 0;
    this.queue = Promise.resolve();
    this.idleTimer = null;
  }

  setIdleSeconds(s) {
    this.idleSeconds = s;
    this._armIdle();
  }

  get isLoaded() {
    return Boolean(this.worker);
  }

  loadedModels() {
    return [...this.loaded.keys()];
  }

  /** Paket yolu (tek ya da pivot) üzerinden çeviri yapar. Çağrılar sıraya alınır. */
  translate(route, text) {
    const run = () => this._translate(route, text);
    const result = this.queue.then(run, run);
    this.queue = result.catch(() => {});
    return result;
  }

  async _translate(route, text) {
    clearTimeout(this.idleTimer);
    try {
      await this._ensureWorker();
      for (const pack of route) await this._ensureModel(pack, route);
      const [res] = await this._call('translate', {
        models: route.map((p) => ({ from: p.from, to: p.to })),
        texts: [{ text, html: false }],
      });
      return res.target.text;
    } finally {
      this._armIdle();
    }
  }

  _armIdle() {
    clearTimeout(this.idleTimer);
    if (!this.worker || !this.idleSeconds) return;
    this.idleTimer = setTimeout(() => this.unload(), this.idleSeconds * 1000);
    this.idleTimer.unref();
  }

  async unload() {
    clearTimeout(this.idleTimer);
    const w = this.worker;
    this.worker = null;
    this.ready = null;
    this.loaded.clear();
    for (const { reject } of this.pending.values()) reject(new AppError('Çevrimdışı motor kapatıldı', { code: 'engine_stopped' }));
    this.pending.clear();
    if (w && w.exitCode === null) {
      const exited = new Promise((r) => w.once('exit', r));
      w.kill('SIGTERM');
      await exited;
    }
  }

  /** Paket silindiğinde/güncellendiğinde modelini bellekten düşür. */
  async forget(id) {
    if (!this.loaded.has(id) || !this.worker) return;
    const [from, to] = parsePairId(id) ?? [];
    await this._call('freeTranslationModel', { from, to }).catch(() => {});
    this.loaded.delete(id);
  }

  _ensureWorker() {
    if (this.ready) return this.ready;
    // 'advanced' serileştirme ArrayBuffer'ları kopyalayarak taşır (JSON yerine structured clone).
    // execArgv: [] → daemon `--jitless` çalışsa bile alt süreç JIT ve WebAssembly ile çalışır (Bergamot WASM'dır).
    const worker = fork(CHILD_PATH, [], { execArgv: [], serialization: 'advanced', stdio: ['ignore', 'inherit', 'inherit', 'ipc'] });
    this.worker = worker;
    worker.on('message', ({ id, result, error }) => {
      const p = this.pending.get(id);
      if (!p) return;
      this.pending.delete(id);
      if (error) p.reject(new AppError(`Çevrimdışı motor hatası: ${error.message}`, { code: 'engine_error' }));
      else p.resolve(result);
    });
    const fail = (err) => {
      if (this.worker !== worker) return;
      console.error('[bergamot] worker hatası:', err);
      this.unload();
    };
    worker.on('error', fail);
    worker.on('exit', (code, signal) => {
      if (this.worker === worker) fail(new Error(`alt süreç beklenmedik şekilde kapandı (kod ${code}, sinyal ${signal})`));
    });
    this.ready = this._call('initialize', { cacheSize: 0 }).catch((err) => {
      this.unload();
      throw err;
    });
    return this.ready;
  }

  async _ensureModel(pack, route) {
    if (this.loaded.has(pack.id)) {
      this.loaded.set(pack.id, Date.now());
      return;
    }
    // Yolda olmayan, en uzun süredir kullanılmayan modelleri at.
    const keep = new Set(route.map((p) => p.id));
    const evictable = () => [...this.loaded.entries()].filter(([id]) => !keep.has(id)).sort((a, b) => a[1] - b[1]);
    while (this.loaded.size >= Math.max(MAX_LOADED_MODELS, route.length) && evictable().length) {
      await this.forget(evictable()[0][0]);
    }

    const f = pack.files;
    const file = (name) => path.join(pack.dir, name);
    // Dosyaları alt süreç kendisi okur (bkz. bergamot-child.cjs); burada yalnızca yollar gönderilir.
    const paths = {
      model: file(f.model),
      lex: file(f.lex),
      vocabs: f.vocab ? [file(f.vocab)] : [file(f.srcvocab), file(f.trgvocab)],
    };

    const config = {
      // "intgemm.alphas" modelleri ön-nicelenmiş; diğer int8 modeller shiftAll ile çalışır.
      'gemm-precision': f.model.includes('alphas') ? 'int8shiftAlphaAll' : 'int8shiftAll',
      ...pack.config,
    };

    await this._call('loadTranslationModel', [{ from: pack.from, to: pack.to }, { paths, config }]);
    this.loaded.set(pack.id, Date.now());
  }

  _call(name, args) {
    const list = Array.isArray(args) ? args : [args];
    return new Promise((resolve, reject) => {
      if (!this.worker) return reject(new AppError('Çevrimdışı motor çalışmıyor', { code: 'engine_stopped' }));
      const id = ++this.seq;
      this.pending.set(id, { resolve, reject });
      this.worker.send({ id, name, args: list });
    });
  }
}
