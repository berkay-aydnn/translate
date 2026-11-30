#!/usr/bin/env node
/**
 * Node (JS) ve Rust çeviri daemon'larını yan yana çalıştırıp HTTP API, SSE,
 * disk dosyaları, CLI çıktıları ve Rust dayanıklılık senaryolarını sınar.
 *
 * Kullanım:
 *   node rust/tests/compat.mjs
 *
 * Kurallar:
 * - Yalnız geçici TRANSLATE_APP_HOME ve 27981/27982 (+ dayanıklılık için 27983-27986) portları kullanılır.
 * - ~/.config/translate ve ~/.local/share/translate'e ASLA yazılmaz (paketler yalnız okunup kopyalanır).
 * - Çeviriler yalnız engine:"offline" ile yapılır; Google/Mozilla'ya hiç istek atılmaz.
 * - Pano/bildirim/pencere açılmaz (DISPLAY ve WAYLAND_DISPLAY temizlenir).
 */
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_ROOT = path.resolve(__dirname, '..', '..');
// Node sürümü depodan kaldırıldı; karşılaştırma referansı git geçmişinden geçici dizine açılır.
const JS_REF = 'b324596';
const JS_ROOT = fs.mkdtempSync(path.join(os.tmpdir(), 'translate-compat-js-'));
{
  const tar = spawnSync('git', ['archive', JS_REF, 'daemon', 'plugins'], { cwd: REPO_ROOT, maxBuffer: 64 << 20 });
  assert.equal(tar.status, 0, `Node referansı (${JS_REF}) git geçmişinde yok: ${tar.stderr}`);
  const x = spawnSync('tar', ['-x', '-C', JS_ROOT], { input: tar.stdout });
  assert.equal(x.status, 0, `Node referansı açılamadı: ${x.stderr}`);
}
const JS_CLI = path.join(JS_ROOT, 'daemon', 'bin', 'translate-cli.js');
const RUST_CLI = path.join(REPO_ROOT, 'rust', 'target', 'release', 'translate-cli');
const SOURCE_PACKS = path.join(os.homedir(), '.local', 'share', 'translate', 'packs');

const PORT_JS = 27981;
const PORT_RUST = 27982;
const PORT_RES_BASE = 27983;

/**
 * Kabul edilen, gerekçeli farklar listesi.
 * Yeni bir fark gerçek bir hata ise burada listelenmez, Rust kodunda düzeltilir.
 */
export const ACCEPTED_DIFFS = {
  version: 'daemon/package.json 0.1.0, rust/Cargo.toml 0.2.0 (sürüm numarası normalleştirilir).',
  translationText: 'JS Bergamot WASM, Rust yerel fxtranslate kullanır; çeviri metni birebir aynı olmak zorunda değil.',
  runtimeMetrics: 'pid, ms, uptimeSeconds, memoryMB, history id/time, geçici ev dizini çalışma anı değerleridir.',
  dropInPackOrder: 'JS readdir dosya sistemi sırasıyla, Rust alfabetik sırayla drop-in paketleri tarar (packs listesi küme olarak karşılaştırılır).',
  maxConnections: 'Rust sunucusu DoS koruması için 64 eşzamanlı bağlantı sınırıyla 503 busy döndürür; JS sınırsızdır.',
  bodyTooLarge: 'JS server.js >1MB gövdede req.destroy() çağrısını send(413) yazamadan yaptığı için soketi 0 baytla kapatır; Rust 413 too_large JSON yanıtını temiz biçimde iletir.',
  nullFromField: 'POST /v1/translate gövdesinde from:null gönderilince JS destructuring varsayılanı (from="auto") yalnız undefined için çalıştığından null metne dönüşür (503 no_pack); Rust from:null değerini to:null/engine:null ile tutarlı biçimde "auto" sayar.',
  dictionaryText: 'Sözlük eklentisinin verisi resmî olmayan Google uç noktasındandı; Rust açıklaması kullanılamadığını söyler.',
  googleApiKey: 'Dağıtılan sürümde resmî olmayan Google uç noktası yok; Google Cloud kullanıcının anahtarıyla çalışır. Rust ayarlarında ve config görünümünde googleApiKey (deeplApiKey ardından) ile hasGoogleApiKey (en sonda) bulunur, JS\'te yoktur.',
  statusOnline: 'Rust status.online, seçili sağlayıcının anahtarı yoksa ya da engine offline ise false döner (çevrimiçi çeviri yapılamaz); JS anahtarsız uç noktayı kullandığından true der.',
  onlyRustNoApiKey: 'engine:"online" ve anahtar yokken Rust 400 no_api_key döner; JS anahtarsız uç noktaya istek atacağından yalnız Rust sınanır.',
  setupCommand: 'translate-cli setup yalnız Rust sürümünde var (paketli kurulumda kullanıcı servisi, kısayol ve KWin kuralı; JS bunu scripts/install-linux.sh ile yapardı). Yardım metnindeki iki setup satırı karşılaştırmadan önce çıkarılır.',
  ocrDisabledMessage: 'Kısayoldan bildirim olarak da gösterildiği için kapalı OCR eklentisinin iletisi Rust\'ta nereden açılacağını söyler (kod ve durum aynı).',
  shortcutRoutes: '/v1/shortcuts*, /v1/ocr/languages ve SSE "shortcuts" olayı yalnız Rust sürümünde var; e2e.rs sahte araçlarla sınar.',
  cliDaemonStart: 'ensureDaemon test edilmez; tüm uyumluluk testleri önceden başlatılmış daemon üstünden yürür.',
};

const children = new Set();
const tempDirs = [JS_ROOT];
let passed = 0;
let failed = 0;
const failures = [];

function cleanupAll() {
  for (const child of children) {
    try {
      if (child.exitCode === null && child.signalCode === null) {
        child.kill('SIGKILL');
      }
    } catch {}
  }
  children.clear();
  for (const dir of tempDirs) {
    try {
      fs.rmSync(dir, { recursive: true, force: true });
    } catch {}
  }
  tempDirs.length = 0;
}

process.on('exit', cleanupAll);
for (const sig of ['SIGINT', 'SIGTERM']) {
  process.on(sig, () => {
    cleanupAll();
    process.exit(130);
  });
}

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

function mkTempHome(prefix, copyPacks = true) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), `translate-compat-${prefix}-`));
  tempDirs.push(dir);
  const packsDst = path.join(dir, 'data', 'packs');
  fs.mkdirSync(path.join(dir, 'config'), { recursive: true });
  fs.mkdirSync(packsDst, { recursive: true });
  if (copyPacks && fs.existsSync(SOURCE_PACKS)) {
    for (const entry of fs.readdirSync(SOURCE_PACKS, { withFileTypes: true })) {
      if (!entry.isDirectory() || entry.name.startsWith('.')) continue;
      fs.cpSync(path.join(SOURCE_PACKS, entry.name), path.join(packsDst, entry.name), { recursive: true });
    }
  }
  return dir;
}

function cleanEnv(home, port) {
  const env = { ...process.env };
  env.TRANSLATE_APP_HOME = home;
  env.TRANSLATE_APP_PORT = String(port);
  // Gerçek pano/pencere/bildirim araçlarına dokunulmasın.
  env.DISPLAY = '';
  env.WAYLAND_DISPLAY = '';
  // Gerçek masaüstünün kısayollarına hiç sorulmasın.
  env.XDG_CURRENT_DESKTOP = '';
  return env;
}

