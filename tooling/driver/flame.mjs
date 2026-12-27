import {mkdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';

const categories = ['devtools.timeline', 'v8.execute', 'disabled-by-default-devtools.timeline', 'disabled-by-default-v8.cpu_profiler'];
const scripts = new Set(['FunctionCall', 'EvaluateScript', 'v8.evaluateModule', 'RunMicrotasks']);
const rendering = {
  UpdateLayoutTree: 'Recalculate style', Layout: 'Layout', PrePaint: 'Pre-paint', Paint: 'Paint', Layerize: 'Layerize',
  Commit: 'Commit', ParseHTML: 'Parse HTML', ParseAuthorStyleSheet: 'Parse stylesheet', HitTest: 'Hit test',
};
const other = 'Other browser work';
const native = 'Native code called from JavaScript';
const collector = '(garbage collector)';

export async function recordTrace(contents) {
  const connection = contents.debugger;
  connection.attach('1.3');
  const call = (...args) => connection.sendCommand(...args);
  await call('Tracing.start', {
    transferMode: 'ReturnAsStream', streamFormat: 'json', traceConfig: {includedCategories: categories, excludedCategories: ['*']},
  });
  return async () => {
    const complete = new Promise((resolve, reject) => {
      connection.on('message', (_event, method, params) => { if (method === 'Tracing.tracingComplete') resolve(params); });
      connection.once('detach', (_event, reason) => reject(new Error(`Trace ended early: ${reason}`)));
    });
    const [{stream}] = await Promise.all([complete, call('Tracing.end')]);
    const chunks = [];
    for (let eof = false; !eof;) {
      const chunk = await call('IO.read', {handle: stream, size: 1 << 20});
      chunks.push(Buffer.from(chunk.data, chunk.base64Encoded ? 'base64' : 'utf8'));
      eof = chunk.eof;
    }
    connection.removeAllListeners('detach');
    connection.detach();
    return Buffer.concat(chunks).toString('utf8');
  };
}

function rendererThread(events) {
  const busy = new Map();
  for (const {ph, name, args, pid, tid} of events) {
    if (ph === 'M' && name === 'thread_name' && args.name === 'CrRendererMain') busy.set(`${pid}:${tid}`, 0);
  }
  for (const {ph, name, pid, tid, dur} of events) {
    const key = `${pid}:${tid}`;
    if (ph === 'X' && name === 'RunTask' && busy.has(key)) busy.set(key, busy.get(key) + dur);
  }
  const [thread] = [...busy].sort((a, b) => b[1] - a[1]);
  if (!thread?.[1]) throw new Error('The trace has no renderer main thread activity');
  return thread[0];
}

function innermost(events) {
  const pieces = [];
  const open = [];
  let at = 0;
  function advance(time) {
    while (open.length) {
      const top = open.at(-1);
      const end = Math.min(top.end, time);
      if (end > at) pieces.push({start: at, end, script: top.script, label: top.label});
      at = Math.max(at, end);
      if (top.end > time) return;
      open.pop();
    }
    at = Math.max(at, time);
  }
  for (const {name, ts, dur = 0} of events) {
    advance(ts);
    open.push({end: ts + dur, script: scripts.has(name) || Boolean(open.at(-1)?.script), label: rendering[name]});
  }
  advance(Infinity);
  return pieces;
}

function frameName({functionName, url, lineNumber}) {
  const file = url?.split(/[\\/]/).at(-1);
  const name = functionName || '(anonymous)';
  return (file ? `${name} (${file}:${(lineNumber ?? 0) + 1})` : name).replace(/[;\s]+/g, ' ');
}

function samples(events, thread) {
  const profiles = new Map();
  for (const {name, pid, tid, id, args} of events) {
    if (name === 'Profile' && `${pid}:${tid}` === thread) {
      profiles.set(`${pid}:${id}`, {time: args.data.startTime, stacks: new Map([[undefined, []]])});
    }
  }
  const taken = [];
  for (const {name, pid, id, args} of events) {
    const profile = name === 'ProfileChunk' && profiles.get(`${pid}:${id}`);
    if (!profile) continue;
    const {cpuProfile, timeDeltas = []} = args.data;
    for (const {id: node, parent, callFrame} of cpuProfile?.nodes ?? []) {
      const above = profile.stacks.get(parent) ?? [];
      const hidden = ['(root)', '(program)', '(idle)'].includes(callFrame.functionName);
      profile.stacks.set(node, hidden ? above : [...above, frameName(callFrame)]);
    }
    for (const [index, node] of (cpuProfile?.samples ?? []).entries()) {
      profile.time += timeDeltas[index] ?? 0;
      taken.push({time: profile.time, frames: profile.stacks.get(node) ?? []});
    }
  }
  return taken.sort((a, b) => a.time - b.time);
}

export function foldTrace({traceEvents}) {
  const events = traceEvents.toSorted((a, b) => a.ts - b.ts || (b.dur ?? 0) - (a.dur ?? 0));
  const thread = rendererThread(events);
  const main = events.filter(({ph, name, pid, tid}) => ph === 'X' && `${pid}:${tid}` === thread &&
    (name === 'RunTask' || scripts.has(name) || Object.hasOwn(rendering, name)));
  const stacks = new Map();
  const add = (frames, duration) => {
    const key = frames.join(';');
    stacks.set(key, (stacks.get(key) ?? 0) + duration);
  };
  const taken = samples(events, thread);
  let next = 0;
  for (const {start, end, script, label} of innermost(main)) {
    while (next < taken.length && taken[next].time <= start) next++;
    for (let at = start; at < end;) {
      const until = Math.min(end, taken[next]?.time ?? Infinity);
      const frames = taken[next - 1]?.frames ?? [];
      if (label) add(script ? [...(frames.length && frames[0] !== collector ? frames : [native]), label] : [label], until - at);
      else add(frames.length ? frames : [script ? native : other], until - at);
      at = until;
      if (taken[next]?.time <= at) next++;
    }
  }
  const styles = main.filter(({name}) => name === 'UpdateLayoutTree');
  return {stacks, styles: {count: styles.length, elements: styles.reduce((sum, {args}) => sum + (args?.elementCount ?? 0), 0)}};
}

const ms = duration => (duration / 1000).toFixed(1);

function ranking(title, durations, total) {
  const rows = [...durations].sort((a, b) => b[1] - a[1]).slice(0, 20)
    .map(([name, duration]) => `| ${ms(duration)} | ${(100 * duration / total).toFixed(1)}% | \`${name.replaceAll('|', '\\|').replaceAll('`', "'")}\` |`);
  return [`#### ${title}`, '', '| ms | share | frame |', '|--:|--:|---|', ...rows, ''];
}

export function summarize({stacks, styles}, title) {
  const own = new Map();
  const inclusive = new Map();
  const forced = new Map();
  let total = 0;
  const add = (map, key, duration) => map.set(key, (map.get(key) ?? 0) + duration);
  for (const [stack, duration] of stacks) {
    const frames = stack.split(';');
    total += duration;
    add(own, frames.at(-1), duration);
    for (const frame of new Set(frames)) add(inclusive, frame, duration);
    if (frames.length > 1 && ['Recalculate style', 'Layout'].includes(frames.at(-1))) add(forced, frames.at(-2), duration);
  }
  return [
    `### Flame graph: ${title}`, '',
    `Renderer main thread busy for ${ms(total)} ms. ${styles.count} style recalculations restyled ${styles.elements} elements.`, '',
    ...ranking('Self time', own, total), ...ranking('Total time', inclusive, total),
    ...(forced.size ? ranking('Style and layout forced by JavaScript', forced, total) : []),
  ].join('\n');
}

const escape = text => text.replace(/[&<>"]/g, character => `&#${character.charCodeAt(0)};`);

export function renderFlame(stacks) {
  const root = {name: 'Renderer main thread', duration: 0, children: new Map()};
  for (const [stack, duration] of stacks) {
    let node = root;
    root.duration += duration;
    for (const name of stack.split(';')) {
      if (!node.children.has(name)) node.children.set(name, {name, duration: 0, children: new Map()});
      node = node.children.get(name);
      node.duration += duration;
    }
  }
  const width = 1600;
  const row = 18;
  const boxes = [];
  let depth = 0;
  function draw(node, x, level) {
    const size = width * node.duration / root.duration;
    if (size < 0.5) return;
    depth = Math.max(depth, level);
    const leaf = Object.values(rendering).includes(node.name);
    const text = size > 40 ? `<text x="${(x + 3).toFixed(1)}" y="${level * row + 13}">${escape(node.name.slice(0, Math.floor(size / 7)))}</text>` : '';
    boxes.push(`<g><title>${escape(node.name)}: ${ms(node.duration)} ms (${(100 * node.duration / root.duration).toFixed(1)}%)</title>` +
      `<rect x="${x.toFixed(1)}" y="${level * row}" width="${size.toFixed(1)}" height="${row - 1}" fill="${leaf ? '#b39ddb' : '#ffcc80'}"/>${text}</g>`);
    for (const child of [...node.children.values()].sort((a, b) => b.duration - a.duration)) {
      draw(child, x, level + 1);
      x += width * child.duration / root.duration;
    }
  }
  draw(root, 0, 0);
  const height = (depth + 1) * row;
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${width} ${height}" width="${width}" height="${height}" ` +
    `font-family="monospace" font-size="11"><rect width="100%" height="100%" fill="#fff"/>\n${boxes.join('\n')}\n</svg>\n`;
}

export async function writeFlame(directory, trace, title) {
  await mkdir(directory, {recursive: true});
  await writeFile(join(directory, 'trace.json'), trace);
  const folded = foldTrace(JSON.parse(trace));
  const lines = [...folded.stacks].map(([stack, duration]) => `${stack} ${Math.round(duration)}\n`).sort();
  await writeFile(join(directory, 'flame.folded'), lines.join(''));
  await writeFile(join(directory, 'flame.svg'), renderFlame(folded.stacks));
  await writeFile(join(directory, 'summary.md'), summarize(folded, title));
}
