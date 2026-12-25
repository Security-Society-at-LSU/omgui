import assert from 'node:assert/strict';
import {test} from 'node:test';
import {renderToStaticMarkup} from 'react-dom/server';
import {terminalOutputLimit} from '../shared/api';
import {createTerminalBuffer, TerminalOutput} from './TerminalPanel';

test('terminal output strips ANSI controls without interpreting command output as HTML', () => {
  const html = renderToStaticMarkup(<TerminalOutput label="Build log" text={'\x1b[31m<script>\x1b[0m done'} />);
  assert.match(html, /aria-label="Build log"/);
  assert.match(html, /&lt;script&gt;.* done/);
  assert.doesNotMatch(html, /<script>|\x1b/);
});

test('Local keeps draining while Remote is selected and publishes one bounded transcript on return', () => {
  const buffer = createTerminalBuffer();
  const updates: {text: string; truncated: boolean}[] = [];
  const show = () => buffer.listen(output => updates.push(output));
  const hide = show();
  buffer.append({state: 'running', output: 'start', truncated: false});
  hide();
  buffer.append({state: 'running', output: ' middle', truncated: false});
  buffer.append({state: 'exited', output: ' end', truncated: false});
  assert.deepEqual(updates.map(update => update.text), ['', 'start']);
  const hideAgain = show();
  assert.deepEqual(updates.slice(2), [{text: 'start middle end', truncated: false}]);

  buffer.reset();
  hideAgain();
  const full = 'x'.repeat(terminalOutputLimit);
  buffer.append({state: 'running', output: full, truncated: false});
  buffer.append({state: 'running', output: 'tail', truncated: false});
  show();
  assert.deepEqual(updates.slice(3), [
    {text: '', truncated: false},
    {text: full.slice(4) + 'tail', truncated: true},
  ]);
  buffer.append({state: 'running', output: 'new', truncated: true});
  assert.deepEqual(updates.at(-1), {text: 'new', truncated: true});
});
