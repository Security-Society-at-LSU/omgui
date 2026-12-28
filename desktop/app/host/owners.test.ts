import assert from 'node:assert/strict';
import {test} from 'node:test';
import {OwnerTokens} from './owners';

test('owner tokens are opaque 32-hex values, stable until release, and fresh afterward', () => {
  const owners = new OwnerTokens();
  const first = {};
  const second = {};
  const t1 = owners.get(first);
  const t2 = owners.get(second);
  assert.match(t1, /^[0-9a-f]{32}$/);
  assert.match(t2, /^[0-9a-f]{32}$/);
  assert.notEqual(t1, t2);
  assert.equal(owners.get(first), t1);

  assert.equal(owners.release(first), t1);
  assert.equal(owners.release(first), undefined);

  const fresh = owners.get(first);
  assert.match(fresh, /^[0-9a-f]{32}$/);
  assert.notEqual(fresh, t1);
  assert.equal(owners.get(second), t2);
});
