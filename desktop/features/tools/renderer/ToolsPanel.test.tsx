import assert from 'node:assert/strict';
import '../../../../tooling/driver/stylesheets.mjs';
import {test} from 'node:test';
import {renderToStaticMarkup} from 'react-dom/server';
import {ToolPreview} from './ToolPreview';

test('the detached panel does not offer changes before the tools snapshot arrives', async () => {
  const {ToolsPanel} = await import('./ToolsPanel');
  const html = renderToStaticMarkup(<ToolsPanel detached />);
  assert.match(html, /role="status">Loading/);
  assert.doesNotMatch(html, /<button|<input|role="switch"/);
});

test('completed tool output keeps multiline text and escapes HTML', () => {
  const html = renderToStaticMarkup(<ToolPreview kind="text" output={'first\n<img>'} live={false} animateInitially={false} />);
  assert.match(html, /aria-label="Tool output"/);
  assert.match(html, /first.*&lt;img&gt;/s);
  assert.doesNotMatch(html, /<img>/);
});

test('edit headers prefer the request until completion, including when the final diff has zero changes', () => {
  const preview = {kind: 'edit', input: '[notes.txt#abcd]\r\nCUT 1.=2\r\n+one', output: ' 1 unchanged',
    live: false, animateInitially: false} as const;
  const render = (status: 'running' | 'done' | 'cancelled', path?: string) =>
    renderToStaticMarkup(<ToolPreview {...preview} status={status} path={path} />);
  assert.match(render('running', 'notes.txt'), /data-count="added">\+1.*data-count="removed">-2/);
  assert.doesNotMatch(render('done', 'notes.txt'), /data-count=/);
  assert.doesNotMatch(render('cancelled', 'notes.txt'), /data-count=/);
  assert.doesNotMatch(render('running'), /transcript-file-header/);
});

test('file-like source rows get diff highlights only inside the hunk', () => {
  const output = '--- a/file\n+++ b/file\n@@ -1 +1 @@\n--- old source\n+++ new source\n-- signature';
  const html = renderToStaticMarkup(<ToolPreview kind="edit" input="" output={output} live={false} animateInitially={false} />);
  assert.deepEqual(html.match(/data-diff="[^"]+"/g), ['data-diff="removed"', 'data-diff="added"']);
  assert.match(html, /data-diff="removed">.*old.*data-diff="added">.*new/s);
});
