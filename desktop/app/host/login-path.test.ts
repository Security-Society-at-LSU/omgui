import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {chmod, mkdtemp, readFile, rm, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test, type TestContext} from 'node:test';
import {LAUNCHD_PATH, loginShellPath} from './login-path';

const refuse = async () => assert.fail('the login shell must not run');
const fallback = `/opt/homebrew/bin:/usr/local/bin:/Users/a/.local/bin:${LAUNCHD_PATH}`;

test('a PATH chosen by a terminal or a test fixture is kept without starting a shell', async () => {
  assert.equal(await loginShellPath({env: {PATH: '/fixture/bin', SHELL: '/bin/zsh'}, run: refuse, home: () => assert.fail('home')}), undefined);
});

test('a Finder launch adopts the login shell PATH ahead of the launchd defaults', async () => {
  const calls: unknown[] = [];
  const path = await loginShellPath({env: {PATH: LAUNCHD_PATH, SHELL: '/opt/homebrew/bin/fish'}, async run(shell, args, env) {
    calls.push([shell, args.slice(0, 3), env.PATH]);
    return '/opt/homebrew/bin:/Users/a/.local/bin:relative/bin::/usr/bin:/bin';
  }});
  assert.equal(path, '/opt/homebrew/bin:/Users/a/.local/bin:/usr/bin:/bin:/usr/sbin:/sbin');
  assert.deepEqual(calls, [['/opt/homebrew/bin/fish', ['-i', '-l', '-c'], LAUNCHD_PATH]]);
});

test('a failing or empty login shell falls back to the usual install folders', async () => {
  for (const run of [async () => { throw new Error('timed out'); }, async () => '', async () => 'relative/bin']) {
    assert.equal(await loginShellPath({env: {SHELL: 'zsh'}, home: () => '/Users/a', run}), fallback);
  }
});

test('the fallback leaves out a home folder that is unknown, relative or would split PATH', async () => {
  const without = `/opt/homebrew/bin:/usr/local/bin:${LAUNCHD_PATH}`;
  for (const home of [() => { throw new Error('no home'); }, () => 'relative', () => '/Users/a:/tmp']) {
    assert.equal(await loginShellPath({env: {}, home, run: async () => ''}), without);
  }
});

async function shell(t: TestContext, body: string) {
  const dir = await mkdtemp(join(tmpdir(), 'omgui-login-path-'));
  t.after(() => rm(dir, {recursive: true, force: true}));
  const file = join(dir, 'shell');
  await writeFile(file, `#!/bin/sh\n${body}\n`);
  await chmod(file, 0o700);
  return {dir, file};
}

if (process.platform !== 'win32') {
  test('a real login shell reports its exact PATH past whatever its startup files print', async t => {
    const {dir, file} = await shell(t, 'echo "startup OMGUI_LOGIN_PATH= noise"\nPATH="$PATH:$EXTRA" exec /bin/sh -c "$4"');
    const extra = join(dir, 'tools bin ');
    const path = await loginShellPath({env: {PATH: LAUNCHD_PATH, SHELL: file, EXTRA: extra}, home: () => '/Users/a'});
    assert.equal(path, `${LAUNCHD_PATH}:${extra}`);
  });

  test('a login shell that stops before closing its PATH report falls back', async t => {
    const {file} = await shell(t, String.raw`/usr/bin/printf '\000OMGUI_LOGIN_PATH=/opt/partial'`);
    assert.equal(await loginShellPath({env: {PATH: LAUNCHD_PATH, SHELL: file}, home: () => '/Users/a'}), fallback);
  });

  test('a successful login shell still runs its exit handlers', {timeout: 5_000}, async t => {
    const {dir, file} = await shell(t, `trap 'echo logged-out > "$SIGNAL"' EXIT\n/bin/sh -c "$4"`);
    const signal = join(dir, 'signal');
    execFileSync('mkfifo', [signal]);
    const loggedOut = readFile(signal, 'utf8');
    assert.equal(await loginShellPath({env: {PATH: LAUNCHD_PATH, SHELL: file, SIGNAL: signal}}), LAUNCHD_PATH);
    assert.equal(await loggedOut, 'logged-out\n');
  });

  test('a login shell that hangs and ignores SIGTERM is killed with its children at the deadline', {timeout: 5_000}, async t => {
    const {dir, file} = await shell(t, `trap '' TERM\n/bin/sleep 30 > "$HOLD" &\nwait`);
    const hold = join(dir, 'hold');
    execFileSync('mkfifo', [hold]);
    const released = readFile(hold, 'utf8');
    const started = Date.now();
    assert.equal(await loginShellPath({env: {PATH: LAUNCHD_PATH, SHELL: file, HOLD: hold}, home: () => '/Users/a', timeout: 300}), fallback);
    assert.equal(await released, '');
    assert.ok(Date.now() - started < 3_000);
  });
}
