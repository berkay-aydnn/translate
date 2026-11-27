import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

/**
 * Ayrı süreç olarak çalışan eklentileri (ör. sistem tepsisi) plugins.json'a göre başlatır/durdurur.
 * Kapalı eklentinin süreci yoktur → hiç bellek/CPU kullanmaz.
 *
 * Eklenti süreci şu argümanlarla başlatılır:  --port=<daemon portu>
 * Daemon'un HTTP API'sini kullanır; daemon kapanınca (stdin kapanır) kendisi de çıkmalıdır.
 */
const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');

export const PROCESS_PLUGINS = {
  // --jitless: boşta bekleyen tepsi sürecinin JIT'e ihtiyacı yok; RSS ~85 → ~62 MB.
  tray: { entry: path.join(ROOT, 'plugins', 'tray', 'index.js'), nodeArgs: ['--jitless'] },
};

const MAX_RESTARTS = 3;

export class PluginHost {
  constructor({ plugins, port, env = process.env }) {
    this.plugins = plugins;
    this.port = port;
    this.env = env;
    this.children = new Map(); // ad → { child, restarts }
  }

  sync() {
    for (const [name, spec] of Object.entries(PROCESS_PLUGINS)) {
      const want = this.plugins.isEnabled(name);
      const running = this.children.has(name);
      if (want && !running) this._start(name, spec, 0);
      if (!want && running) this._stop(name);
    }
  }

  status() {
    return Object.fromEntries(Object.keys(PROCESS_PLUGINS).map((n) => [n, { running: this.children.has(n), pid: this.children.get(n)?.child.pid ?? null }]));
  }

  _start(name, spec, restarts) {
    const { entry, nodeArgs = [] } = spec;
    if (!existsSync(entry)) {
      console.warn(`[eklenti] ${name} açık ama ${entry} bulunamadı`);
      return;
    }
    // stdin 'pipe': daemon ölürse borunun kapanmasından eklenti bunu anlar ve çıkar.
    const child = spawn(process.execPath, [...nodeArgs, entry, `--port=${this.port}`], { stdio: ['pipe', 'inherit', 'inherit'], env: this.env });
    const rec = { child, restarts, stopping: false };
    this.children.set(name, rec);
    console.log(`[eklenti] ${name} başlatıldı (pid ${child.pid})`);
    child.on('exit', (code, signal) => {
      if (this.children.get(name) !== rec) return;
      this.children.delete(name);
      if (rec.stopping || !this.plugins.isEnabled(name)) return;
      if (restarts < MAX_RESTARTS) {
        console.warn(`[eklenti] ${name} kapandı (kod ${code}, ${signal}); yeniden başlatılıyor`);
        setTimeout(() => this.plugins.isEnabled(name) && !this.children.has(name) && this._start(name, spec, restarts + 1), 1000 * (restarts + 1)).unref();
      } else {
        console.error(`[eklenti] ${name} art arda çöktü; durduruldu. Ayrıntı için daemon günlüğüne bakın.`);
      }
    });
    child.on('error', (err) => console.error(`[eklenti] ${name} başlatılamadı:`, err.message));
  }

  _stop(name) {
    const rec = this.children.get(name);
    if (!rec) return;
    rec.stopping = true;
    this.children.delete(name);
    rec.child.stdin.end();
    rec.child.kill('SIGTERM');
    console.log(`[eklenti] ${name} durduruldu`);
  }

  stopAll() {
    for (const name of [...this.children.keys()]) this._stop(name);
  }
}
