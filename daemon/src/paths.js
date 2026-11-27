import os from 'node:os';
import path from 'node:path';

export const APP_ID = 'translate';

/**
 * Platforma göre ayar ve veri dizinleri.
 * TRANSLATE_APP_HOME ortam değişkeni verilirse her şey onun altına yazılır (test/taşınabilir kurulum).
 */
export function resolvePaths(env = process.env, platform = process.platform) {
  const home = os.homedir();
  let configDir;
  let dataDir;

  if (env.TRANSLATE_APP_HOME) {
    configDir = path.join(env.TRANSLATE_APP_HOME, 'config');
    dataDir = path.join(env.TRANSLATE_APP_HOME, 'data');
  } else if (platform === 'win32') {
    const roaming = env.APPDATA || path.join(home, 'AppData', 'Roaming');
    configDir = path.join(roaming, APP_ID);
    dataDir = path.join(env.LOCALAPPDATA || roaming, APP_ID);
  } else if (platform === 'darwin') {
    configDir = path.join(home, 'Library', 'Application Support', APP_ID);
    dataDir = configDir;
  } else {
    configDir = path.join(env.XDG_CONFIG_HOME || path.join(home, '.config'), APP_ID);
    dataDir = path.join(env.XDG_DATA_HOME || path.join(home, '.local', 'share'), APP_ID);
  }

  return {
    configDir,
    dataDir,
    configFile: path.join(configDir, 'config.json'),
    packsFile: path.join(configDir, 'packs.json'),
    pluginsFile: path.join(configDir, 'plugins.json'),
    historyFile: path.join(dataDir, 'history.json'),
    packsDir: path.join(dataDir, 'packs'),
    appDir: path.join(dataDir, 'app'),
  };
}
