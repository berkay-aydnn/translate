#!/usr/bin/env node
import fs from 'node:fs';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { resolvePaths } from '../src/paths.js';
import { DEFAULT_PORT } from '../src/config.js';
import { parsePairId } from '../src/packs.js';
import { platform } from '../src/platform/index.js';
import { spawnDetached } from '../src/platform/run.js';

const SELF = fileURLToPath(import.meta.url);
const REPO_ROOT = path.resolve(path.dirname(SELF), '..', '..');
const paths = resolvePaths();
/**
 * Daemon'un Node bayrakları (systemd servisi de aynılarını kullanır). Daemon'un işi JSON ve ağ G/Ç'si;
 * JIT derleyicisine ihtiyacı yok. --jitless boşta belleği ~20 MB azaltır. Yerel model alt süreci JIT'li çalışır.
 */
export const DAEMON_NODE_ARGS = ['--jitless'];

const HELP = `translate-cli — çeviri daemon'u ve komut satırı aracı

Kullanım:
  translate-cli popup                    Seçili metni çevirip popup gösterir (kısayol tuşu bunu çalıştırır)
  translate-cli notify                   Seçili metni çevirip masaüstü bildirimi gösterir
  translate-cli open                     Ana pencereyi (ayarlar, paketler, geçmiş) açar
  translate-cli ocr                      Ekrandan bölge seçip çevirir (ocr eklentisi açık olmalı)
  translate-cli <metin...>               Metni çevirir (stdin'den de okur)
      --to <dil>  --from <dil>  --engine auto|online|offline  --json
  translate-cli daemon                   Daemon'u ön planda çalıştırır (systemd bunu kullanır)
  translate-cli status                   Daemon durumu
  translate-cli stop                     Daemon'u durdurur
  translate-cli packs                    Kurulu dil paketleri
  translate-cli packs available [filtre] Kurulabilir paketler (Mozilla kataloğu)
  translate-cli packs install en-tr ...  Paket kurar
  translate-cli packs remove en-tr       Paket kaldırır
  translate-cli config                   Ayarları gösterir
  translate-cli config set <anahtar> <değer>
  translate-cli history [n]              Son çeviriler
`;

function readPort() {
  if (process.env.TRANSLATE_APP_PORT) return Number(process.env.TRANSLATE_APP_PORT);
  try {
    return JSON.parse(fs.readFileSync(paths.configFile, 'utf8')).port || DEFAULT_PORT;
  } catch {
    return DEFAULT_PORT;
  }
}

const port = readPort();
const BASE = `http://127.0.0.1:${port}/v1`;

async function api(method, route, body, { timeoutMs = 30000 } = {}) {
  const res = await fetch(BASE + route, {
    method,
    headers: body ? { 'Content-Type': 'application/json' } : {},
    body: body ? JSON.stringify(body) : undefined,
    signal: AbortSignal.timeout(timeoutMs),
  });
  const data = await res.json();
  if (!res.ok) {
    const err = new Error(data?.error?.message || `HTTP ${res.status}`);
    err.code = data?.error?.code;
    throw err;
  }
  return data;
}

async function isRunning() {
  try {
    const h = await api('GET', '/health', null, { timeoutMs: 800 });
    return h.name === 'translate-daemon';
  } catch {
    return false;
  }
}

/** Daemon çalışmıyorsa arka planda başlatır (systemd kullanılmayan sistemler için). */
async function ensureDaemon() {
  if (await isRunning()) return;
  fs.mkdirSync(paths.dataDir, { recursive: true });
  const log = fs.openSync(path.join(paths.dataDir, 'daemon.log'), 'a');
  const child = spawn(process.execPath, [...DAEMON_NODE_ARGS, SELF, 'daemon'], { detached: true, stdio: ['ignore', log, log] });
  child.unref();
  for (let i = 0; i < 50; i++) {
    await new Promise((r) => setTimeout(r, 100));
    if (await isRunning()) return;
  }
  throw new Error(`Daemon başlatılamadı. Ayrıntı: ${path.join(paths.dataDir, 'daemon.log')}`);
}

