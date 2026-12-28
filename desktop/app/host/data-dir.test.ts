import assert from 'node:assert/strict';
import { test } from 'node:test';
import { resolveDataDir } from './data-dir';

for (const [name, host, expected] of [
  ['Linux uses an absolute XDG data home before any home or APPDATA', {
    platform: 'linux',
    env: { XDG_DATA_HOME: '/var/lib/local-profile', HOME: '/home/local', APPDATA: '/roaming' },
    homeDir: () => '/home/system',
    tempDir: () => '/tmp',
  }, '/var/lib/local-profile/omgui'],
  ['macOS honors HOME ahead of the OS home when XDG is not absolute', {
    platform: 'darwin',
    env: { XDG_DATA_HOME: 'other-profile', HOME: '/Users/local', APPDATA: '/roaming' },
    homeDir: () => '/Users/system',
    tempDir: () => '/tmp',
  }, '/Users/local/.local/share/omgui'],
  ['a relative HOME is anchored to the desktop host cwd', {
    platform: 'linux',
    cwd: '/opt/desktop',
    env: { HOME: 'profiles/local' },
    homeDir: () => '/home/system',
    tempDir: () => '/tmp',
  }, '/opt/desktop/profiles/local/.local/share/omgui'],
  ['without a home, absolute APPDATA takes precedence over the temporary directory', {
    platform: 'win32',
    env: { APPDATA: 'C:\\Roaming' },
    homeDir: () => { throw new Error('OS home unavailable'); },
    tempDir: () => 'D:\\Temp',
  }, 'C:\\Roaming\\omgui'],
  ['when both home sources are unavailable, Windows falls back to an absolute temp directory', {
    platform: 'win32',
    env: { APPDATA: '\\roaming' },
    homeDir: () => '',
    tempDir: () => 'D:\\Temp',
  }, 'D:\\Temp\\omgui'],
] as const) {
  test(name, () => {
    assert.equal(resolveDataDir(host), expected);
  });
}

test('Windows honors volume-qualified XDG paths and ignores drive-relative and root-only overrides', () => {
  const host = {
    platform: 'win32',
    homeDir: () => 'C:\\Users\\local',
    tempDir: () => 'C:\\Temp',
  } as const;
  assert.equal(resolveDataDir({ ...host, env: { XDG_DATA_HOME: 'D:/profiles/local' } }), 'D:\\profiles\\local\\omgui');
  for (const xdg of ['D:profiles\\local', '\\profiles\\local', '/profiles/local']) {
    assert.equal(resolveDataDir({
      ...host,
      env: { XDG_DATA_HOME: xdg, HOME: '', APPDATA: 'C:\\Roaming' },
    }), 'C:\\Users\\local\\.local\\share\\omgui');
  }
});

test('fails instead of selecting a profile from the working directory if no base is absolute', () => {
  assert.throws(() => resolveDataDir({
    platform: 'linux',
    env: { XDG_DATA_HOME: './xdg', APPDATA: './roaming' },
    homeDir: () => '',
    tempDir: () => './temp',
  }), /No absolute omgui data directory is available/);
});