function spawnDaemon(kind, home, port) {
  const cmd = kind === 'js' ? process.execPath : RUST_CLI;
  const args = kind === 'js' ? [JS_CLI, 'daemon'] : ['daemon'];
  const child = spawn(cmd, args, {
    env: cleanEnv(home, port),
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  children.add(child);
  let stdout = '';
  let stderr = '';
  child.stdout.on('data', (d) => { stdout += d.toString('utf8'); });
  child.stderr.on('data', (d) => { stderr += d.toString('utf8'); });
  child.on('exit', () => children.delete(child));
  return {
    kind,
    home,
    port,
    child,
    get stdout() { return stdout; },
    get stderr() { return stderr; },
  };
}

async function waitHealthy(daemon, timeoutMs = 10000) {
  const end = Date.now() + timeoutMs;
  while (Date.now() < end) {
    if (daemon.child.exitCode !== null) {
      throw new Error(`${daemon.kind} daemon erken kapandı (code=${daemon.child.exitCode}):\nSTDOUT:\n${daemon.stdout}\nSTDERR:\n${daemon.stderr}`);
    }
    try {
      const r = await rawHttp(daemon.port, 'GET', '/v1/health');
      if (r.status === 200) return;
    } catch {}
    await sleep(50);
  }
  throw new Error(`${daemon.kind} daemon ${timeoutMs}ms içinde hazır olmadı:\nSTDERR:\n${daemon.stderr}`);
}

async function stopDaemon(daemon, signal = 'SIGTERM') {
  if (!daemon || daemon.child.exitCode !== null || daemon.child.signalCode !== null) return;
  const exited = new Promise((resolve) => {
    daemon.child.once('exit', (code, sig) => resolve({ code, sig }));
  });
  daemon.child.kill(signal);
  const res = await Promise.race([exited, sleep(4000).then(() => null)]);
  if (!res) {
    daemon.child.kill('SIGKILL');
    await exited;
  }
}

function rawHttp(port, method, reqPath, { headers = {}, body = undefined, host = undefined, timeoutMs = 30000 } = {}) {
  return new Promise((resolve, reject) => {
    const payload = body === undefined ? undefined : (Buffer.isBuffer(body) ? body : Buffer.from(body, 'utf8'));
    const hdrs = { ...headers };
    if (host !== undefined) hdrs.Host = host;
    else hdrs.Host = `127.0.0.1:${port}`;
    if (payload !== undefined && hdrs['Content-Length'] === undefined && hdrs['content-length'] === undefined) {
      hdrs['Content-Length'] = payload.length;
    }
    const req = http.request({
      hostname: '127.0.0.1',
      port,
      method,
      path: reqPath,
      headers: hdrs,
      agent: false,
    }, (res) => {
      const chunks = [];
      res.on('data', (c) => chunks.push(c));
      res.on('end', () => {
        const text = Buffer.concat(chunks).toString('utf8');
        let json = null;
        try { json = JSON.parse(text); } catch {}
        resolve({ status: res.statusCode, headers: res.headers, text, json });
      });
    });
    req.setTimeout(timeoutMs, () => {
      req.destroy(new Error(`HTTP timeout (${method} ${reqPath})`));
    });
    req.on('error', reject);
    if (payload !== undefined) req.write(payload);
    req.end();
  });
}

function rawSocketRequest(port, rawBytes, timeoutMs = 5000) {
  return new Promise((resolve, reject) => {
    const sock = net.connect(port, '127.0.0.1');
    const chunks = [];
    let settled = false;
    const done = (err) => {
      if (settled) return;
      settled = true;
      sock.destroy();
      if (err) reject(err);
      else {
        const rawBuf = Buffer.concat(chunks);
        const sep = Buffer.from('\r\n\r\n');
        const idx = rawBuf.indexOf(sep);
        const head = (idx >= 0 ? rawBuf.subarray(0, idx) : rawBuf).toString('utf8');
        let bodyBuf = idx >= 0 ? rawBuf.subarray(idx + 4) : Buffer.alloc(0);
        if (/^transfer-encoding:\s*chunked\b/im.test(head)) {
          const parts = [];
          const crlf = Buffer.from('\r\n');
          let pos = 0;
          while (pos < bodyBuf.length) {
            const nl = bodyBuf.indexOf(crlf, pos);
            if (nl < 0) break;
            const len = parseInt(bodyBuf.subarray(pos, nl).toString('ascii').trim(), 16);
            if (!Number.isFinite(len) || len === 0) break;
            parts.push(bodyBuf.subarray(nl + 2, nl + 2 + len));
            pos = nl + 2 + len + 2;
          }
          bodyBuf = Buffer.concat(parts);
        }
        const body = bodyBuf.toString('utf8');
        const status = Number((head.split('\r\n')[0] || '').split(' ')[1] || 0);
        let json = null;
        try { json = JSON.parse(body); } catch {}
        resolve({ status, head, body, json });
      }
    };
    sock.setTimeout(timeoutMs, () => done(new Error('socket timeout')));
    sock.on('error', (err) => {
      // Sunucu 413/403 sonrası gövdeyi kesip kapatabilir; yanıt geldiyse onu dön.
      if (chunks.length > 0) done();
      else done(err);
    });
    sock.on('data', (c) => chunks.push(c));
    sock.on('end', () => done());
    sock.on('connect', () => {
      sock.write(rawBytes);
    });
  });
}

function openSse(port) {
  return new Promise((resolve, reject) => {
    const events = [];
    const waiters = [];
    const req = http.request({
      hostname: '127.0.0.1',
      port,
      method: 'GET',
      path: '/v1/events',
      headers: { Host: `127.0.0.1:${port}`, Accept: 'text/event-stream' },
      agent: false,
    }, (res) => {
      let buf = '';
      res.setEncoding('utf8');
      res.on('data', (chunk) => {
        buf += chunk;
        let idx;
        while ((idx = buf.indexOf('\n\n')) >= 0) {
          const block = buf.slice(0, idx);
          buf = buf.slice(idx + 2);
          if (!block.trim() || block.startsWith(':')) continue;
          let name = 'message';
          const dataLines = [];
          for (const line of block.split('\n')) {
            if (line.startsWith('event:')) name = line.slice(6).trim();
            else if (line.startsWith('data:')) dataLines.push(line.slice(5).trimStart());
          }
          if (dataLines.length) {
            const ev = { name, data: JSON.parse(dataLines.join('\n')) };
            events.push(ev);
            for (let i = waiters.length - 1; i >= 0; i--) {
              if (waiters[i].pred(ev)) {
                const w = waiters.splice(i, 1)[0];
                w.resolve(ev);
              }
            }
          }
        }
      });
      resolve({
        status: res.statusCode,
        headers: res.headers,
        events,
        waitFor(name, fromIndex = 0, timeoutMs = 5000) {
          for (let i = fromIndex; i < events.length; i++) {
            if (events[i].name === name) return Promise.resolve(events[i]);
          }
          return new Promise((resW, rejW) => {
            const t = setTimeout(() => rejW(new Error(`SSE '${name}' olayı ${timeoutMs}ms içinde gelmedi`)), timeoutMs);
            waiters.push({
              pred: (ev) => ev.name === name,
              resolve: (ev) => { clearTimeout(t); resW(ev); },
            });
          });
        },
        close() {
          res.destroy();
          req.destroy();
        },
      });
    });
    req.on('error', reject);
    req.end();
  });
}

function runCli(kind, home, port, args, { input = undefined, timeoutMs = 30000 } = {}) {
  const cmd = kind === 'js' ? process.execPath : RUST_CLI;
  const fullArgs = kind === 'js' ? [JS_CLI, ...args] : args;
  const r = spawnSync(cmd, fullArgs, {
    env: cleanEnv(home, port),
    input,
    encoding: 'utf8',
    timeout: timeoutMs,
  });
  return { status: r.status, stdout: r.stdout || '', stderr: r.stderr || '' };
}

/**
 * Normalleştirme: yalnızca izinli çalışma anı alanlarını (pid, ms, zaman, sürüm, bellek, çeviri metni, ev yolu)
 * maskeler; alan adlarını, sırasını ve tiplerini korur.
 */
function normalizeValue(val, home, opts = {}) {
  if (val === null || val === undefined) return val;
  if (Array.isArray(val)) {
    const arr = val.map((item) => normalizeValue(item, home, opts));
    if (opts.sortArrayBy) {
      return [...arr].sort((a, b) => String(a?.[opts.sortArrayBy] ?? a).localeCompare(String(b?.[opts.sortArrayBy] ?? b)));
    }
    return arr;
  }
  if (typeof val === 'object') {
    const out = {};
    for (const [k, v] of Object.entries(val)) {
      if (k === 'version' && typeof v === 'string' && /^\d+\.\d+\.\d+$/.test(v)) {
        out[k] = '<VERSION>';
      } else if (k === 'pid' && typeof v === 'number') {
        out[k] = '<PID>';
      } else if (k === 'uptimeSeconds' && typeof v === 'number') {
        out[k] = '<UPTIME>';
      } else if (k === 'memoryMB' && typeof v === 'number') {
        out[k] = '<MEM_MB>';
      } else if (k === 'ms' && typeof v === 'number') {
        out[k] = '<MS>';
      } else if (k === 'id' && typeof v === 'string' && opts.normalizeHistoryIds) {
        out[k] = '<HIST_ID>';
      } else if (k === 'time' && typeof v === 'string' && /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/.test(v)) {
        out[k] = '<ISO_TIME>';
      } else if (k === 'translation' && typeof v === 'string' && opts.normalizeTranslation) {
        assert.ok(v.trim().length > 0, 'çeviri metni boş olmamalı');
        out[k] = '<TRANSLATION>';
      } else if (k === 'packs' && Array.isArray(v) && opts.sortPacks) {
        out[k] = [...v].map((x) => normalizeValue(x, home, opts)).sort((a, b) => String(a).localeCompare(String(b)));
      } else if (k === 'installed' && Array.isArray(v) && opts.sortPacks) {
        out[k] = [...v]
          .map((x) => normalizeValue(x, home, opts))
          .sort((a, b) => String(a.id).localeCompare(String(b.id)));
      } else if (k === 'packs' && Array.isArray(v) && opts.sortPackObjects) {
        out[k] = [...v]
          .map((x) => normalizeValue(x, home, opts))
          .sort((a, b) => String(a.id).localeCompare(String(b.id)));
      } else {
        out[k] = normalizeValue(v, home, opts);
      }
    }
    return out;
  }
  if (typeof val === 'string' && home && val.includes(home)) {
    return val.split(home).join('<HOME>');
  }
  return val;
}

/**
 * ACCEPTED_DIFFS.googleApiKey ve statusOnline: farkın iki taraftaki tam değerini ve yerini doğrular,
 * ardından yalnız o alanları eşitleyip kalan her şeyin birebir karşılaştırılmasını sağlar.
 */
function applyAcceptedDiffs(label, jsVal, rustVal) {
  const isObject = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);
  if (!isObject(jsVal) || !isObject(rustVal)) return [jsVal, rustVal];
  const js = { ...jsVal };
  const rust = { ...rustVal };
  if (Array.isArray(js.plugins) && Array.isArray(rust.plugins)) {
    const jd = js.plugins.find((p) => p.name === 'dictionary');
    const i = rust.plugins.findIndex((p) => p.name === 'dictionary');
    assert.equal(jd?.description, 'Tek kelimelik seçimlerde kelime türü ve eş anlamlılarını gösterir (yalnız çevrimiçi).');
    assert.equal(rust.plugins[i]?.description, 'Tek kelime çevirince karşılıklarını türleriyle gösterir (İngilizce ↔ Türkçe, çevrimdışı). Kaynak: Wiktionary, CC BY-SA 4.0.');
    rust.plugins = rust.plugins.map((p, k) => (k === i ? { ...p, description: jd.description } : p));
  }
  if ('deeplApiKey' in js) {
    const keys = Object.keys(rust);
    assert.ok(!('googleApiKey' in js) && !('hasGoogleApiKey' in js), `${label}: JS googleApiKey alanı beklenmiyordu`);
    assert.equal(keys[keys.indexOf('deeplApiKey') + 1], 'googleApiKey', `${label}: googleApiKey deeplApiKey ardından gelmeli`);
    assert.strictEqual(rust.googleApiKey, '', `${label}: googleApiKey boş olmalı`);
    delete rust.googleApiKey;
    if ('hasDeeplApiKey' in js) {
      assert.deepEqual(keys.slice(-2), ['hasDeeplApiKey', 'hasGoogleApiKey'], `${label}: hasGoogleApiKey en sonda olmalı`);
      assert.strictEqual(rust.hasGoogleApiKey, false, `${label}: hasGoogleApiKey false olmalı`);
      delete rust.hasGoogleApiKey;
    } else {
      assert.ok(!('hasGoogleApiKey' in rust), `${label}: diskte hasGoogleApiKey olmamalı`);
    }
  }
  if ('offlineEngineLoaded' in js) {
    assert.strictEqual(js.online, true, `${label}: JS online true bekleniyordu`);
    assert.strictEqual(rust.online, false, `${label}: anahtar yokken Rust online false olmalı`);
    js.online = rust.online = '<ONLINE>';
  }
  return [js, rust];
}

/**
 * İki JSON nesnesini derinlemesine karşılaştırır: tip, anahtar sırası ve değer birebir eşleşmeli.
 */
function assertJsonCompat(label, jsVal, rustVal, pathStr = '$') {
  if (pathStr === '$') [jsVal, rustVal] = applyAcceptedDiffs(label, jsVal, rustVal);
  assert.equal(typeof rustVal, typeof jsVal, `${label} ${pathStr}: tip farkı (js=${typeof jsVal}, rust=${typeof rustVal})`);
  if (jsVal === null || rustVal === null) {
    assert.equal(rustVal, jsVal, `${label} ${pathStr}: null farkı`);
    return;
  }
  assert.equal(Array.isArray(rustVal), Array.isArray(jsVal), `${label} ${pathStr}: dizi/nesne farkı`);
  if (Array.isArray(jsVal)) {
    assert.equal(rustVal.length, jsVal.length, `${label} ${pathStr}: dizi uzunluğu (js=${jsVal.length}, rust=${rustVal.length})\nJS: ${JSON.stringify(jsVal)}\nRUST: ${JSON.stringify(rustVal)}`);
    for (let i = 0; i < jsVal.length; i++) {
      assertJsonCompat(label, jsVal[i], rustVal[i], `${pathStr}[${i}]`);
    }
    return;
  }
  if (typeof jsVal === 'object') {
    const jsKeys = Object.keys(jsVal);
    const rustKeys = Object.keys(rustVal);
    assert.deepEqual(rustKeys, jsKeys, `${label} ${pathStr}: alan adları/sırası farkı\nJS:   ${JSON.stringify(jsKeys)}\nRUST: ${JSON.stringify(rustKeys)}`);
    for (const k of jsKeys) {
      assertJsonCompat(label, jsVal[k], rustVal[k], `${pathStr}.${k}`);
    }
    return;
  }
  assert.equal(rustVal, jsVal, `${label} ${pathStr}: değer farkı (js=${JSON.stringify(jsVal)}, rust=${JSON.stringify(rustVal)})`);
}

async function test(name, fn) {
  try {
    await fn();
    passed++;
    console.log(`  [GEÇTİ] ${name}`);
  } catch (err) {
    failed++;
    failures.push({ name, err });
    console.error(`  [KALDI] ${name}\n    ${err.message.split('\n').join('\n    ')}`);
  }
}

async function compareApi(jsD, rustD, label, method, reqPath, reqOpts = {}, normOpts = {}) {
  const [jsR, rustR] = await Promise.all([
    rawHttp(jsD.port, method, reqPath, reqOpts),
    rawHttp(rustD.port, method, reqPath, reqOpts),
  ]);
  assert.equal(rustR.status, jsR.status, `${label}: HTTP durum kodu farkı (js=${jsR.status}, rust=${rustR.status})\nJS: ${jsR.text}\nRUST: ${rustR.text}`);
  assert.equal(rustR.headers['content-type'], jsR.headers['content-type'], `${label}: Content-Type farkı`);
  assert.equal(rustR.headers['cache-control'], jsR.headers['cache-control'], `${label}: Cache-Control farkı`);
  assert.notEqual(jsR.json, null, `${label}: JS yanıtı JSON değil: ${jsR.text}`);
  assert.notEqual(rustR.json, null, `${label}: Rust yanıtı JSON değil: ${rustR.text}`);
  const normJs = normalizeValue(jsR.json, jsD.home, normOpts);
  const normRust = normalizeValue(rustR.json, rustD.home, normOpts);
  assertJsonCompat(label, normJs, normRust);
  return { js: jsR, rust: rustR };
}

function readProcStats(pid) {
  const status = fs.readFileSync(`/proc/${pid}/status`, 'utf8');
  const m = /^Threads:\s+(\d+)/m.exec(status);
  const threads = m ? Number(m[1]) : 0;
  const fds = fs.readdirSync(`/proc/${pid}/fd`).length;
  return { threads, fds };
}

function findWorkerPids(daemonPid) {
  const out = [];
  for (const name of fs.readdirSync('/proc')) {
    if (!/^\d+$/.test(name)) continue;
    const pid = Number(name);
    try {
      const stat = fs.readFileSync(`/proc/${pid}/stat`, 'utf8');
      const rparen = stat.lastIndexOf(')');
      const fields = stat.slice(rparen + 2).split(' ');
      const ppid = Number(fields[1]);
      if (ppid !== daemonPid) continue;
      const cmd = fs.readFileSync(`/proc/${pid}/cmdline`, 'utf8');
      if (cmd.includes('engine-worker')) out.push(pid);
    } catch {}
  }
  return out;
}

async function waitForCond(desc, pred, timeoutMs = 8000, intervalMs = 50) {
  const end = Date.now() + timeoutMs;
  while (Date.now() < end) {
    if (await pred()) return;
    await sleep(intervalMs);
  }
  throw new Error(`Zaman aşımı: ${desc}`);
}

async function runCompatSuite() {
  console.log('\n=== 1. JS vs Rust Yan Yana Uyumluluk Testleri ===');
  assert.ok(fs.existsSync(RUST_CLI), `Rust release ikilisi bulunamadı: ${RUST_CLI}`);
  assert.ok(fs.existsSync(path.join(SOURCE_PACKS, 'en-tr', 'pack.json')), 'en-tr paketi ~/.local/share/translate/packs altında olmalı');
  assert.ok(fs.existsSync(path.join(SOURCE_PACKS, 'tr-en', 'pack.json')), 'tr-en paketi ~/.local/share/translate/packs altında olmalı');

  const jsHome = mkTempHome('js', true);
  const rustHome = mkTempHome('rust', true);
  const jsD = spawnDaemon('js', jsHome, PORT_JS);
  const rustD = spawnDaemon('rust', rustHome, PORT_RUST);

  let jsSse = null;
  let rustSse = null;

  try {
    await Promise.all([waitHealthy(jsD), waitHealthy(rustD)]);

    await test('GET /v1/health alanlar, sıra ve tipler', async () => {
      await compareApi(jsD, rustD, 'GET /health', 'GET', '/v1/health');
    });

    await test('GET /v1/status başlangıç durumu', async () => {
      await compareApi(jsD, rustD, 'GET /status', 'GET', '/v1/status', {}, { sortPacks: true });
    });

    await test('GET /v1/events (SSE) bağlantı, başlıklar ve hello olayı', async () => {
      [jsSse, rustSse] = await Promise.all([openSse(jsD.port), openSse(rustD.port)]);
      assert.equal(rustSse.status, jsSse.status);
      assert.equal(rustSse.headers['content-type'], jsSse.headers['content-type']);
      assert.equal(rustSse.headers['cache-control'], jsSse.headers['cache-control']);
      const [jh, rh] = await Promise.all([jsSse.waitFor('hello'), rustSse.waitFor('hello')]);
      assertJsonCompat('SSE hello', normalizeValue(jh.data, jsD.home), normalizeValue(rh.data, rustD.home));
    });

    await test('Güvenlik: Origin / kötü Host → 403, izinli Host → 200', async () => {
      await compareApi(jsD, rustD, 'Origin http', 'GET', '/v1/health', { headers: { Origin: 'http://evil.example' } });
      await compareApi(jsD, rustD, 'Origin null', 'GET', '/v1/health', { headers: { Origin: 'null' } });
      await compareApi(jsD, rustD, 'Host evil', 'GET', '/v1/health', { host: `evil.example:${PORT_JS}` });
      // Host port farkı her daemon'un kendi portuna göre ayarlanmalı:
      const [j1, r1] = await Promise.all([
        rawHttp(jsD.port, 'GET', '/v1/health', { host: `localhost:${jsD.port}` }),
        rawHttp(rustD.port, 'GET', '/v1/health', { host: `localhost:${rustD.port}` }),
      ]);
      assert.equal(j1.status, 200);
      assert.equal(r1.status, 200);
      const [j2, r2] = await Promise.all([
        rawHttp(jsD.port, 'GET', '/v1/health', { host: `[::1]:${jsD.port}` }),
        rawHttp(rustD.port, 'GET', '/v1/health', { host: `[::1]:${rustD.port}` }),
      ]);
      assert.equal(j2.status, 200);
      assert.equal(r2.status, 200);
      // SSE üzerinde de Origin reddi
      const [je, re] = await Promise.all([
        rawHttp(jsD.port, 'GET', '/v1/events', { headers: { Origin: 'http://evil.example' } }),
        rawHttp(rustD.port, 'GET', '/v1/events', { headers: { Origin: 'http://evil.example' } }),
      ]);
      assert.equal(re.status, 403);
      assert.equal(je.status, 403);
      assertJsonCompat('SSE 403', je.json, re.json);
    });

    await test('Yönlendirme ve gövde hataları: 404, 405, bozuk JSON 400, >1MB 413', async () => {
      await compareApi(jsD, rustD, '404 root', 'GET', '/');
      await compareApi(jsD, rustD, '404 unknown', 'GET', '/v1/bilinmeyen');
      await compareApi(jsD, rustD, '404 short pack', 'DELETE', '/v1/packs/ab');
      await compareApi(jsD, rustD, '404 bad plugin name', 'PATCH', '/v1/plugins/BadName', { body: '{}' });
      await compareApi(jsD, rustD, '405 PUT config', 'PUT', '/v1/config', { body: '{}' });
      await compareApi(jsD, rustD, '405 GET translate', 'GET', '/v1/translate');
      await compareApi(jsD, rustD, '405 POST health', 'POST', '/v1/health', { body: '{}' });
      await compareApi(jsD, rustD, '405 GET pack id', 'GET', '/v1/packs/en-tr');
      await compareApi(jsD, rustD, '405 POST catalog', 'POST', '/v1/packs/catalog', { body: '{}' });
      await compareApi(jsD, rustD, '400 invalid JSON', 'POST', '/v1/translate', {
        headers: { 'Content-Type': 'application/json' },
        body: '{bozuk',
      });
      const bigPayload = `{"text":"${'a'.repeat(1024 * 1024 + 64)}"}`;
      const [jBig, rBig] = await Promise.all([
        rawSocketRequest(jsD.port, `POST /v1/translate HTTP/1.1\r\nHost: 127.0.0.1:${jsD.port}\r\nContent-Type: application/json\r\nContent-Length: ${bigPayload.length}\r\nConnection: close\r\n\r\n${bigPayload}`),
        rawSocketRequest(rustD.port, `POST /v1/translate HTTP/1.1\r\nHost: 127.0.0.1:${rustD.port}\r\nContent-Type: application/json\r\nContent-Length: ${bigPayload.length}\r\nConnection: close\r\n\r\n${bigPayload}`),
      ]);
      // Bkz. ACCEPTED_DIFFS.bodyTooLarge: Rust temiz 413 too_large döner; JS req.destroy() nedeniyle 0 baytla kesebilir.
      assert.equal(rBig.status, 413, `Rust 413 bekleniyordu: ${rBig.status} ${rBig.body}`);
      assert.deepEqual(rBig.json, { error: { code: 'too_large', message: 'İstek gövdesi çok büyük' } });
      assert.ok(jBig.status === 413 || jBig.status === 0, `JS 413 ya da soket kesilmesi bekleniyordu: ${jBig.status}`);
    });

    await test('GET/PATCH /v1/config, maskeleme, hatalar, SSE config olayı ve config.json', async () => {
      await compareApi(jsD, rustD, 'GET /config default', 'GET', '/v1/config');

      // Google'a hiç istek gitmemesi için engine:"offline" yap!
      const jIdx = jsSse.events.length;
      const rIdx = rustSse.events.length;
      await compareApi(jsD, rustD, 'PATCH /config offline', 'PATCH', '/v1/config', {
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ engine: 'offline', historyLimit: 50, deeplApiKey: 'secret-1234:fx' }),
      });
      const [jev, rev] = await Promise.all([jsSse.waitFor('config', jIdx), rustSse.waitFor('config', rIdx)]);
      assertJsonCompat('SSE config', jev.data, rev.data);

      // Maskeli anahtar gönderilince gerçek anahtar korunmalı
      await compareApi(jsD, rustD, 'PATCH /config masked key', 'PATCH', '/v1/config', {
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ deeplApiKey: '••••4:fx' }),
      });
      const jsCfgDisk = JSON.parse(fs.readFileSync(path.join(jsD.home, 'config', 'config.json'), 'utf8'));
      const rustCfgDisk = JSON.parse(fs.readFileSync(path.join(rustD.home, 'config', 'config.json'), 'utf8'));
      assert.equal(rustCfgDisk.deeplApiKey, 'secret-1234:fx');
      assertJsonCompat('config.json disk', jsCfgDisk, rustCfgDisk);

      // Anahtarı temizle
      await compareApi(jsD, rustD, 'PATCH /config clear key', 'PATCH', '/v1/config', {
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ deeplApiKey: '' }),
      });
      // Google Cloud anahtarı (yalnız Rust): maskeleme, maskeli değeri yok sayma, 0600
      const rustCfgFile = path.join(rustD.home, 'config', 'config.json');
      const patchRust = (body) => rawHttp(rustD.port, 'PATCH', '/v1/config', { body: JSON.stringify(body) });
      for (const googleApiKey of ['AIza-gizli-wxyz', '••••wxyz']) {
        const r = await patchRust({ googleApiKey });
        assert.equal(r.status, 200);
        assert.equal(r.json.googleApiKey, '••••wxyz');
        assert.equal(r.json.hasGoogleApiKey, true);
        assert.equal(JSON.parse(fs.readFileSync(rustCfgFile, 'utf8')).googleApiKey, 'AIza-gizli-wxyz');
        assert.equal(fs.statSync(rustCfgFile).mode & 0o777, 0o600, 'config.json 0600 olmalı');
      }
      assert.equal((await patchRust({ googleApiKey: '' })).json.hasGoogleApiKey, false);

      // Boş gövde PATCH
      await compareApi(jsD, rustD, 'PATCH /config empty body', 'PATCH', '/v1/config');

      // Hata durumları
      for (const [desc, payload] of [
        ['non-object array', '[]'],
        ['non-object null', 'null'],
        ['unknown key', '{"bilinmeyen":1}'],
        ['wrong type', '{"historyLimit":"5"}'],
        ['bad enum engine', '{"engine":"fast"}'],
        ['bad enum provider', '{"onlineProvider":"bing"}'],
        ['bad lang', '{"targetLanguage":"Türkçe"}'],
        ['negative number', '{"onlineTimeoutMs":-1}'],
        ['bad port low', '{"port":80}'],
        ['bad port float', '{"port":47321.5}'],
      ]) {
        await compareApi(jsD, rustD, `PATCH /config err (${desc})`, 'PATCH', '/v1/config', {
          headers: { 'Content-Type': 'application/json' },
          body: payload,
        });
      }
    });

    await test('POST /v1/translate (yalnız offline), önbellek, otomatik ters yön, source, SSE, hatalar', async () => {
      // Hata durumları (Google'a hiç gitmez)
      await compareApi(jsD, rustD, 'translate empty {}', 'POST', '/v1/translate', { body: '{}' });
      await compareApi(jsD, rustD, 'translate empty body', 'POST', '/v1/translate');
      await compareApi(jsD, rustD, 'translate spaces', 'POST', '/v1/translate', { body: JSON.stringify({ text: '   \n\t ' }) });
      await compareApi(jsD, rustD, 'translate non-string text', 'POST', '/v1/translate', { body: JSON.stringify({ text: 42 }) });
      await compareApi(jsD, rustD, 'translate too_long', 'POST', '/v1/translate', { body: JSON.stringify({ text: 'a'.repeat(20001), engine: 'offline' }) });
      await compareApi(jsD, rustD, 'translate too_long UTF-16 emoji', 'POST', '/v1/translate', { body: JSON.stringify({ text: `${'😀'.repeat(10000)}a`, engine: 'offline' }) });
      await compareApi(jsD, rustD, 'translate bad engine', 'POST', '/v1/translate', { body: JSON.stringify({ text: 'hi', engine: 'fast' }) });
      await compareApi(jsD, rustD, 'translate no_pack', 'POST', '/v1/translate', { body: JSON.stringify({ text: 'Bonjour', from: 'fr', to: 'de', engine: 'offline' }) });

      // Bkz. ACCEPTED_DIFFS.onlyRustNoApiKey (anahtar yok → ağa çıkılmaz)
      const noKey = await rawHttp(rustD.port, 'POST', '/v1/translate', { body: JSON.stringify({ text: 'hi', engine: 'online' }) });
      assert.equal(noKey.status, 400);
      assert.equal(noKey.json.error.code, 'no_api_key');

      // en → tr çeviri + SSE translation olayı + kısa cümle '- ' kontrolü
      const jIdx1 = jsSse.events.length;
      const rIdx1 = rustSse.events.length;
      const res1 = await compareApi(jsD, rustD, 'translate en->tr How are you?', 'POST', '/v1/translate', {
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ text: 'How are you?', from: 'en', to: 'tr', engine: 'offline', source: 'manual' }),
      }, { normalizeTranslation: true });
      assert.ok(!res1.rust.json.translation.startsWith('- '), `Rust kısa cümle başına '- ' eklememeli: ${JSON.stringify(res1.rust.json.translation)}`);
      const [jt1, rt1] = await Promise.all([jsSse.waitFor('translation', jIdx1), rustSse.waitFor('translation', rIdx1)]);
      assertJsonCompat('SSE translation', normalizeValue(jt1.data, jsD.home, { normalizeTranslation: true }), normalizeValue(rt1.data, rustD.home, { normalizeTranslation: true }));

      // Kaynak tireyle başlıyorsa baştaki '- ' korunmalı
      const resDash = await compareApi(jsD, rustD, 'translate en->tr leading dash kept', 'POST', '/v1/translate', {
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ text: '- How are you?', from: 'en', to: 'tr', engine: 'offline' }),
      }, { normalizeTranslation: true });
      assert.ok(resDash.rust.json.translation.startsWith('- '), `Kaynak tireliyken '- ' korunmalı: ${JSON.stringify(resDash.rust.json.translation)}`);

      // Çok satırlı metinde satır yapısı + eksik isteğe bağlı alanlar (config.engine = offline kullanılır)
      const resMulti = await compareApi(jsD, rustD, 'translate multiline + omitted optional fields', 'POST', '/v1/translate', {
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ text: 'Hello.\n\nWorld.' }),
      }, { normalizeTranslation: true });
      assert.equal(resMulti.rust.json.translation.split('\n\n').length, 2, 'Paragraf ayracı korunmalı');

      // to:null ve engine:null iki tarafta da varsayılana düşer (aynı metin ardışık olduğu için geçmişte tekilleşir)
      await compareApi(jsD, rustD, 'translate null to/engine', 'POST', '/v1/translate', {
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ text: 'Hello.\n\nWorld.', to: null, engine: null }),
      }, { normalizeTranslation: true });

      // Bkz. ACCEPTED_DIFFS.nullFromField: from:null Rust'ta 'auto', JS'te 503 no_pack (ardışık aynı metin olduğundan geçmiş uzunluğu değişmez)
      const [jNullFrom, rNullFrom] = await Promise.all([
        rawHttp(jsD.port, 'POST', '/v1/translate', {
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ text: 'Hello.\n\nWorld.', from: null, to: null, engine: null }),
        }),
        rawHttp(rustD.port, 'POST', '/v1/translate', {
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ text: 'Hello.\n\nWorld.', from: null, to: null, engine: null }),
        }),
      ]);
      assert.equal(jNullFrom.status, 503);
      assert.equal(rNullFrom.status, 200);
      assert.equal(rNullFrom.json.from, 'en');

      // Parçalı (chunked) POST gövdesi
      const chunkPayload = JSON.stringify({ text: 'Chunked request.', from: 'en', to: 'tr', engine: 'offline' });
      const mid = Math.floor(chunkPayload.length / 2);
      const p1 = chunkPayload.slice(0, mid);
      const p2 = chunkPayload.slice(mid);
      const chunkedBody = `${Buffer.byteLength(p1).toString(16)}\r\n${p1}\r\n${Buffer.byteLength(p2).toString(16)}\r\n${p2}\r\n0\r\n\r\n`;
      const [jCh, rCh] = await Promise.all([
        rawSocketRequest(jsD.port, `POST /v1/translate HTTP/1.1\r\nHost: 127.0.0.1:${jsD.port}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n${chunkedBody}`),
        rawSocketRequest(rustD.port, `POST /v1/translate HTTP/1.1\r\nHost: 127.0.0.1:${rustD.port}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n${chunkedBody}`),
      ]);
      assert.equal(rCh.status, 200);
      assert.equal(jCh.status, 200);
      assertJsonCompat('chunked POST /translate', normalizeValue(jCh.json, jsD.home, { normalizeTranslation: true }), normalizeValue(rCh.json, rustD.home, { normalizeTranslation: true }));

      // Önbellek vuruşu (cached: true) + geçersiz source atılır
      await compareApi(jsD, rustD, 'translate cached + invalid source', 'POST', '/v1/translate', {
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ text: 'How are you?', from: 'en', to: 'tr', engine: 'offline', source: 'INVALID SOURCE' }),
      }, { normalizeTranslation: true });

      // Ardışık aynı metin+hedef geçmişte tekilleştirilir
      await compareApi(jsD, rustD, 'translate consecutive dedup', 'POST', '/v1/translate', {
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ text: 'How are you?', from: 'en', to: 'tr', engine: 'offline', source: 'manual' }),
      }, { normalizeTranslation: true });

      // Türkçe metin, to:tr (varsayılan) → otomatik alternateLanguage (en)
      await compareApi(jsD, rustD, 'translate tr->en auto alternate', 'POST', '/v1/translate', {
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ text: 'Bugün hava çok güzel.', engine: 'offline', source: 'cli' }),
      }, { normalizeTranslation: true });

      // Kaynak ve hedef aynı → provider: "none", metin olduğu gibi
      await compareApi(jsD, rustD, 'translate same lang', 'POST', '/v1/translate', {
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ text: 'Same language.', from: 'en', to: 'en', engine: 'offline' }),
      });

      // Çeviri sonrası GET /status (offlineEngineLoaded: true, modeller bellekte)
      await compareApi(jsD, rustD, 'GET /status after translate', 'GET', '/v1/status', {}, { sortPacks: true });
    });

    await test('GET /v1/selection, POST /v1/translate-selection (boş seçim), POST /v1/clipboard (hatalı istek), POST /v1/ocr-translate (kapalı)', async () => {
      await compareApi(jsD, rustD, 'GET /selection', 'GET', '/v1/selection');
      await compareApi(jsD, rustD, 'POST /translate-selection empty', 'POST', '/v1/translate-selection', {
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ engine: 'offline' }),
      });
      await compareApi(jsD, rustD, 'POST /clipboard missing text', 'POST', '/v1/clipboard', {
        headers: { 'Content-Type': 'application/json' },
        body: '{}',
      });
      await compareApi(jsD, rustD, 'POST /clipboard non-string', 'POST', '/v1/clipboard', {
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ text: 123 }),
      });
      // ACCEPTED_DIFFS.ocrDisabledMessage
      for (const d of [jsD, rustD]) {
        const r = await rawHttp(d.port, 'POST', '/v1/ocr-translate', { body: '{}' });
        assert.equal(r.status, 409);
        assert.equal(r.json.error.code, 'plugin_disabled');
        if (d === rustD) assert.match(r.json.error.message, /'Eklentiler' bölümünden/);
      }
    });

    await test('GET/DELETE /v1/history, SSE history olayı ve history.json', async () => {
      await compareApi(jsD, rustD, 'GET /history', 'GET', '/v1/history', {}, { normalizeHistoryIds: true, normalizeTranslation: true });
      // Debounced save (1500ms) diske yazsın
      await sleep(1800);
      const jsHistDisk = JSON.parse(fs.readFileSync(path.join(jsD.home, 'data', 'history.json'), 'utf8'));
      const rustHistDisk = JSON.parse(fs.readFileSync(path.join(rustD.home, 'data', 'history.json'), 'utf8'));
      assertJsonCompat(
        'history.json disk',
        normalizeValue(jsHistDisk, jsD.home, { normalizeHistoryIds: true, normalizeTranslation: true }),
        normalizeValue(rustHistDisk, rustD.home, { normalizeHistoryIds: true, normalizeTranslation: true }),
      );

      // historyLimit küçültünce geçmiş kırpılmalı
      await compareApi(jsD, rustD, 'PATCH /config historyLimit=2', 'PATCH', '/v1/config', {
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ historyLimit: 2 }),
      });
      const trimmed = await compareApi(jsD, rustD, 'GET /history trimmed to 2', 'GET', '/v1/history', {}, { normalizeHistoryIds: true, normalizeTranslation: true });
      assert.equal(trimmed.rust.json.items.length, 2, 'historyLimit=2 sonrası 2 kayıt kalmalı');
      await compareApi(jsD, rustD, 'PATCH /config restore historyLimit=50', 'PATCH', '/v1/config', {
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ historyLimit: 50 }),
      });

      const jIdx = jsSse.events.length;
      const rIdx = rustSse.events.length;
      await compareApi(jsD, rustD, 'DELETE /history', 'DELETE', '/v1/history');
      const [jh, rh] = await Promise.all([jsSse.waitFor('history', jIdx), rustSse.waitFor('history', rIdx)]);
      assertJsonCompat('SSE history clear', jh.data, rh.data);
      await compareApi(jsD, rustD, 'GET /history after clear', 'GET', '/v1/history');
    });

    await test('GET/PATCH /v1/plugins, hatalar, SSE plugins olayı ve plugins.json', async () => {
      await compareApi(jsD, rustD, 'GET /plugins default', 'GET', '/v1/plugins');
      const jsPlDisk0 = JSON.parse(fs.readFileSync(path.join(jsD.home, 'config', 'plugins.json'), 'utf8'));
      const rustPlDisk0 = JSON.parse(fs.readFileSync(path.join(rustD.home, 'config', 'plugins.json'), 'utf8'));
      assertJsonCompat('plugins.json default disk', jsPlDisk0, rustPlDisk0);

      const jIdx = jsSse.events.length;
      const rIdx = rustSse.events.length;
      await compareApi(jsD, rustD, 'PATCH /plugins/dictionary enable', 'PATCH', '/v1/plugins/dictionary', {
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ enabled: true }),
      });
      const [jp, rp] = await Promise.all([jsSse.waitFor('plugins', jIdx), rustSse.waitFor('plugins', rIdx)]);
      assertJsonCompat('SSE plugins', jp.data, rp.data);

      await compareApi(jsD, rustD, 'PATCH /plugins/ocr languages', 'PATCH', '/v1/plugins/ocr', {
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ languages: 'eng+tur+deu' }),
      });
      const jsPlDisk1 = JSON.parse(fs.readFileSync(path.join(jsD.home, 'config', 'plugins.json'), 'utf8'));
      const rustPlDisk1 = JSON.parse(fs.readFileSync(path.join(rustD.home, 'config', 'plugins.json'), 'utf8'));
      assertJsonCompat('plugins.json updated disk', jsPlDisk1, rustPlDisk1);

      // Geri kapat
      await compareApi(jsD, rustD, 'PATCH /plugins/dictionary disable', 'PATCH', '/v1/plugins/dictionary', {
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ enabled: false }),
      });

      // Hata durumları
      await compareApi(jsD, rustD, 'PATCH unknown plugin 404', 'PATCH', '/v1/plugins/yok', { body: '{"enabled":true}' });
      await compareApi(jsD, rustD, 'PATCH bad enabled type 400', 'PATCH', '/v1/plugins/dictionary', { body: '{"enabled":"yes"}' });
      await compareApi(jsD, rustD, 'PATCH bad languages type 400', 'PATCH', '/v1/plugins/ocr', { body: '{"languages":5}' });
      await compareApi(jsD, rustD, 'PATCH non-object 400', 'PATCH', '/v1/plugins/dictionary', { body: '[]' });
    });

    await test('GET/POST(hata)/DELETE /v1/packs, SSE packs olayı ve packs.json', async () => {
      await compareApi(jsD, rustD, 'GET /packs', 'GET', '/v1/packs', {}, { sortPacks: true });
      const jsPacksDisk = JSON.parse(fs.readFileSync(path.join(jsD.home, 'config', 'packs.json'), 'utf8'));
      const rustPacksDisk = JSON.parse(fs.readFileSync(path.join(rustD.home, 'config', 'packs.json'), 'utf8'));
      assertJsonCompat(
        'packs.json disk',
        normalizeValue(jsPacksDisk, jsD.home, { sortPackObjects: true }),
        normalizeValue(rustPacksDisk, rustD.home, { sortPackObjects: true }),
      );

      // POST /packs doğrulama hataları (ağa çıkmaz)
      await compareApi(jsD, rustD, 'POST /packs missing fields', 'POST', '/v1/packs', { body: '{}' });
      await compareApi(jsD, rustD, 'POST /packs bad lang', 'POST', '/v1/packs', { body: JSON.stringify({ from: 'BAD', to: 'tr' }) });
      // DELETE olmayan paket
      await compareApi(jsD, rustD, 'DELETE /packs/fr-de 404', 'DELETE', '/v1/packs/fr-de');

      // DELETE tr-en (kurulu paketi kaldır)
      const jIdx = jsSse.events.length;
      const rIdx = rustSse.events.length;
      await compareApi(jsD, rustD, 'DELETE /packs/tr-en', 'DELETE', '/v1/packs/tr-en');
      const [jpk, rpk] = await Promise.all([jsSse.waitFor('packs', jIdx), rustSse.waitFor('packs', rIdx)]);
      assertJsonCompat('SSE packs', normalizeValue(jpk.data, jsD.home, { sortPacks: true }), normalizeValue(rpk.data, rustD.home, { sortPacks: true }));
      assert.equal(fs.existsSync(path.join(rustD.home, 'data', 'packs', 'tr-en')), false, 'Rust tr-en klasörü silinmeli');
      assert.equal(fs.existsSync(path.join(jsD.home, 'data', 'packs', 'tr-en')), false, 'JS tr-en klasörü silinmeli');
      await compareApi(jsD, rustD, 'translate tr->en after remove 503', 'POST', '/v1/translate', {
        body: JSON.stringify({ text: 'Merhaba', from: 'tr', to: 'en', engine: 'offline' }),
      });
    });

    await test('CLI komutları karşılaştırması (popup/open/notify/ocr hariç)', async () => {
      const compareCli = (label, args, opts = {}) => {
        const j = runCli('js', jsD.home, jsD.port, args, opts);
        const r = runCli('rust', rustD.home, rustD.port, args, opts);
        assert.equal(r.status, j.status, `CLI ${label}: çıkış kodu (js=${j.status}, rust=${r.status})\nJS stderr: ${j.stderr}\nRUST stderr: ${r.stderr}`);
        assert.equal(r.stderr, j.stderr, `CLI ${label}: stderr farkı\nJS:   ${JSON.stringify(j.stderr)}\nRUST: ${JSON.stringify(r.stderr)}`);
        if (opts.jsonStdout) {
          assertJsonCompat(
            `CLI ${label} JSON`,
            normalizeValue(JSON.parse(j.stdout), jsD.home, opts.normOpts || {}),
            normalizeValue(JSON.parse(r.stdout), rustD.home, opts.normOpts || {}),
          );
        } else if (opts.translationStdout) {
          assert.ok(r.stdout.trim().length > 0, `CLI ${label}: Rust boş çıktı`);
          assert.ok(j.stdout.trim().length > 0, `CLI ${label}: JS boş çıktı`);
        } else if (opts.historyStdout) {
          const jLines = j.stdout.trimEnd().split('\n');
          const rLines = r.stdout.trimEnd().split('\n');
          assert.equal(rLines.length, jLines.length, `CLI ${label}: satır sayısı farkı\nJS:\n${j.stdout}\nRUST:\n${r.stdout}`);
          for (let i = 0; i < jLines.length; i += 2) {
            assert.equal(rLines[i], jLines[i], `CLI ${label} başlık satırı ${i}`);
            assert.ok(rLines[i + 1].startsWith('   '), `CLI ${label} girinti satırı ${i + 1}`);
          }
        } else {
          if (opts.rustStdout) r.stdout = opts.rustStdout(r.stdout);
          assert.equal(r.stdout, j.stdout, `CLI ${label}: stdout farkı\nJS:   ${JSON.stringify(j.stdout)}\nRUST: ${JSON.stringify(r.stdout)}`);
        }
      };

      // ACCEPTED_DIFFS.setupCommand
      const setupHelp =
        '  translate-cli setup [seçenekler]       Kullanıcı kurulumu: servis, kısayol, KWin kuralı\n' +
        '      --shortcut Alt+Q  --ocr-shortcut Alt+Shift+Q  --no-service  --no-shortcut  --dry-run  --remove\n';
      const withoutSetupHelp = (stdout) => {
        assert.ok(stdout.includes(setupHelp), 'Rust yardım metninde setup satırları bekleniyordu');
        return stdout.replace(setupHelp, '');
      };
      for (const flag of ['help', '-h', '--help']) {
        compareCli(flag, [flag], { rustStdout: withoutSetupHelp });
      }
      compareCli('status running', ['status'], { jsonStdout: true, normOpts: { sortPacks: true } });
      compareCli('config', ['config'], { jsonStdout: true });
      compareCli('config get', ['config', 'get'], { jsonStdout: true });
      compareCli('config set historyLimit', ['config', 'set', 'historyLimit', '75'], { jsonStdout: true });
      compareCli('config set bad key', ['config', 'set', 'badkey', '1']);
      compareCli('config bad sub', ['config', 'foo']);
      compareCli('packs', ['packs']);
      compareCli('packs list', ['packs', 'list']);
      compareCli('packs install empty', ['packs', 'install']);
      compareCli('packs install invalid', ['packs', 'install', 'bad']);
      compareCli('packs bad sub', ['packs', 'foo']);
      compareCli('packs remove missing', ['packs', 'remove', 'fr-de']);
      compareCli('empty text', ['t', '   '], { rustStdout: withoutSetupHelp });
      compareCli('translate positional', ['--engine', 'offline', 'Good', 'morning.'], { translationStdout: true });
      compareCli('translate t --json', ['t', '--engine', 'offline', '--json', 'Good morning.'], {
        jsonStdout: true,
        normOpts: { normalizeTranslation: true },
      });
      compareCli('translate stdin', ['--engine', 'offline'], { input: 'Hello from stdin.\n', translationStdout: true });
      compareCli('history default', ['history'], { historyStdout: true });
      compareCli('history 1', ['history', '1'], { historyStdout: true });
      compareCli('history 0', ['history', '0'], { historyStdout: true });
      compareCli('history -1', ['history', '-1'], { historyStdout: true });
      compareCli('history abc', ['history', 'abc'], { historyStdout: true });

      // Kapalı portta status (exit 3) ve stop (exit 0)
      const closedPort = 27989;
      const jStOff = runCli('js', jsD.home, closedPort, ['status']);
      const rStOff = runCli('rust', rustD.home, closedPort, ['status']);
      assert.equal(rStOff.status, 3);
      assert.equal(rStOff.status, jStOff.status);
      assert.equal(rStOff.stdout, jStOff.stdout);
      assert.equal(rStOff.stderr, jStOff.stderr);

      const jStopOff = runCli('js', jsD.home, closedPort, ['stop']);
      const rStopOff = runCli('rust', rustD.home, closedPort, ['stop']);
      assert.equal(rStopOff.status, 0);
      assert.equal(rStopOff.status, jStopOff.status);
      assert.equal(rStopOff.stdout, jStopOff.stdout);
      assert.equal(rStopOff.stderr, jStopOff.stderr);

      // Çalışan daemon'u CLI stop ile kapat
      jsSse?.close();
      rustSse?.close();
      jsSse = null;
      rustSse = null;
      compareCli('stop running', ['stop']);
      await waitForCond('JS daemon durdu', () => jsD.child.exitCode !== null, 5000);
      await waitForCond('Rust daemon durdu', () => rustD.child.exitCode !== null, 5000);
      assert.equal(rustD.child.exitCode, 0);
      assert.equal(jsD.child.exitCode, 0);
    });
  } finally {
    jsSse?.close();
    rustSse?.close();
    await Promise.all([stopDaemon(jsD), stopDaemon(rustD)]);
  }
}

