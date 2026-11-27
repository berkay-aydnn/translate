import { execFile } from 'node:child_process';
import { constants } from 'node:fs';
import { access, mkdir, stat, symlink, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';

// Spectacle'ı kullanıcının kendi ayarlarına dokunmadan, yalnızca bu çağrı için
// "fareyi bırakınca yakala" moduyla çalıştırır. Böylece Enter/onay gerekmez ve
// kullanıcının spectaclerc dosyasına son kayıt konumu gibi şeyler yazılmaz.
async function spectacleEnv(output, env) {
  const configHome = path.join(path.dirname(output), 'spectacle-config');
  await mkdir(configHome, { recursive: true });
  await writeFile(path.join(configHome, 'spectaclerc'), [
    '[General]',
    'useReleaseToCapture=true',
    'showMagnifier=ShowMagnifierNever',
    'rememberSelectionRect=Never',
    '',
  ].join('\n'));
  // Tema/renkler kaybolmasın diye kdeglobals'ı bağla.
  const userConfig = env.XDG_CONFIG_HOME || path.join(env.HOME || homedir(), '.config');
  await symlink(path.join(userConfig, 'kdeglobals'), path.join(configHome, 'kdeglobals')).catch(() => {});
  return { ...env, XDG_CONFIG_HOME: configHome };
}

async function hasGrim(env) {
  for (const dir of (env.PATH ?? '/usr/bin:/bin').split(path.delimiter)) {
    try {
      await access(path.join(dir, 'grim'), constants.X_OK);
      return true;
    } catch (error) {
      if (!['ENOENT', 'ENOTDIR', 'EACCES'].includes(error.code)) throw error;
    }
  }
  return false;
}

export async function captureRegion(output, {
  env = process.env,
  platform = process.platform,
  execFileImpl = execFile,
  signal,
} = {}) {
  if (platform !== 'linux') {
    throw new Error(`Ekrandan OCR şu anda yalnızca Linux'ta destekleniyor (${platform}).`);
  }

  const run = promisify(execFileImpl);
  const runIfInstalled = async (command, args, commandEnv = env) => {
    try {
      return await run(command, args, { env: commandEnv, signal });
    } catch (error) {
      if (error.code === 'ENOENT') return null;
      if (signal?.aborted) throw error;
      const detail = error.stderr?.trim();
      throw new Error(`Ekran bölgesi alınamadı (${command}).${detail ? ` ${detail}` : ''}`);
    }
  };

  const verifyCapture = async () => {
    const file = await stat(output).catch((error) => {
      if (error.code === 'ENOENT') return undefined;
      throw error;
    });
    if (!file?.isFile() || file.size === 0) {
      throw new Error('Ekran görüntüsü oluşmadı. Bir bölge seçip tekrar deneyin.');
    }
  };

  if (await runIfInstalled('spectacle', ['-r', '-b', '-n', '-o', output], await spectacleEnv(output, env))) {
    return verifyCapture();
  }

  const wayland = env.XDG_SESSION_TYPE === 'wayland'
    || (env.XDG_SESSION_TYPE !== 'x11' && Boolean(env.WAYLAND_DISPLAY));
  if (wayland) {
    if (await hasGrim(env)) {
      const selection = await runIfInstalled('slurp', []);
      if (selection) {
        const geometry = selection.stdout.trim();
        if (!geometry) throw new Error('Ekran bölgesi seçilmedi.');
        if (await runIfInstalled('grim', ['-g', geometry, output])) return verifyCapture();
      }
    }
    throw new Error('Wayland ekran görüntüsü aracı bulunamadı. Fedora: sudo dnf install spectacle (grim destekli oturumlarda: sudo dnf install grim slurp).');
  }

  if (await runIfInstalled('maim', ['-s', output])
    || await runIfInstalled('import', [output])) {
    return verifyCapture();
  }
  throw new Error('X11 ekran görüntüsü aracı bulunamadı. Fedora: sudo dnf install maim (veya sudo dnf install ImageMagick).');
}
