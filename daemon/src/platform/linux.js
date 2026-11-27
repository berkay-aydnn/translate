import path from 'node:path';
import { run } from './run.js';
import { AppError } from '../errors.js';

/**
 * Linux: fareyle seçilen metin "PRIMARY" seçiminde durur; Ctrl+C taklidine gerek yoktur.
 *   Wayland → wl-paste (wl-clipboard). KDE/wlroots odak almadan okur.
 *   X11     → xclip veya xsel
 * PRIMARY boşsa normal panoya (CLIPBOARD) bakılır.
 */
function candidates(env) {
  const wayland = Boolean(env.WAYLAND_DISPLAY);
  const list = [];
  if (wayland) {
    list.push(['wl-paste', ['--primary', '--no-newline']], ['wl-paste', ['--no-newline']]);
  }
  list.push(
    ['xclip', ['-o', '-selection', 'primary']],
    ['xsel', ['--primary', '--output']],
    ['xclip', ['-o', '-selection', 'clipboard']],
    ['xsel', ['--clipboard', '--output']],
  );
  return list;
}

export async function readSelection(env = process.env) {
  let anyTool = false;
  for (const [cmd, args] of candidates(env)) {
    const r = await run(cmd, args, { timeoutMs: 1500 });
    if (r === null) continue;
    anyTool = true;
    const text = r.code === 0 ? r.stdout.trim() : '';
    if (text) return text;
  }
  if (!anyTool) {
    throw new AppError('Seçili metni okumak için wl-clipboard (Wayland) ya da xclip/xsel (X11) kurulu olmalı.', {
      status: 500,
      code: 'no_clipboard_tool',
    });
  }
  return '';
}

export async function notify(title, body) {
  const r = await run('notify-send', ['--app-name=Translate', '--icon=accessories-dictionary', '--expire-time=8000', title, body.slice(0, 1500)]);
  if (r === null) console.log(`${title}\n${body}`);
}

export async function copyToClipboard(text) {
  for (const [cmd, args] of [['wl-copy', []], ['xclip', ['-selection', 'clipboard']], ['xsel', ['--clipboard', '--input']]]) {
    const r = await run(cmd, args, { input: text });
    if (r && r.code === 0) return true;
  }
  return false;
}

export function popupCandidates({ appDir, repoRoot }) {
  return [
    path.join(appDir, 'translate_app'),
    path.join(repoRoot, 'app', 'build', 'linux', 'x64', 'release', 'bundle', 'translate_app'),
    path.join(repoRoot, 'app', 'build', 'linux', 'x64', 'debug', 'bundle', 'translate_app'),
  ];
}
