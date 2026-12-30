import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {test, type TestContext} from 'node:test';
import {repository} from '../verification/repository.ts';
import {nightlyBase} from './base.ts';
import type {Marker} from './base.ts';
import {mutate} from './index.ts';

function history(t: TestContext) {
  const {root, base: first, commit} = repository(t, {'a.txt': '0'});
  return {root, first, older: commit({'a.txt': '1'}), newer: commit({'a.txt': '2'}), commit};
}

const marker = (head_sha: string, run: Partial<NonNullable<Marker['workflow_run']>> = {}): Marker => ({
  workflow_run: {head_branch: 'main', head_sha, repository_id: 1, head_repository_id: 1, ...run},
});

test('nights without a checked commit keep every change since the start in range', t => {
  const {root, first} = history(t);
  assert.equal(nightlyBase(root, [], first), first);
});

test('the furthest checked commit wins, so rerunning an older night cannot move the base back', t => {
  const {root, first, older, newer, commit} = history(t);
  commit({'a.txt': '3'});
  assert.equal(nightlyBase(root, [marker(older), marker(newer)], first), newer);
  assert.equal(nightlyBase(root, [marker(newer), marker(older)], first), newer);
  assert.equal(nightlyBase(root, [marker(older)], first), older);
});

test('markers from forks, other branches, deleted runs and commits outside this history are ignored', t => {
  const {root, first, older, newer} = history(t);
  assert.equal(nightlyBase(root, [
    marker(newer, {head_repository_id: 2}), marker(newer, {head_branch: 'feature'}), {workflow_run: null}, marker('f'.repeat(40)),
  ], first), first);
  assert.throws(() => nightlyBase(root, [marker(older)], 'f'.repeat(40)), /not in the history/);
});

test('a commit ahead of the one being checked is ignored', t => {
  const {root, first, older, newer} = history(t);
  execFileSync('git', ['checkout', '--quiet', older], {cwd: root});
  assert.equal(nightlyBase(root, [marker(newer)], first), first);
});

test('a run stopped before it finds any mutant does not count as checked', async t => {
  const file = 'desktop/app/compare.ts';
  const {root, base, commit} = repository(t, {[file]: 'export const enabled = false;'});
  commit({[file]: 'export const enabled = true;'});
  const stopped = await mutate(root, base, {prMs: 1, fileMs: 1, prCount: 1, fileCount: 1});
  assert.equal(stopped.total, 0);
  assert.equal(stopped.checked, false);
});
