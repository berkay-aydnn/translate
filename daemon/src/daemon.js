import fs from 'node:fs/promises';
import { readFileSync } from 'node:fs';
import { resolvePaths } from './paths.js';
import { Config } from './config.js';
import { PackManager } from './packs.js';
import { BergamotEngine } from './engines/bergamot.js';
import { History } from './history.js';
import { Translator } from './translator.js';
import { createServer } from './server.js';
import { platform } from './platform/index.js';
import { PluginManager } from './plugins.js';
import { PluginHost } from './plugin-host.js';
import { OcrBridge } from './ocr.js';

export const VERSION = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8')).version;

export async function startDaemon({ paths = resolvePaths(), port: portOverride } = {}) {
  await fs.mkdir(paths.configDir, { recursive: true });
  await fs.mkdir(paths.packsDir, { recursive: true });

  const config = await new Config(paths.configFile).load();
  const cfg = config.get();
  const packs = await new PackManager(paths).load();
  const bergamot = new BergamotEngine({ idleSeconds: cfg.offlineIdleUnloadSeconds });
  const history = await new History({ file: paths.historyFile, limit: cfg.historyLimit }).load();
  const plugins = await new PluginManager(paths.pluginsFile).load();
  const translator = new Translator({ config, packs, bergamot, history, plugins });
  // Öncelik: çağıran → TRANSLATE_APP_PORT (CLI ile aynı) → config.json
  const envPort = Number(process.env.TRANSLATE_APP_PORT);
  const port = portOverride || (Number.isInteger(envPort) && envPort > 0 ? envPort : cfg.port);
  const pluginHost = new PluginHost({ plugins, port });
  const ocr = new OcrBridge({ plugins, port });

  const app = {
    paths,
    config,
    packs,
    bergamot,
    history,
    translator,
    platform,
    plugins,
    pluginHost,
    ocr,
    status: () => ({
      version: VERSION,
      pid: process.pid,
      uptimeSeconds: Math.round(process.uptime()),
      memoryMB: Math.round(process.memoryUsage().rss / 1e6),
      engine: config.get().engine,
      ...translator.status(),
      packs: packs.list().map((p) => p.id),
      plugins: Object.fromEntries(plugins.list().map((p) => [p.name, p.enabled])),
      pluginProcesses: pluginHost.status(),
      paths,
    }),
    shutdown: async (reason) => {
      console.log(`[daemon] kapanıyor (${reason})`);
      server.close();
      pluginHost.stopAll();
      plugins.close();
      for (const res of sseClients) res.end();
      await history.flush();
      await bergamot.unload();
      process.exit(0);
    },
  };

  const { server, broadcast, sseClients } = createServer({ app, port, version: VERSION });

  translator.on('translation', (r) => broadcast('translation', r));
  config.on('change', (c) => {
    bergamot.setIdleSeconds(c.offlineIdleUnloadSeconds);
    history.setLimit(c.historyLimit);
    broadcast('config', config.publicView());
  });
  packs.on('change', (s) => broadcast('packs', s));
  packs.on('progress', (p) => broadcast('pack-progress', p));
  plugins.on('change', (list) => {
    pluginHost.sync();
    broadcast('plugins', { plugins: list });
  });

  await new Promise((resolve, reject) => {
    server.once('error', (err) => {
      if (err.code === 'EADDRINUSE') {
        reject(new Error(`Port ${port} kullanımda. Daemon zaten çalışıyor olabilir (translate-cli status).`));
      } else reject(err);
    });
    server.listen(port, '127.0.0.1', resolve);
  });

  plugins.watch();
  pluginHost.sync();

  for (const sig of ['SIGINT', 'SIGTERM']) process.on(sig, () => app.shutdown(sig));

  console.log(`[daemon] translate-daemon ${VERSION} → http://127.0.0.1:${port}`);
  console.log(`[daemon] ayarlar: ${paths.configFile}`);
  console.log(`[daemon] açık eklentiler: ${plugins.list().filter((p) => p.enabled).map((p) => p.name).join(', ') || '(yok)'}`);
  console.log(`[daemon] paketler: ${packs.list().map((p) => p.id).join(', ') || '(yok)'}`);
  return app;
}
