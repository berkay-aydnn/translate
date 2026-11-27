import assert from 'node:assert/strict';
import { mkdtemp, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { captureRegion } from '../src/capture.js';

async function fixture(t, { session = 'wayland', commands = {} } = {}) {
  const dir = await mkdtemp(path.join(tmpdir(), 'translate-ocr-test-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const output = path.join(dir, 'region.png');
  if (commands.grim) await symlink(process.execPath, path.join(dir, 'grim'));
  const execFileImpl = t.mock.fn((command, args, _options, callback) => {
    const execute = commands[command];
    if (!execute) {
      callback(Object.assign(new Error(command), { code: 'ENOENT' }));
      return;
    }
    Promise.resolve()
      .then(() => execute(args))
      .then((stdout) => callback(null, { stdout }), callback);
  });
  return {
    output,
    execFileImpl,
    capture: () => captureRegion(output, {
      env: { XDG_SESSION_TYPE: session, DISPLAY: ':0', PATH: dir },
      platform: 'linux',
      execFileImpl,
    }),
  };
}

function calls(execFileImpl) {
  return execFileImpl.mock.calls.map(({ arguments: [command, args] }) => [command, args]);
}

test('KDE Spectacle önceliklidir', async (t) => {
  const f = await fixture(t, { commands: { spectacle: (args) => writeFile(args.at(-1), 'PNG') } });
  await f.capture();
  assert.deepEqual(calls(f.execFileImpl), [
    ['spectacle', ['-r', '-b', '-n', '-o', f.output]],
  ]);
});

test('Wayland yedeği slurp geometrisini grim’e tek argüman olarak geçirir', async (t) => {
  const f = await fixture(t, {
    commands: {
      slurp: () => '12,34 200x80\n',
      grim: (args) => writeFile(args.at(-1), 'PNG'),
    },
  });
  await f.capture();
  assert.deepEqual(calls(f.execFileImpl), [
    ['spectacle', ['-r', '-b', '-n', '-o', f.output]],
    ['slurp', []],
    ['grim', ['-g', '12,34 200x80', f.output]],
  ]);
});

test('X11, maim kuruluysa onu kullanır', async (t) => {
  const f = await fixture(t, {
    session: 'x11',
    commands: { maim: (args) => writeFile(args.at(-1), 'PNG') },
  });
  await f.capture();
  assert.deepEqual(calls(f.execFileImpl).map(([command]) => command), ['spectacle', 'maim']);
});

test('X11, maim yoksa ImageMagick import aracını kullanır', async (t) => {
  const f = await fixture(t, {
    session: 'x11',
    commands: { import: ([output]) => writeFile(output, 'PNG') },
  });
  await f.capture();
  assert.deepEqual(calls(f.execFileImpl), [
    ['spectacle', ['-r', '-b', '-n', '-o', f.output]],
    ['maim', ['-s', f.output]],
    ['import', [f.output]],
  ]);
});

test('Wayland araçları eksikse Fedora kurulum komutu önerilir', async (t) => {
  const f = await fixture(t);
  await assert.rejects(f.capture(), /sudo dnf install spectacle/);
  assert.deepEqual(calls(f.execFileImpl).map(([command]) => command), ['spectacle']);
});

test('Spectacle dosya üretmeden kapanırsa ikinci bölge seçimi açılmaz', async (t) => {
  const f = await fixture(t, { commands: { spectacle: () => '' } });
  await assert.rejects(f.capture(), /Ekran görüntüsü oluşmadı/);
  assert.equal(f.execFileImpl.mock.callCount(), 1);
});