function parseFlags(args) {
  const flags = {};
  const rest = [];
  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    if (a === '--json') flags.json = true;
    else if (['--to', '--from', '--engine'].includes(a)) flags[a.slice(2)] = args[++i];
    else rest.push(a);
  }
  return { flags, rest };
}

async function readStdin() {
  if (process.stdin.isTTY) return '';
  const chunks = [];
  for await (const c of process.stdin) chunks.push(c);
  return Buffer.concat(chunks).toString('utf8');
}

function findPopupBinary() {
  let configured = '';
  try {
    configured = JSON.parse(fs.readFileSync(paths.configFile, 'utf8')).popupCommand || '';
  } catch {}
  const list = configured ? [configured] : platform.popupCandidates({ appDir: paths.appDir, repoRoot: REPO_ROOT });
  return list.find((p) => {
    try {
      fs.accessSync(p, fs.constants.X_OK);
      return true;
    } catch {
      return false;
    }
  });
}

/** Önceki popup hâlâ açıksa kapat: her kısayolda taze bir pencere açılır (Wayland'de odak böyle garanti olur). */
function closePreviousPopup(pidFile) {
  try {
    const pid = Number(fs.readFileSync(pidFile, 'utf8'));
    if (!pid) return;
    if (process.platform === 'linux') {
      const cmd = fs.readFileSync(`/proc/${pid}/cmdline`, 'utf8');
      if (!cmd.includes('translate_app')) return;
    }
    process.kill(pid, 'SIGTERM');
  } catch {}
}

async function cmdPopup() {
  await ensureDaemon();
  const bin = findPopupBinary();
  if (!bin) return cmdNotify();
  const pidFile = path.join(paths.dataDir, 'popup.pid');
  closePreviousPopup(pidFile);
  const pid = await spawnDetached(bin, ['--popup', `--port=${port}`]);
  fs.writeFileSync(pidFile, String(pid));
}

async function cmdOpen() {
  await ensureDaemon();
  const bin = findPopupBinary();
  if (!bin) throw new Error('Arayüz kurulu değil. Kurulum için README\'deki adımlara bakın.');
  await spawnDetached(bin, [`--port=${port}`]);
}

async function cmdOcr() {
  await ensureDaemon();
  try {
    const r = await api('POST', '/ocr-translate', {}, { timeoutMs: 130000 });
    await platform.notify(`Ekrandan çeviri (${r.from} → ${r.to})`, r.translation);
    console.log(r.translation);
  } catch (err) {
    if (err.code !== 'ocr_cancelled') await platform.notify('Ekrandan çeviri yapılamadı', err.message);
    throw err;
  }
}

async function cmdNotify() {
  await ensureDaemon();
  try {
    const r = await api('POST', '/translate-selection', {});
    await platform.notify(`Çeviri (${r.from} → ${r.to})`, r.translation);
  } catch (err) {
    await platform.notify('Çeviri yapılamadı', err.message);
    process.exitCode = 1;
  }
}

async function cmdTranslate(args) {
  const { flags, rest } = parseFlags(args);
  const text = rest.length ? rest.join(' ') : await readStdin();
  if (!text.trim()) {
    process.stdout.write(HELP);
    process.exitCode = 1;
    return;
  }
  await ensureDaemon();
  const r = await api('POST', '/translate', { text, from: flags.from, to: flags.to, engine: flags.engine });
  if (flags.json) console.log(JSON.stringify(r, null, 2));
  else {
    console.log(r.translation);
    if (process.stderr.isTTY) {
      const via = r.engine === 'offline' ? `çevrimdışı/${r.provider}` : r.provider;
      console.error(`\x1b[2m[${r.from} → ${r.to} · ${via} · ${r.ms} ms${r.cached ? ' · önbellek' : ''}]\x1b[0m`);
    }
  }
}

