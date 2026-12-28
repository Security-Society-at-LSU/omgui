import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {ThoughtStreamPolicy} from '../../theme/renderer/api';
import {prepareMessageRows} from './MessageRows';
import {extensionRegistry} from '../../extensions/shared/api';

const options: Parameters<typeof prepareMessageRows>[1] = {
  id: 'chat', first: 0, working: true, PendingMessage: () => null, jumpIndex: -1, galleries: new Map(),
  thoughtStream: {
    key: 'omgui', expandLatest: true, groupHistory: true, expandAll: false, rotateWords: false, simpleWorking: false,
    get anchorPolicy(): ThoughtStreamPolicy { return this; },
    show: (_role, activity) => activity,
  },
};

function message(id: string, role: string, text = id) {
  return {id, role, text};
}

test('a text delta builds only the two active rows in a fully revealed 1,000-message chat', () => {
  const messages = Array.from({length: 998}, (_, index) => message(String(index), index % 2 ? 'user' : 'assistant'));
  messages.push(message('thinking', 'reasoning'), message('reply', 'assistant'));
  const render = prepareMessageRows(messages, {...options, streamingId: 'reply'});
  const first = render(messages);
  const next = messages.slice();
  next[998] = message('thinking', 'reasoning', 'Updated reasoning');
  next[999] = message('reply', 'assistant', 'More text');
  const updated = render(next);
  assert.equal(updated.length, 1000);
  assert.deepEqual(updated.flatMap((row, i) => row === first[i] ? [] : [i]), [998, 999]);
  assert.partialDeepStrictEqual(updated[998].props, {text: 'Updated reasoning', streaming: false});
  assert.partialDeepStrictEqual(updated[999].props, {text: 'More text', streaming: true});
  assert.partialDeepStrictEqual(first[999].props, {text: 'reply'});
});

test('paged rows keep voice markers, a grouped jump, gallery and pending messages in order across deltas', () => {
  const messages = [message('hidden', 'user'), message('plan', 'reasoning'), message('call', 'tool'),
    message('answer', 'assistant'), message('prompt', 'user'), message('live', 'reasoning'),
    message('latest', 'tool'), message('next', 'queued')];
  const jump = {sessionId: 'chat', anchor: 'call'};
  const surfaces = [{label: 'Preview', target: {kind: 'file', value: 'notes.md'}}] as const;
  const anchors: NonNullable<typeof options.anchors> = new Map();
  for (const index of [0, 1, 4, 5]) {
    anchors.set(index, [{token: 'voice-' + index, after: messages[index].id, ended: true, turns: []}]);
  }
  const render = prepareMessageRows(messages, {
    ...options, first: 1, jump, jumpIndex: 2, anchors, galleries: new Map([['answer', surfaces]]),
  });
  const initial = render(messages);
  const live = messages.slice();
  live[5] = message('live', 'reasoning', 'Still thinking');
  const rows = render(live);
  assert.deepEqual(rows.map(row => row.key), ['voice-0', 'history:omgui:plan', 'voice-1', 'row:answer',
    'row:prompt', 'voice-4', 'row:live', 'voice-5', 'latest:latest', 'next']);
  assert.equal(rows[1], initial[1]);
  assert.partialDeepStrictEqual(rows[1].props, {target: jump, start: 1, end: 3, label: '1 tool call, 1 thought'});
  assert.partialDeepStrictEqual(rows[3].props, {surfaces});
  assert.partialDeepStrictEqual(rows[6].props, {text: 'Still thinking'});
  assert.partialDeepStrictEqual(rows[8].props, {autoExpandPreview: true});
});

test('a prepared notice row preserves its expansion position across extension toggles', () => {
  const id = 'test-notice';
  extensionRegistry.register({id, manifest: 1, title: id, version: '1', trust: 'bundled', enabledByDefault: false,
    entry: {runtime: 'native', main: id}, permissions: [], contributes: {notices: [{role: id, label: 'Ping'}]}}, []);
  const messages = [message('first', id), message('last', id)];
  const render = prepareMessageRows(messages, options);
  try {
    for (const enabled of [false, true, false]) {
      extensionRegistry.setEnabled(id, enabled);
      const rows = render(messages);
      assert.partialDeepStrictEqual(rows[0].props, {autoExpandPreview: false});
      assert.partialDeepStrictEqual(rows[1].props, {autoExpandPreview: true});
    }
  } finally {
    extensionRegistry.setEnabled(id, false);
  }
});
