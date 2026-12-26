import assert from 'node:assert/strict';
import {test} from 'node:test';
import {parseMarkdownAst, type MarkdownAstNode} from '@astryxdesign/core/Markdown/parser';
import {webLinksPlugin} from './webLinkModel';

function links(source: string) {
  const root = parseMarkdownAst(source, {plugins: [webLinksPlugin]});
  const found: {url: string; text: string}[] = [];
  const visit = (node: MarkdownAstNode) => {
    if (node.type === 'link') {
      const text = node.children.map(child => child.type === 'text' ? child.value : '').join('');
      found.push({url: node.url, text});
    }
    if ('children' in node) node.children.forEach(child => visit(child as MarkdownAstNode));
  };
  visit(root);
  return {root, found};
}

test('bare and angle web addresses become links while punctuation and balanced parentheses stay out of the address', () => {
  assert.deepEqual(links('<https://example.com/docs>').found, [{url: 'https://example.com/docs', text: 'https://example.com/docs'}]);
  assert.deepEqual(links('See https://example.com/docs.').found, [{url: 'https://example.com/docs', text: 'https://example.com/docs'}]);
  assert.deepEqual(links('(https://example.com/docs)').found, [{url: 'https://example.com/docs', text: 'https://example.com/docs'}]);
  assert.deepEqual(links('https://en.wikipedia.org/wiki/Foo_(bar)').found,
    [{url: 'https://en.wikipedia.org/wiki/Foo_(bar)', text: 'https://en.wikipedia.org/wiki/Foo_(bar)'}]);
  assert.deepEqual(links('"https://example.com/docs";').found, [{url: 'https://example.com/docs', text: 'https://example.com/docs'}]);
  assert.deepEqual(links('https://x.com/a).').found, [{url: 'https://x.com/a', text: 'https://x.com/a'}]);
  assert.deepEqual(links('https://x.com/(a(b))').found, [{url: 'https://x.com/(a(b))', text: 'https://x.com/(a(b))'}]);
  assert.deepEqual(links('HTTPS://example.com/docs').found.map(item => item.text), ['HTTPS://example.com/docs']);
  for (const source of ['xhttps://example.com', '9https://example.com', '/https://example.com', '=https://example.com']) {
    assert.deepEqual(links(source).found, [], source);
  }
});

test('non-web brackets, code, and existing links are left untouched and surrounding text is preserved', () => {
  for (const source of [
    'Vec<std::string>', '<T:Clone>', '<C:\\\\x>', '`https://example.com`', '```\nhttps://example.com\n```',
    '<https://example.com/a~~b~~c>', 'https://',
  ]) assert.deepEqual(links(source).found, [], source);
  const rejected = '<https://user:pass@example.com/docs>';
  assert.ok(JSON.stringify(links(rejected).root).includes(rejected));
  assert.deepEqual(links('[docs](https://example.com)').found, [{url: 'https://example.com', text: 'docs'}]);
  const {found} = links('before https://example.com/a, middle https://example.com/b after');
  assert.deepEqual(found.map(item => item.url), ['https://example.com/a', 'https://example.com/b']);
});
