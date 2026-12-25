import {spawn} from 'node:child_process';
import {homedir} from 'node:os';

export const LAUNCHD_PATH = '/usr/bin:/bin:/usr/sbin:/sbin';
const START = Buffer.from('\0OMGUI_LOGIN_PATH=');
const SCRIPT = String.raw`/usr/bin/printf '\000OMGUI_LOGIN_PATH='; /usr/bin/printenv PATH; /usr/bin/printf '\000'`;
const TIMEOUT_MS = 5_000;
const MAX_OUTPUT = 1024 * 1024;

type Run = (shell: string, args: string[], env: NodeJS.ProcessEnv, timeout: number) => Promise<string>;

function framedPath(output: Buffer) {
  const start = output.indexOf(START);
  const end = start < 0 ? -1 : output.indexOf(0, start + START.length);
  return end < 0 ? undefined : output.toString('utf8', start + START.length, end).replace(/\n$/, '');
}

function runShell(shell: string, args: string[], env: NodeJS.ProcessEnv, timeout: number) {
  return new Promise<string>((resolve, reject) => {
    const child = spawn(shell, args, {env, detached: true, stdio: ['ignore', 'pipe', 'ignore']});
    const chunks: Buffer[] = [];
    let bytes = 0;
    let settled = false;
    const settle = (error: Error | undefined, path = '') => {
      if (settled) return;
      settled = true;
      if (error) reject(error);
      else resolve(path);
    };
    const stop = (error?: Error) => {
      clearTimeout(deadline);
      child.stdout.destroy();
      if (child.pid) {
        try { process.kill(-child.pid, 'SIGKILL'); } catch {}
      }
      settle(error ?? new Error('The login shell did not report PATH'));
    };
    const deadline = setTimeout(() => stop(new Error('The login shell did not report PATH in time')), timeout);
    child.once('error', stop);
    child.once('close', () => stop());
    child.stdout.on('data', (chunk: Buffer) => {
      if (settled) return;
      bytes += chunk.length;
      if (bytes > MAX_OUTPUT) return stop(new Error('The login shell printed too much output'));
      chunks.push(chunk);
      const path = framedPath(Buffer.concat(chunks));
      if (path !== undefined) settle(undefined, path);
    });
  });
}

function localBin(home: () => string) {
  try {
    const dir = home();
    return dir.startsWith('/') && !dir.includes(':') ? [`${dir}/.local/bin`] : [];
  } catch {
    return [];
  }
}

export async function loginShellPath({env = process.env, home = homedir, run = runShell, timeout = TIMEOUT_MS}: {
  env?: NodeJS.ProcessEnv; home?: () => string; run?: Run; timeout?: number;
} = {}) {
  if (env.PATH !== undefined && env.PATH !== LAUNCHD_PATH) return undefined;
  const shell = env.SHELL?.startsWith('/') ? env.SHELL : '/bin/zsh';
  let entries: string[] = [];
  try {
    entries = (await run(shell, ['-i', '-l', '-c', SCRIPT], {...env, PATH: LAUNCHD_PATH}, timeout)).split(':').filter(entry => entry.startsWith('/'));
  } catch {}
  if (!entries.length) entries = ['/opt/homebrew/bin', '/usr/local/bin', ...localBin(home)];
  return [...new Set([...entries, ...LAUNCHD_PATH.split(':')])].join(':');
}
