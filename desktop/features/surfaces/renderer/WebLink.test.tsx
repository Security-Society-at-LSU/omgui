import assert from 'node:assert/strict';
import {test} from 'node:test';
import {renderToStaticMarkup} from 'react-dom/server';
import {WebLink} from './WebLink';

const url = 'https://example.com/rules.pdf';

function render(host: string) {
  Object.assign(globalThis, {window: {omgui: {host}}});
  try {
    return renderToStaticMarkup(<WebLink href={url}>the rules</WebLink>);
  } finally {
    Reflect.deleteProperty(globalThis, 'window');
  }
}

test('the desktop link keeps its address and never targets another window', () => {
  const html = render('desktop');
  assert.match(html, /<a [^>]*href="https:\/\/example\.com\/rules\.pdf"/);
  assert.match(html, /the rules/);
  assert.doesNotMatch(html, /target=/);
});

test('the web client opens links in a separate tab that cannot reach the app', () => {
  const html = render('web');
  assert.match(html, /target="_blank"/);
  assert.match(html, /rel="noopener noreferrer"/);
});
