import fs from 'node:fs/promises';
import path from 'node:path';

export async function readJson(file, fallback) {
  try {
    return JSON.parse(await fs.readFile(file, 'utf8'));
  } catch (err) {
    if (err.code === 'ENOENT') return fallback;
    if (err instanceof SyntaxError) {
      // Bozuk dosyayı kaybetmeyelim; yedekleyip varsayılanla devam edelim.
      const backup = `${file}.broken-${Date.now()}`;
      await fs.rename(file, backup).catch(() => {});
      console.warn(`[uyarı] ${file} okunamadı (geçersiz JSON). Yedek: ${backup}`);
      return fallback;
    }
    throw err;
  }
}

/** Yarım yazılmış dosya kalmaması için önce geçici dosyaya yazıp sonra yeniden adlandırır. */
export async function writeJsonAtomic(file, data) {
  await fs.mkdir(path.dirname(file), { recursive: true });
  const tmp = `${file}.${process.pid}.tmp`;
  await fs.writeFile(tmp, JSON.stringify(data, null, 2) + '\n', 'utf8');
  await fs.rename(tmp, file);
}
