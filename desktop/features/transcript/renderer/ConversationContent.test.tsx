import assert from 'node:assert/strict';
import {test} from 'node:test';
import {renderToStaticMarkup} from 'react-dom/server';
import {SlotContext, type TranscriptSlots} from './slots';
import {MessageContent} from './ConversationContent';
import {isLatestNotice} from '../shared/api';
import {extensionRegistry} from '../../extensions/shared/api';
import type {ProjectFileLinkProps} from '../../files/renderer/api';
import type {SurfaceReferenceProps, WebLinkProps} from '../../surfaces/renderer/api';

const slots = {
  WebLink: ({href, children}: WebLinkProps) => <a href={href}>{children}</a>,
  ProjectFileLink: ({session, path, children}: ProjectFileLinkProps) =>
    <a data-file-link={session} href={`file:${path.join('/')}`}>{children}</a>,
  SurfaceReference: ({fallback}: SurfaceReferenceProps) => <>{fallback}</>,
} as unknown as TranscriptSlots;

function render(text: string, options: {sessionId?: string; streaming?: boolean} = {}) {
  const sessionId = 'sessionId' in options ? options.sessionId : 'chat';
  return renderToStaticMarkup(<SlotContext value={slots}>
    <MessageContent role="assistant" sessionId={sessionId} text={text} streaming={options.streaming} />
  </SlotContext>);
}

test('streaming keeps adjacent previews together in a separate section after settled prose', () => {
  const intro = 'Introduction. '.repeat(80).trim();
  const caption = 'First'.repeat(210);
  const text = `${intro}\n\n![${caption}](a.png)\n\n![Second](b.png)\n\nEnd\n\nMore\n\n`;
  const html = renderToStaticMarkup(<SlotContext value={{} as TranscriptSlots}>
    <MessageContent role="assistant" sessionId="chat" text={text} streaming />
  </SlotContext>);
  const [, settled, previews] = html.split('role="document"');
  assert.ok(settled.includes(intro));
  assert.doesNotMatch(settled, /Checking image/);
  assert.match(previews, /surface-preview-gallery/);
  assert.ok(previews.includes(`Checking image: a.png — ${caption}…`));
  assert.ok(previews.includes('Checking image: b.png — Second…'));
});

test('web links render as anchors in every markdown context, with or without a session', () => {
  const url = 'https://example.com/docs';
  const anchor = /<a href="https:\/\/example\.com\/docs">the guide<\/a>/;
  for (const text of [
    `Read [the guide](${url}) today.`,
    `- [the guide](${url})`,
    `| Site |\n| --- |\n| [the guide](${url}) |`,
    `**[the guide](${url})**`,
    `Note.[^1]\n\n[^1]: See [the guide](${url}).`,
  ]) {
    assert.match(render(text), anchor, text);
    assert.match(render(text, {sessionId: undefined}), anchor, text);
  }
  assert.match(render(`Streaming [the guide](${url})`, {streaming: true}), anchor);
});

test('bare and angle web addresses become links with sentence punctuation outside', () => {
  const html = render('See <https://example.com/angle> and https://en.wikipedia.org/wiki/Foo_(bar).');
  assert.match(html, /<a href="https:\/\/example\.com\/angle">https:\/\/example\.com\/angle<\/a>/);
  assert.match(html, /<a href="https:\/\/en\.wikipedia\.org\/wiki\/Foo_\(bar\)">https:\/\/en\.wikipedia\.org\/wiki\/Foo_\(bar\)<\/a>\./);
});

test('non-web brackets, inline code, and fenced code stay plain text', () => {
  for (const text of ['Vec<std::string>', '<T:Clone>', '`https://example.com/code`', '```\nhttps://example.com/fence\n```']) {
    assert.doesNotMatch(render(text), /<a\b/, text);
  }
  assert.ok(render('Vec<std::string>').includes('Vec&lt;std::string&gt;'));
  assert.ok(render('<T:Clone>').includes('&lt;T:Clone&gt;'));
  assert.ok(render('`https://example.com/code`').includes('https://example.com/code'));
  assert.ok(render('```\nhttps://example.com/fence\n```').includes('https://example.com/fence'));
});

test('unsafe schemes and credentialed addresses never become anchors', () => {
  for (const href of ['javascript:alert(1)', 'file:///etc/passwd', 'mailto:user@example.com', 'https://user:pass@example.com/private']) {
    assert.doesNotMatch(render(`[label](${href})`), /<a\b/, href);
    assert.doesNotMatch(render(`[label](${href})`, {sessionId: undefined}), /<a\b/, href);
  }
  assert.doesNotMatch(render('Write to mailto:user@example.com or visit https://user:pass@example.com/private'), /<a\b/);
});

test('project-file links still render through the file link slot', () => {
  assert.match(render('Open [notes.md](src/notes.md).'),
    /<a data-file-link="chat" href="file:src\/notes\.md">notes\.md<\/a>/);
  assert.doesNotMatch(render('Open [notes.md](src/notes.md).', {sessionId: undefined}), /<a\b/);
});

test('an idle extension notice restores the latest summary when enabled and the agent fallback when disabled', () => {
  const role = 'review-notice';
  extensionRegistry.register({id: role, manifest: 1, title: 'Review', version: '1', trust: 'bundled', enabledByDefault: false,
    entry: {runtime: 'native', main: role}, permissions: [], contributes: {notices: [{role, label: 'Review'}]}}, []);
  extensionRegistry.registerNoticeLabel(role, role, text => 'Review: ' + text);
  const message = {id: 'last', role, text: 'One comment'};
  const latest = isLatestNotice([message], 0);
  const row = <SlotContext value={{...slots, ExtensionSlot: () => null}}>
    <MessageContent {...message} sessionId="idle" autoExpandPreview={latest} />
  </SlotContext>;
  const preview = <SlotContext value={slots}>
    <MessageContent {...message} autoExpandPreview={latest} fallback="plain preview" />
  </SlotContext>;
  const disabled = renderToStaticMarkup(row);
  assert.match(disabled, /One comment/);
  assert.doesNotMatch(disabled, /data-notice|aria-expanded/);
  const activity = {kind: 'tool', status: 'done', durationMs: null, label: 'Activity'} as const;
  const inactive = renderToStaticMarkup(<SlotContext value={slots}>
    <MessageContent {...message} activity={activity} autoExpandPreview={latest} />
  </SlotContext>);
  assert.match(inactive, /aria-expanded="false"/);
  assert.equal(renderToStaticMarkup(preview), 'plain preview');
  try {
    extensionRegistry.setEnabled(role, true);
    for (const element of [row, preview]) {
      const html = renderToStaticMarkup(element);
      assert.match(html, /Review: One comment/);
      assert.match(html, /aria-expanded="true"/);
    }
    const history = renderToStaticMarkup(<SlotContext value={slots}><MessageContent {...message} /></SlotContext>);
    assert.match(history, /aria-expanded="false"/);
  } finally {
    extensionRegistry.setEnabled(role, false);
  }
  assert.equal(renderToStaticMarkup(row), disabled);
  assert.equal(renderToStaticMarkup(preview), 'plain preview');
});