async function runResilienceSuite() {
  console.log('\n=== 2. Rust Dayanıklılık Testleri ===');

  // 2.1 + 2.2 + 2.3 + 2.7: Tek ana Rust daemon üzerinde 80 eşzamanlı bağlantı, 20 SSE, worker kill -9, port dolu
  await test('Dayanıklılık: 80 eşzamanlı bağlantı (64 sınır + 503 busy + toparlanma)', async () => {
    const home = mkTempHome('res-conn', true);
    const port = PORT_RES_BASE;
    const d = spawnDaemon('rust', home, port);
    const held = [];
    try {
      await waitHealthy(d);
      // 64 bağlantıyı açık tut (keep-alive), 16 ek bağlantı 503 busy almalı (toplam 80)
      const all = [];
      for (let i = 0; i < 80; i++) {
        all.push(new Promise((resolve) => {
          const s = net.connect(port, '127.0.0.1');
          held.push(s);
          let data = '';
          let settled = false;
          const finish = (status) => {
            if (!settled) { settled = true; resolve(status); }
          };
          s.on('connect', () => {
            s.write(`GET /v1/health HTTP/1.1\r\nHost: 127.0.0.1:${port}\r\nConnection: keep-alive\r\n\r\n`);
          });
          s.on('data', (c) => {
            data += c.toString('utf8');
            if (data.includes('\r\n\r\n')) {
              const code = Number((data.split('\r\n')[0] || '').split(' ')[1] || 0);
              finish(code);
            }
          });
          s.on('error', () => finish(-1));
          s.on('end', () => finish(-2));
        }));
      }
      const statuses = await Promise.all(all);
      const okCount = statuses.filter((s) => s === 200).length;
      const busyCount = statuses.filter((s) => s === 503).length;
      const errCount = statuses.filter((s) => s !== 200 && s !== 503).length;
      assert.equal(errCount, 0, `Beklenmeyen bağlantı hataları: ${JSON.stringify(statuses)}`);
      assert.ok(okCount > 0 && okCount <= 64, `200 sayısı beklenen aralıkta değil: ${okCount}`);
      assert.equal(okCount + busyCount, 80, `Toplam 80 olmalı: ok=${okCount}, busy=${busyCount}`);
      assert.ok(busyCount >= 16, `64 sınırını aşan en az 16 istek 503 almalıydı, gelen=${busyCount}`);

      for (const s of held) s.destroy();
      held.length = 0;

      // Toparlanma: yeni istek 200 dönmeli
      await waitForCond('bağlantılar sonrası toparlanma', async () => {
        const r = await rawHttp(port, 'GET', '/v1/health');
        return r.status === 200;
      }, 5000);
    } finally {
      for (const s of held) s.destroy();
      await stopDaemon(d);
    }
  });

  await test('Dayanıklılık: 20 SSE istemcisi aç/kapa sonrası thread ve fd başlangıca döner', async () => {
    const home = mkTempHome('res-sse', false);
    const port = PORT_RES_BASE + 1;
    const d = spawnDaemon('rust', home, port);
    const clients = [];
    try {
      await waitHealthy(d);
      // Kısa ısınma ve başlangıç ölçümü
      await sleep(150);
      const base = readProcStats(d.child.pid);

      for (let i = 0; i < 20; i++) {
        const c = await openSse(port);
        await c.waitFor('hello');
        clients.push(c);
      }
      const peak = readProcStats(d.child.pid);
      assert.ok(peak.threads >= base.threads + 20, `SSE açıkken thread artmalı (base=${base.threads}, peak=${peak.threads})`);
      assert.ok(peak.fds >= base.fds + 20, `SSE açıkken fd artmalı (base=${base.fds}, peak=${peak.fds})`);

      for (const c of clients) c.close();
      clients.length = 0;

      await waitForCond(`thread/fd başlangıca döner (base=${JSON.stringify(base)})`, () => {
        const cur = readProcStats(d.child.pid);
        return cur.threads <= base.threads && cur.fds <= base.fds;
      }, 6000);
    } finally {
      for (const c of clients) c.close();
      await stopDaemon(d);
    }
  });

  await test('Dayanıklılık: worker kill -9 sonrası toparlanma (boştayken ve çeviri ortasında)', async () => {
    const home = mkTempHome('res-kill9', true);
    const port = PORT_RES_BASE + 2;
    fs.writeFileSync(path.join(home, 'config', 'config.json'), JSON.stringify({ engine: 'offline' }));
    const d = spawnDaemon('rust', home, port);
    try {
      await waitHealthy(d);
      // 1) İlk çeviri → worker başlar
      const r1 = await rawHttp(port, 'POST', '/v1/translate', {
        body: JSON.stringify({ text: 'Hello world.', from: 'en', to: 'tr', engine: 'offline' }),
      });
      assert.equal(r1.status, 200);
      const workers1 = findWorkerPids(d.child.pid);
      assert.equal(workers1.length, 1, `1 worker bekleniyordu, bulunan: ${workers1}`);
      const wpid1 = workers1[0];

      // 2) Boştayken kill -9 → toplanır, status false, sonraki çeviri yeni worker ile geçer
      process.kill(wpid1, 'SIGKILL');
      await waitForCond('boştaki worker toplandı', async () => {
        if (fs.existsSync(`/proc/${wpid1}`)) return false;
        const st = await rawHttp(port, 'GET', '/v1/status');
        return st.status === 200 && st.json.offlineEngineLoaded === false && st.json.offlineModelsInMemory.length === 0;
      }, 5000);

      const r2 = await rawHttp(port, 'POST', '/v1/translate', {
        body: JSON.stringify({ text: 'The weather is nice today.', from: 'en', to: 'tr', engine: 'offline' }),
      });
      assert.equal(r2.status, 200);
      const workers2 = findWorkerPids(d.child.pid);
      assert.equal(workers2.length, 1);
      assert.notEqual(workers2[0], wpid1);

      // 3) Uzun çeviri ortasında kill -9 → 500 engine_error, zombi yok, sonraki çeviri geçer
      const longText = 'The quick brown fox jumps over the lazy dog near the quiet river. '.repeat(250);
      const inflight = rawHttp(port, 'POST', '/v1/translate', {
        body: JSON.stringify({ text: longText, from: 'en', to: 'tr', engine: 'offline' }),
      });
      await sleep(120);
      const wpid2 = workers2[0];
      process.kill(wpid2, 'SIGKILL');
      const midRes = await inflight;
      assert.equal(midRes.status, 500);
      assert.equal(midRes.json?.error?.code, 'engine_error');
      await waitForCond('çeviri ortası worker toplandı', () => !fs.existsSync(`/proc/${wpid2}`), 5000);

      const r3 = await rawHttp(port, 'POST', '/v1/translate', {
        body: JSON.stringify({ text: 'Recovery works.', from: 'en', to: 'tr', engine: 'offline' }),
      });
      assert.equal(r3.status, 200);
    } finally {
      await stopDaemon(d);
    }
  });

  await test('Dayanıklılık: çeviri sürerken paket kaldırma ve çeviri sürerken shutdown', async () => {
    // (a) Çeviri sürerken paket kaldırma
    const homeA = mkTempHome('res-rm-inflight', true);
    const portA = PORT_RES_BASE + 3;
    fs.writeFileSync(path.join(homeA, 'config', 'config.json'), JSON.stringify({ engine: 'offline' }));
    const dA = spawnDaemon('rust', homeA, portA);
    try {
      await waitHealthy(dA);
      // Modeli ısıt
      const warm = await rawHttp(portA, 'POST', '/v1/translate', {
        body: JSON.stringify({ text: 'Warmup.', from: 'en', to: 'tr', engine: 'offline' }),
      });
      assert.equal(warm.status, 200);

      const longText = 'Every morning the developer reads the logs and fixes subtle bugs before breakfast. '.repeat(200);
      const trPromise = rawHttp(portA, 'POST', '/v1/translate', {
        body: JSON.stringify({ text: longText, from: 'en', to: 'tr', engine: 'offline' }),
      });
      await sleep(80);
      const rmPromise = rawHttp(portA, 'DELETE', '/v1/packs/en-tr');
      const [trRes, rmRes] = await Promise.all([trPromise, rmPromise]);
      assert.equal(trRes.status, 200, `Süren çeviri tamamlanmalıydı: ${trRes.status} ${trRes.text}`);
      assert.equal(rmRes.status, 200, `Paket kaldırma tamamlanmalıydı: ${rmRes.status} ${rmRes.text}`);
      assert.deepEqual(rmRes.json, { id: 'en-tr', removed: true });

      const afterRes = await rawHttp(portA, 'POST', '/v1/translate', {
        body: JSON.stringify({ text: 'After removal.', from: 'en', to: 'tr', engine: 'offline' }),
      });
      assert.equal(afterRes.status, 503);
      assert.equal(afterRes.json?.error?.code, 'no_pack');
    } finally {
      await stopDaemon(dA);
    }

    // (b) Çeviri sürerken shutdown
    const homeB = mkTempHome('res-shut-inflight', true);
    const portB = PORT_RES_BASE + 4;
    fs.writeFileSync(path.join(homeB, 'config', 'config.json'), JSON.stringify({ engine: 'offline' }));
    const dB = spawnDaemon('rust', homeB, portB);
    try {
      await waitHealthy(dB);
      const warm = await rawHttp(portB, 'POST', '/v1/translate', {
        body: JSON.stringify({ text: 'Warmup.', from: 'en', to: 'tr', engine: 'offline' }),
      });
      assert.equal(warm.status, 200);
      const workerBefore = findWorkerPids(dB.child.pid);
      assert.equal(workerBefore.length, 1);

      const longText = 'Every morning the developer reads the logs and fixes subtle bugs before breakfast. '.repeat(250);
      const trPromise = rawHttp(portB, 'POST', '/v1/translate', {
        body: JSON.stringify({ text: longText, from: 'en', to: 'tr', engine: 'offline' }),
      }).catch(() => ({ aborted: true }));
      await sleep(80);
      const started = Date.now();
      const shutRes = await rawHttp(portB, 'POST', '/v1/shutdown', { body: '{}' });
      assert.equal(shutRes.status, 200);
      await waitForCond('daemon hızlı kapandı', () => dB.child.exitCode !== null, 4000);
      assert.equal(dB.child.exitCode, 0);
      assert.ok(Date.now() - started < 4000, 'Shutdown çok uzun sürdü');
      await trPromise;
      await waitForCond('worker sahipsiz kalmadı', () => !fs.existsSync(`/proc/${workerBefore[0]}`), 3000);
    } finally {
      await stopDaemon(dB);
    }
  });

  await test('Dayanıklılık: config.json ve plugins.json bozuk + atomic rename ile değiştirme', async () => {
    const home = mkTempHome('res-files', false);
    const port = PORT_RES_BASE + 5;
    const cfgPath = path.join(home, 'config', 'config.json');
    const plPath = path.join(home, 'config', 'plugins.json');

    // Bozuk config.json ile başlatma
    fs.writeFileSync(cfgPath, '{bozuk json');
    let d = spawnDaemon('rust', home, port);
    let sse = null;
    try {
      await waitHealthy(d);
      const brokenCfgBackups = fs.readdirSync(path.join(home, 'config')).filter((f) => f.startsWith('config.json.broken-'));
      assert.equal(brokenCfgBackups.length, 1, 'bozuk config.json yedeklenmeli');
      const cfg0 = await rawHttp(port, 'GET', '/v1/config');
      assert.equal(cfg0.status, 200);
      assert.equal(cfg0.json.engine, 'auto');

      // Atomic rename ile yeni config.json yazıp yeniden başlat
      const cfgTmp = `${cfgPath}.exttmp`;
      fs.writeFileSync(cfgTmp, JSON.stringify({ engine: 'offline', historyLimit: 33 }));
      fs.renameSync(cfgTmp, cfgPath);
      await stopDaemon(d);

      d = spawnDaemon('rust', home, port);
      await waitHealthy(d);
      const cfg1 = await rawHttp(port, 'GET', '/v1/config');
      assert.equal(cfg1.json.engine, 'offline');
      assert.equal(cfg1.json.historyLimit, 33);

      // plugins.json: önce API ile aç, sonra çalışma anında boz ve atomic rename ile geri yükle
      sse = await openSse(port);
      await sse.waitFor('hello');

      const idxPatch = sse.events.length;
      const p1 = await rawHttp(port, 'PATCH', '/v1/plugins/dictionary', { body: '{"enabled":true}' });
      assert.equal(p1.status, 200);
      assert.equal(p1.json.plugins.find((p) => p.name === 'dictionary').enabled, true);
      const evPatch = await sse.waitFor('plugins', idxPatch, 4000);
      assert.equal(evPatch.data.plugins.find((p) => p.name === 'dictionary').enabled, true);

      // Çalışma anında bozuk plugins.json (atomic rename ile)
      const idx1 = sse.events.length;
      const plTmpBad = `${plPath}.badtmp`;
      fs.writeFileSync(plTmpBad, '{bozuk plugins');
      fs.renameSync(plTmpBad, plPath);
      const evBad = await sse.waitFor('plugins', idx1, 4000);
      assert.equal(evBad.data.plugins.find((p) => p.name === 'dictionary').enabled, false);
      const brokenPlBackups = fs.readdirSync(path.join(home, 'config')).filter((f) => f.startsWith('plugins.json.broken-'));
      assert.ok(brokenPlBackups.length >= 1, 'bozuk plugins.json yedeklenmeli');

      // Çalışma anında geçerli plugins.json (atomic rename ile)
      const idx2 = sse.events.length;
      const plTmpGood = `${plPath}.goodtmp`;
      fs.writeFileSync(plTmpGood, JSON.stringify({
        dictionary: { enabled: true },
        tray: { enabled: false },
        ocr: { enabled: false, languages: 'eng+tur+fra' },
      }));
      fs.renameSync(plTmpGood, plPath);
      const evGood = await sse.waitFor('plugins', idx2, 4000);
      assert.equal(evGood.data.plugins.find((p) => p.name === 'dictionary').enabled, true);
      assert.equal(evGood.data.plugins.find((p) => p.name === 'ocr').languages, 'eng+tur+fra');

      // Çalışma anında yerinde yazma (CLOSE_WRITE) ile güncelleme
      const idx3 = sse.events.length;
      fs.writeFileSync(plPath, JSON.stringify({
        dictionary: { enabled: false },
        tray: { enabled: false },
        ocr: { enabled: false, languages: 'eng+tur+spa' },
      }));
      const evInPlace = await sse.waitFor('plugins', idx3, 4000);
      assert.equal(evInPlace.data.plugins.find((p) => p.name === 'dictionary').enabled, false);
      assert.equal(evInPlace.data.plugins.find((p) => p.name === 'ocr').languages, 'eng+tur+spa');
    } finally {
      sse?.close();
      await stopDaemon(d);
    }
  });

  await test('Dayanıklılık: çeviriden hemen sonra SIGTERM → son geçmiş kaydı diskte', async () => {
    const home = mkTempHome('res-sigterm-hist', true);
    const port = PORT_RES_BASE + 6;
    fs.writeFileSync(path.join(home, 'config', 'config.json'), JSON.stringify({ engine: 'offline' }));
    const d = spawnDaemon('rust', home, port);
    try {
      await waitHealthy(d);
      const marker = 'Immediate SIGTERM history flush check 98765.';
      const r = await rawHttp(port, 'POST', '/v1/translate', {
        body: JSON.stringify({ text: marker, from: 'en', to: 'tr', engine: 'offline', source: 'cli' }),
      });
      assert.equal(r.status, 200);
      // 1500ms debounce dolmadan hemen SIGTERM
      await stopDaemon(d, 'SIGTERM');
      assert.equal(d.child.exitCode, 0, 'SIGTERM temiz çıkış (0) vermeli');
      const histFile = path.join(home, 'data', 'history.json');
      assert.ok(fs.existsSync(histFile), 'history.json diskte olmalı');
      const disk = JSON.parse(fs.readFileSync(histFile, 'utf8'));
      assert.equal(disk.items[0]?.text, marker, `Son çeviri diskte bulunamadı: ${JSON.stringify(disk)}`);
    } finally {
      await stopDaemon(d);
    }
  });

  await test('Dayanıklılık: port dolu mesajı', async () => {
    const home1 = mkTempHome('res-port1', false);
    const home2 = mkTempHome('res-port2', false);
    const port = PORT_RES_BASE + 7;
    const d1 = spawnDaemon('rust', home1, port);
    try {
      await waitHealthy(d1);
      const r = spawnSync(RUST_CLI, ['daemon'], {
        env: cleanEnv(home2, port),
        encoding: 'utf8',
        timeout: 5000,
      });
      assert.equal(r.status, 1, `İkinci daemon 1 ile çıkmalıydı: status=${r.status}`);
      const want = `Port ${port} kullanımda. Daemon zaten çalışıyor olabilir (translate-cli status).`;
      assert.ok(r.stderr.includes(want), `Port dolu mesajı eşleşmedi:\nBeklenen: ${want}\nGelen: ${r.stderr}`);
    } finally {
      await stopDaemon(d1);
    }
  });
}

async function main() {
  try {
    await runCompatSuite();
    await runResilienceSuite();
  } finally {
    cleanupAll();
  }
  console.log(`\nÖzet: ${passed} geçti, ${failed} kaldı.`);
  if (failed > 0) {
    console.error('\nBaşarısız testler:');
    for (const f of failures) {
      console.error(`- ${f.name}: ${f.err.message}`);
    }
    process.exitCode = 1;
  }
}

await main();
