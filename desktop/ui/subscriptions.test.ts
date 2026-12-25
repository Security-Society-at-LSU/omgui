import assert from 'node:assert/strict';
import {test} from 'node:test';
import {createSubscriptions} from './subscriptions';

test('only the first observer connects and the last unsubscribe disconnects', () => {
  const events: string[] = [];
  const store = createSubscriptions(notify => {
    events.push('start');
    notify();
    return () => events.push('stop');
  });
  const leave = store.subscribe(() => events.push('one'));
  const exit = store.subscribe(() => events.push('two'));
  store.notify();
  leave();
  store.notify();
  exit();
  exit();
  store.notify();
  const again = store.subscribe(() => events.push('three'));
  again();
  assert.deepEqual(events, ['start', 'one', 'one', 'two', 'two', 'stop', 'start', 'three', 'stop']);
});
