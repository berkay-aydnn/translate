#!/usr/bin/env node
/**
 * Translate sistem tepsisi eklentisi (KDE StatusNotifierItem + com.canonical.dbusmenu).
 *
 * Daemon tarafından şu komutla başlatılır:
 *   node plugins/tray/index.js --port=<port>
 *
 * stdin kapandığında ya da SIGTERM/SIGINT alındığında temizce sonlanır.
 */

import { spawn } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import dbus from 'dbus-next';
import { DaemonClient } from './daemon.js';
import { MENU_PATH, TrayMenu } from './dbusmenu.js';
import { SNI_PATH, StatusNotifierItem } from './sni.js';

const { Message } = dbus;

const DEFAULT_PORT = 47321;
const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const CLI_PATH = path.join(REPO_ROOT, 'daemon', 'bin', 'translate-cli.js');
const WATCHER_SERVICE = 'org.kde.StatusNotifierWatcher';
const WATCHER_PATH = '/StatusNotifierWatcher';

function parsePort(argv) {
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg.startsWith('--port=')) {
      const value = Number(arg.slice('--port='.length));
      if (Number.isInteger(value) && value > 0 && value <= 65535) return value;
    } else if (arg === '--port' && i + 1 < argv.length) {
      const value = Number(argv[i + 1]);
      if (Number.isInteger(value) && value > 0 && value <= 65535) return value;
    }
  }
  const envPort = Number(process.env.TRANSLATE_APP_PORT);
  if (Number.isInteger(envPort) && envPort > 0 && envPort <= 65535) return envPort;
  return DEFAULT_PORT;
}

const port = parsePort(process.argv.slice(2));
const daemon = new DaemonClient(port);

let bus = null;
let shuttingDown = false;

/** translate-cli komutunu ayrık (detached) süreç olarak çalıştırır. */
function runCli(args) {
  const child = spawn(process.execPath, [CLI_PATH, ...args], {
    detached: true,
    stdio: 'ignore',
    env: { ...process.env, TRANSLATE_APP_PORT: String(port) },
  });
  child.on('error', (err) => {
    console.error(`[tepsi] translate-cli çalıştırılamadı (${args.join(' ')}):`, err.message);
  });
  child.unref();
}

const menu = new TrayMenu({
  engine: 'auto',
  onTranslateSelection: () => runCli(['popup']),
  onOpenWindow: () => runCli(['open']),
  onSelectEngine: async (engine) => {
    const cfg = await daemon.setEngine(engine);
    applyEngine(cfg?.engine || engine);
  },
  onHideTray: async () => {
    await daemon.disableTray();
  },
});

const sni = new StatusNotifierItem({
  engine: 'auto',
  onActivate: () => runCli(['popup']),
});

function applyEngine(engine) {
  if (!engine) return;
  menu.setEngine(engine);
  sni.setEngine(engine);
}

async function syncConfig() {
  try {
    const cfg = await daemon.getConfig();
    applyEngine(cfg?.engine);
  } catch {
    // Daemon henüz erişilebilir değilse sorun değil; SSE bağlanınca yeniden eşitlenir.
  }
}

async function registerStatusNotifierItem() {
  if (!bus || shuttingDown) return;
  try {
    await bus.call(
      new Message({
        destination: WATCHER_SERVICE,
        path: WATCHER_PATH,
        interface: WATCHER_SERVICE,
        member: 'RegisterStatusNotifierItem',
        signature: 's',
        body: [SNI_PATH],
      })
    );
  } catch (err) {
    if (!shuttingDown) {
      console.warn('[tepsi] StatusNotifierWatcher kaydı başarısız:', err?.message || err);
    }
  }
}

async function watchStatusNotifierWatcher() {
  if (!bus || shuttingDown) return;
  try {
    const dbusObj = await bus.getProxyObject('org.freedesktop.DBus', '/org/freedesktop/DBus');
    const dbusIface = dbusObj.getInterface('org.freedesktop.DBus');
    dbusIface.on('NameOwnerChanged', (name, _oldOwner, newOwner) => {
      if (name === WATCHER_SERVICE && newOwner && !shuttingDown) {
        registerStatusNotifierItem();
      }
    });
  } catch (err) {
    if (!shuttingDown) {
      console.warn('[tepsi] StatusNotifierWatcher izlenemedi:', err?.message || err);
    }
  }
}

function shutdown() {
  if (shuttingDown) return;
  shuttingDown = true;

  daemon.stop();

  if (bus) {
    try {
      bus.unexport(SNI_PATH);
      bus.unexport(MENU_PATH);
    } catch {}
    try {
      bus.disconnect();
    } catch {}
    bus = null;
  }

  try {
    process.stdin.destroy();
  } catch {}

  // Bekleyen bir tutamaç kalırsa sürecin askıda kalmasını önle.
  setTimeout(() => process.exit(0), 300).unref();
}

// Daemon stdin borusunu kapattığında ya da sonlandırma sinyali geldiğinde temizce çık.
process.stdin.resume();
process.stdin.once('end', shutdown);
process.stdin.once('close', shutdown);
process.on('SIGTERM', shutdown);
process.on('SIGINT', shutdown);

async function main() {
  // Açılışta mevcut motor bilgisini almaya çalış (başarısız olsa bile tepsiyi başlat).
  await syncConfig();
  if (shuttingDown) return;

  bus = dbus.sessionBus();
  bus.on('error', (err) => {
    if (!shuttingDown) {
      console.error('[tepsi] D-Bus oturum veri yolu hatası:', err?.message || err);
    }
  });

  bus.export(SNI_PATH, sni);
  bus.export(MENU_PATH, menu);

  await registerStatusNotifierItem();
  await watchStatusNotifierWatcher();
  if (shuttingDown) return;

  daemon.startEvents({
    onConfig: (cfg) => applyEngine(cfg?.engine),
    onConnected: () => syncConfig(),
  });
}

main().catch((err) => {
  if (!shuttingDown) {
    console.error('[tepsi] Başlatma hatası:', err?.message || err);
    process.exitCode = 1;
    shutdown();
  }
});
