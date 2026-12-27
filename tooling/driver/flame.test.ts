import assert from 'node:assert/strict';
import test from 'node:test';
import {foldTrace, renderFlame, summarize} from './flame.mjs';

const main = {pid: 7, tid: 1};
const task = (name: string, ts: number, dur: number, args = {}) => ({...main, ph: 'X', name, ts, dur, args});
const chunk = (data: object) => ({pid: 7, tid: 9, ph: 'P', name: 'ProfileChunk', id: '0x1', ts: 0, args: {data}});
const thread = (pid: number) => ({pid, tid: 1, ph: 'M', name: 'thread_name', ts: 0, args: {name: 'CrRendererMain'}});
const frame = (id: number, functionName: string, parent?: number, url?: string) =>
  ({id, parent, callFrame: {functionName, url, lineNumber: 4}});

const traceEvents = [
  thread(7), thread(8), {...task('RunTask', 0, 10), pid: 8},
  {...main, ph: 'P', name: 'Profile', id: '0x1', ts: 0, args: {data: {startTime: 100}}},
  chunk({cpuProfile: {
    nodes: [frame(1, '(root)'), frame(2, 'render', 1, 'file:///app/workspace.js'), frame(3, 'measure;now <T>', 2), frame(4, '(garbage collector)', 1)],
    samples: [2, 3],
  }, timeDeltas: [0, 100]}),
  chunk({cpuProfile: {samples: [4, 1]}, timeDeltas: [200, 100]}),
  task('RunTask', 100, 600), task('FunctionCall', 100, 400), task('UpdateLayoutTree', 250, 50, {elementCount: 12}),
  task('Layout', 420, 30), task('UpdateLayoutTree', 550, 100, {elementCount: 30}),
];

test('a trace folds into JavaScript stacks with the rendering work they force', () => {
  const folded = foldTrace({traceEvents});
  assert.deepEqual(Object.fromEntries(folded.stacks), {
    'render (workspace.js:5)': 100,
    'render (workspace.js:5);measure now <T>': 150,
    'render (workspace.js:5);measure now <T>;Recalculate style': 50,
    '(garbage collector)': 70,
    'Native code called from JavaScript;Layout': 30,
    'Other browser work': 100,
    'Recalculate style': 100,
  });
  assert.deepEqual(folded.styles, {count: 2, elements: 42});

  const summary = summarize(folded, 'sample');
  assert.match(summary, /busy for 0\.6 ms\. 2 style recalculations restyled 42 elements/);
  assert.match(summary, /\| 0\.3 \| 50\.0% \| `render \(workspace\.js:5\)` \|/);
  const svg = renderFlame(folded.stacks);
  assert.match(svg, /<title>measure now &#60;T&#62;: 0\.2 ms \(33\.3%\)<\/title>/);
});

test('a trace without renderer activity is rejected', () => {
  assert.throws(() => foldTrace({traceEvents: [thread(7)]}), /no renderer main thread activity/);
});
