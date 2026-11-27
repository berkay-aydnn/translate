import { spawn } from 'node:child_process';

/** Bir komutu çalıştırıp stdout'unu döndürür. Komut yoksa `null` döner (ENOENT). */
export function run(cmd, args = [], { timeoutMs = 3000, input } = {}) {
  return new Promise((resolve, reject) => {
    let child;
    try {
      child = spawn(cmd, args, { stdio: ['pipe', 'pipe', 'pipe'] });
    } catch (err) {
      return err.code === 'ENOENT' ? resolve(null) : reject(err);
    }
    const out = [];
    const errOut = [];
    const timer = setTimeout(() => child.kill('SIGKILL'), timeoutMs);
    child.stdout.on('data', (d) => out.push(d));
    child.stderr.on('data', (d) => errOut.push(d));
    child.on('error', (err) => {
      clearTimeout(timer);
      err.code === 'ENOENT' ? resolve(null) : reject(err);
    });
    child.on('close', (code) => {
      clearTimeout(timer);
      resolve({ code, stdout: Buffer.concat(out).toString('utf8'), stderr: Buffer.concat(errOut).toString('utf8') });
    });
    if (input !== undefined) child.stdin.end(input);
    else child.stdin.end();
  });
}

/** Arka planda, ebeveynden bağımsız bir süreç başlatır (popup gibi). */
export function spawnDetached(cmd, args = [], env = process.env) {
  return new Promise((resolve, reject) => {
    const child = spawn(cmd, args, { detached: true, stdio: 'ignore', env });
    child.once('error', reject);
    child.once('spawn', () => {
      child.unref();
      resolve(child.pid);
    });
  });
}
