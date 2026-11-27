import path from 'node:path';
import { run } from './run.js';

/**
 * macOS iskeleti (henüz test edilmedi).
 * Seçili metni almak için Cmd+C gönderilir, pano okunur ve eski pano içeriği geri yüklenir.
 * Not: osascript ile tuş göndermek için Sistem Ayarları → Gizlilik → Erişilebilirlik izni gerekir.
 */
export async function readSelection() {
  const before = (await run('pbpaste'))?.stdout ?? '';
  await run('osascript', ['-e', 'tell application "System Events" to keystroke "c" using command down']);
  await new Promise((r) => setTimeout(r, 150));
  const text = ((await run('pbpaste'))?.stdout ?? '').trim();
  if (text !== before.trim()) await run('pbcopy', [], { input: before });
  return text;
}

export async function notify(title, body) {
  const esc = (s) => s.replace(/\\/g, '\\\\').replace(/"/g, '\\"');
  await run('osascript', ['-e', `display notification "${esc(body.slice(0, 500))}" with title "${esc(title)}"`]);
}

export async function copyToClipboard(text) {
  const r = await run('pbcopy', [], { input: text });
  return Boolean(r && r.code === 0);
}

export function popupCandidates({ appDir, repoRoot }) {
  return [
    path.join(appDir, 'translate_app.app', 'Contents', 'MacOS', 'translate_app'),
    path.join(repoRoot, 'app', 'build', 'macos', 'Build', 'Products', 'Release', 'translate_app.app', 'Contents', 'MacOS', 'translate_app'),
  ];
}
