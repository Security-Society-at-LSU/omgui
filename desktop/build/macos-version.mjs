import {realpathSync} from 'node:fs';
import {resolve} from 'node:path';
import {fileURLToPath} from 'node:url';

const NIGHTLIES_PER_PATCH = 1_000_000;

export function bundleVersions(version, runNumber) {
  const stable = /^(\d+)\.(\d+)\.(\d+)$/.exec(version);
  if (stable) {
    const [, major, minor, patch] = stable;
    return {short: version, build: `${major}.${minor}.${Number(patch) * NIGHTLIES_PER_PATCH}`};
  }
  const nightly = /^(\d+)\.(\d+)\.(\d+)-nightly\.\d+$/.exec(version);
  if (!nightly || Number(nightly[3]) < 1) throw new Error(`No macOS bundle version for ${version}`);
  const run = Number(runNumber);
  if (!Number.isSafeInteger(run) || run < 1 || run >= NIGHTLIES_PER_PATCH) {
    throw new Error(`A nightly needs a run number from 1 to ${NIGHTLIES_PER_PATCH - 1}, got ${runNumber}`);
  }
  const [, major, minor, patch] = nightly;
  return {short: `${major}.${minor}.${patch}`, build: `${major}.${minor}.${(Number(patch) - 1) * NIGHTLIES_PER_PATCH + run}`};
}

if (process.argv[1] && realpathSync(resolve(process.argv[1])) === realpathSync(fileURLToPath(import.meta.url))) {
  const [version] = process.argv.slice(2);
  if (!version) throw new Error('Usage: node desktop/build/macos-version.mjs <version>');
  const {short, build} = bundleVersions(version, process.env.GITHUB_RUN_NUMBER);
  console.log(`${short} ${build}`);
}
