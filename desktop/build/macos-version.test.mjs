import assert from 'node:assert/strict';
import {test} from 'node:test';
import {bundleVersions} from './macos-version.mjs';

function newer(a, b) {
  const [x, y] = [a, b].map(version => version.split('.').map(Number));
  assert.ok(x.length <= 3 && y.length <= 3, 'macOS reads at most three CFBundleVersion integers');
  for (let i = 0; i < 3; i++) if ((x[i] ?? 0) !== (y[i] ?? 0)) return (x[i] ?? 0) > (y[i] ?? 0);
  return false;
}

test('successive nightlies from one base get increasing three-part build numbers between the stable releases', () => {
  const stable = bundleVersions('0.1.0').build;
  const first = bundleVersions('0.1.1-nightly.50754401373', '41');
  const second = bundleVersions('0.1.1-nightly.50760000000', '42');
  const next = bundleVersions('0.1.1').build;
  assert.deepEqual(first, {short: '0.1.1', build: '0.1.41'});
  assert.ok(newer(first.build, stable), `${first.build} > ${stable}`);
  assert.ok(newer(second.build, first.build), `${second.build} > ${first.build}`);
  assert.ok(newer(next, second.build), `${next} > ${second.build}`);
});

test('a nightly needs a usable run number and a known version shape', () => {
  assert.throws(() => bundleVersions('0.1.1-nightly.1'), /run number/);
  assert.throws(() => bundleVersions('0.1.1-nightly.1', '1000000'), /run number/);
  assert.throws(() => bundleVersions('0.1.0-nightly.1', '3'), /No macOS bundle version/);
  assert.throws(() => bundleVersions('0.1.1-beta.1', '3'), /No macOS bundle version/);
});
