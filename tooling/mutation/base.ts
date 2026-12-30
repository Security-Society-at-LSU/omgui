import {execFileSync, spawnSync} from 'node:child_process';
import {resolve} from 'node:path';
import {fileURLToPath} from 'node:url';

export interface Marker {
  workflow_run: {head_branch: string; head_sha: string; repository_id: number; head_repository_id: number} | null;
}

const start = 'fb2cd549ff12eaed139d50b5e91fcc2dab005c61';

export function nightlyBase(root: string, markers: Marker[], first = start) {
  function contains(ancestor: string, commit: string) {
    const {status, error} = spawnSync('git', ['merge-base', '--is-ancestor', ancestor, commit], {cwd: root, stdio: 'ignore'});
    if (error) throw error;
    return status === 0;
  }
  if (!contains(first, 'HEAD')) throw new Error(`${first} is not in the history being checked`);
  let base = first;
  for (const {workflow_run: run} of markers) {
    if (!run || run.head_branch !== 'main' || run.head_repository_id !== run.repository_id) continue;
    if (contains(run.head_sha, 'HEAD') && contains(base, run.head_sha)) base = run.head_sha;
  }
  return base;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const {artifacts}: {artifacts: Marker[]} = JSON.parse(execFileSync('gh', [
    'api', `repos/${process.env.GITHUB_REPOSITORY}/actions/artifacts?name=mutation-checked&per_page=100`,
  ], {encoding: 'utf8', maxBuffer: 8 * 1024 * 1024}));
  console.log(nightlyBase(fileURLToPath(new URL('../../', import.meta.url)), artifacts));
}
