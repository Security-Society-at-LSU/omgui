import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {VoiceTurn} from '../shared/api';
import {updateVoiceTranscript, voiceAnchors} from './liveVoiceTranscript';
import type {VoiceBlock} from './api';

function turn(role: VoiceTurn['role'], turn: string, text: string, isFinal = true): VoiceTurn {
  return {role, turn, text, isFinal};
}

function block(token: string, after?: string, turns: VoiceTurn[] = [], ended = false): VoiceBlock {
  return {token, after, turns, ended};
}

test('live voice keeps one row per role and exact turn ID, replacing partials but not completed speech', () => {
  const large = '18446744073709551615';
  const previous = updateVoiceTranscript([], block('first', 'typed', [
    turn('assistant', large, 'First words…', false), turn('user', '10', 'A question'),
  ]));
  const completed = updateVoiceTranscript(previous, block('first', 'later', [
    turn('assistant', large, 'A completed answer'), turn('user', large, 'A second question'),
    turn('user', '9', 'An earlier question'), turn('assistant', large, 'Stale partial', false),
  ]));
  assert.deepEqual(completed[0].turns.map(line => line.text), [
    'An earlier question', 'A question', 'A second question', 'A completed answer',
  ]);
  assert.equal(completed[0].after, 'typed');
});

test('ending removes cut-off and empty lines, keeps closing words, and separates a restarted capture', () => {
  const previous = updateVoiceTranscript([], block('first', undefined, [
    turn('user', '1', 'Keep this'), turn('assistant', '2', 'Cut off…', false), turn('user', '3', 'No result', false),
  ]));
  const stopped = updateVoiceTranscript(previous, block('first', undefined, [
    turn('user', '3', ' '), turn('assistant', '4', 'Last words'),
  ], true));
  const restarted = updateVoiceTranscript(stopped, block('second', undefined, [turn('user', '1', 'Start again')]));
  const late = updateVoiceTranscript(restarted, block('first', undefined, [turn('assistant', '2', 'Late result')]));
  assert.deepEqual(late.map(({token, ended, turns}) => [token, ended, turns.map(line => line.text)]), [
    ['first', true, ['Keep this', 'Last words']], ['second', false, ['Start again']],
  ]);
});

test('voice dividers stay between the typed history before a capture and later typed messages', () => {
  const messages = [{id: 'typed-before'}, {id: 'typed-later'}, {id: 'queued'}];
  const history = [block('initial'), block('first', 'typed-before'), block('second', 'removed'), block('third', 'typed-later')];
  const anchors = voiceAnchors(messages, history);
  assert.deepEqual([...anchors].map(([index, blocks]) => [index, blocks.map(({token}) => token)]), [
    [-1, ['initial']], [0, ['first', 'second']], [1, ['third']],
  ]);
});

test('repeated tail anchors share the last matching row without reading older history', () => {
  let olderReads = 0;
  const older = {get id() { olderReads++; return 'typed'; }};
  const first = block('first', 'typed');
  const second = block('second', 'typed');
  const anchors = voiceAnchors([older, {id: 'typed'}, {id: 'queued'}], [first, second]);
  assert.deepEqual([...anchors], [[1, [first, second]]]);
  assert.equal(olderReads, 0);
});

test('loading and removing earlier messages moves voice blocks without reversing capture order', () => {
  const first = block('first', 'early');
  const second = block('second', 'later');
  const third = block('third', 'early');
  const history = [first, second, third];
  const messages = [{id: 'early'}, {id: 'later'}, {id: 'later'}];
  assert.deepEqual([...voiceAnchors(undefined, history)], [[-1, history]]);
  assert.deepEqual([...voiceAnchors(messages, history)], [[0, [first]], [2, [second, third]]]);
  assert.deepEqual([...voiceAnchors(messages.slice(1), history)], [[-1, [first]], [1, [second, third]]]);
});
