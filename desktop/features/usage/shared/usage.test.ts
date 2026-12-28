import assert from 'node:assert/strict';
import {test} from 'node:test';
import {parseSessionUsage, usageRequests, type SessionUsageMetric} from './api';

const session = 'a'.repeat(32);

test('saved session usage distinguishes unknown, measured zero, and partial totals', () => {
  assert.deepEqual(parseSessionUsage(JSON.stringify({
    cost: {value: 0, partial: false}, tokens: {value: null, partial: true},
  })), {cost: {value: 0, partial: false}, tokens: {value: null, partial: true}});
  assert.deepEqual(parseSessionUsage(JSON.stringify({
    cost: {value: 0.0125, partial: true}, tokens: {value: 17, partial: false},
  })).tokens.value, 17);
});

test('invalid session usage cannot look like a real total or select an arbitrary saved session', () => {
  for (const invalid of [
    {cost: {value: -1, partial: false}, tokens: {value: 0, partial: false}},
    {cost: {value: null, partial: false}, tokens: {value: 1.5, partial: false}},
    {cost: {value: 0, partial: 'false'}, tokens: {value: 1, partial: false}},
  ]) assert.throws(() => parseSessionUsage(JSON.stringify(invalid)), /Invalid session usage/);
  assert.deepEqual(usageRequests.sessionUsage.parse([session]), [session]);
  assert.throws(() => usageRequests.sessionUsage.parse(['../other-session']), /Invalid session ID/);
});

test('session usage projects only validated metrics and keeps the safe integer limit exclusive to tokens', () => {
  const cost: SessionUsageMetric = {value: 0.125, partial: true};
  const tokens: SessionUsageMetric = {value: Number.MAX_SAFE_INTEGER, partial: false};
  const raw = {cost: {...cost, currency: 'USD'}, tokens, source: 'journal'};
  assert.deepEqual(parseSessionUsage(JSON.stringify(raw)), {cost, tokens});
  assert.throws(() => parseSessionUsage(JSON.stringify({
    ...raw, tokens: {...tokens, value: Number.MAX_SAFE_INTEGER + 1},
  })), /Invalid session usage/);
});
