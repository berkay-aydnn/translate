import path from 'node:path';
import { run } from './run.js';

/**
 * Windows iskeleti (henüz test edilmedi).
 * Seçili metni almak için Ctrl+C gönderilir, pano okunur ve eski pano içeriği geri yüklenir.
 */
const ps = (script, opts) => run('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script], opts);

export async function readSelection() {
  const r = await ps(
    [
      '$old = Get-Clipboard -Raw -ErrorAction SilentlyContinue',
      'Add-Type -AssemblyName System.Windows.Forms',
      '[System.Windows.Forms.SendKeys]::SendWait("^c")',
      'Start-Sleep -Milliseconds 150',
      '$new = Get-Clipboard -Raw -ErrorAction SilentlyContinue',
      'if ($old -ne $null -and $new -ne $old) { Set-Clipboard -Value $old }',
      '[Console]::OutputEncoding = [Text.Encoding]::UTF8',
      'Write-Output $new',
    ].join('; '),
    { timeoutMs: 5000 },
  );
  return (r?.stdout ?? '').trim();
}

export async function notify(title, body) {
  const esc = (s) => s.replace(/'/g, "''");
  await ps(
    [
      'Add-Type -AssemblyName System.Windows.Forms',
      '$n = New-Object System.Windows.Forms.NotifyIcon',
      '$n.Icon = [System.Drawing.SystemIcons]::Information',
      '$n.Visible = $true',
      `$n.ShowBalloonTip(8000, '${esc(title)}', '${esc(body.slice(0, 500))}', 'Info')`,
      'Start-Sleep -Seconds 8',
      '$n.Dispose()',
    ].join('; '),
    { timeoutMs: 10000 },
  );
}

export async function copyToClipboard(text) {
  const r = await run('clip.exe', [], { input: text });
  return Boolean(r && r.code === 0);
}

export function popupCandidates({ appDir, repoRoot }) {
  return [
    path.join(appDir, 'translate_app.exe'),
    path.join(repoRoot, 'app', 'build', 'windows', 'x64', 'runner', 'Release', 'translate_app.exe'),
  ];
}