const mb = (n) => `${(n / 1e6).toFixed(1)} MB`;

async function cmdPacks([sub, ...args]) {
  await ensureDaemon();
  if (!sub || sub === 'list') {
    const { installed } = await api('GET', '/packs');
    if (!installed.length) console.log('Kurulu paket yok. Örnek: translate-cli packs install en-tr tr-en');
    for (const p of installed) console.log(`${p.id.padEnd(8)} v${p.version.padEnd(6)} ${p.source}`);
  } else if (sub === 'available') {
    const { packs } = await api('GET', '/packs/catalog');
    const f = (args[0] || '').toLowerCase();
    for (const p of packs.filter((p) => !f || p.id.includes(f))) {
      console.log(`${p.installed ? '✓' : ' '} ${p.id.padEnd(8)} v${p.version.padEnd(6)} ${mb(p.size).padStart(9)}${p.experimental ? '  (deneysel)' : ''}`);
    }
  } else if (sub === 'install') {
    if (!args.length) throw new Error('Örnek: translate-cli packs install en-tr tr-en');
    for (const id of args) {
      const pair = parsePairId(id);
      if (!pair) throw new Error(`Geçersiz paket adı: ${id} (örnek: en-de, en-zh-Hans)`);
      const [from, to] = pair;
      process.stdout.write(`${id} indiriliyor... `);
      const r = await api('POST', '/packs', { from, to }, { timeoutMs: 15 * 60 * 1000 });
      console.log(`tamam (v${r.version})`);
    }
  } else if (sub === 'remove') {
    for (const id of args) {
      await api('DELETE', `/packs/${id}`);
      console.log(`${id} kaldırıldı`);
    }
  } else throw new Error(`Bilinmeyen alt komut: packs ${sub}`);
}

async function cmdConfig([sub, key, ...value]) {
  await ensureDaemon();
  if (!sub || sub === 'get') {
    console.log(JSON.stringify(await api('GET', '/config'), null, 2));
  } else if (sub === 'set') {
    const raw = value.join(' ');
    let v = raw;
    if (raw === 'true' || raw === 'false') v = raw === 'true';
    else if (raw !== '' && !Number.isNaN(Number(raw))) v = Number(raw);
    console.log(JSON.stringify(await api('PATCH', '/config', { [key]: v }), null, 2));
  } else throw new Error(`Bilinmeyen alt komut: config ${sub}`);
}

async function main() {
  const [cmd, ...args] = process.argv.slice(2);
  switch (cmd) {
    case 'daemon': {
      const { startDaemon } = await import('../src/daemon.js');
      await startDaemon();
      return;
    }
    case 'popup':
      return cmdPopup();
    case 'notify':
      return cmdNotify();
    case 'open':
      return cmdOpen();
    case 'ocr':
      return cmdOcr();
    case 'status':
      if (!(await isRunning())) {
        console.log('Daemon çalışmıyor.');
        process.exitCode = 3;
        return;
      }
      console.log(JSON.stringify(await api('GET', '/status'), null, 2));
      return;
    case 'stop':
      if (await isRunning()) await api('POST', '/shutdown');
      console.log('Daemon durduruldu.');
      return;
    case 'packs':
      return cmdPacks(args);
    case 'config':
      return cmdConfig(args);
    case 'history': {
      await ensureDaemon();
      const { items } = await api('GET', '/history');
      for (const h of items.slice(0, Number(args[0]) || 10)) console.log(`[${h.from}→${h.to}] ${h.text}\n   ${h.translation}`);
      return;
    }
    case '-h':
    case '--help':
    case 'help':
      process.stdout.write(HELP);
      return;
    case 'translate':
    case 't':
      return cmdTranslate(args);
    default:
      return cmdTranslate(cmd === undefined ? [] : [cmd, ...args]);
  }
}

main().catch((err) => {
  console.error(`Hata: ${err.message}`);
  process.exitCode = 1;
});
