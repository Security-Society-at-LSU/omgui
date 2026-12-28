import assert from 'node:assert/strict';
import {test} from 'node:test';
import {renderToStaticMarkup} from 'react-dom/server';
import {ExtensionRegistry} from '../shared/api';
import {extensionRenderers} from './registry';

test('slot order follows registration, toggles do not reorder contributions, and empty state renders once', () => {
  const registry = new ExtensionRegistry();
  const extensions = ['second', 'first'].map(id => {
    const name = id + '.banner';
    registry.register({id, manifest: 1, title: id, version: '1', trust: 'bundled', enabledByDefault: true,
      entry: {runtime: 'native', main: id}, permissions: [],
      contributes: {slots: [{slot: 'chat.reviewBanner', id: name}], notices: [{role: id, label: 'Default'}]}}, []);
    return {id, notices: {[id]: (text: string) => id + ': ' + text},
      slots: {[name]: ({sessionId}: {sessionId: string}) => id + ':' + sessionId}};
  });
  const {ExtensionSlot} = extensionRenderers(extensions, registry);
  const render = () => renderToStaticMarkup(<ExtensionSlot slot="chat.reviewBanner" sessionId="s" empty="nothing" />);
  assert.equal(render(), 'second:sfirst:s');
  assert.equal(registry.notice('second')?.('hello'), 'second: hello');
  registry.setEnabled('second', false);
  assert.equal(registry.notice('second'), undefined);
  assert.equal(render(), 'first:s');
  registry.setEnabled('second', true);
  assert.equal(render(), 'second:sfirst:s');
  registry.setEnabled('first', false);
  registry.setEnabled('second', false);
  assert.equal(render(), 'nothing');
});

test('an extension tile resolves only its owner and honors its current registration', () => {
  const registry = new ExtensionRegistry();
  const renders: string[] = [];
  const extensions = ['alpha', 'beta'].map(id => {
    registry.register({id, manifest: 1, title: id, version: '1', trust: 'bundled', enabledByDefault: true,
      entry: {runtime: 'native', main: id}, permissions: [],
      contributes: {tiles: [{id: id + '.panel', title: id, view: {kind: 'builtin', entry: 'body'}}]}}, []);
    return {id, tiles: {body: ({sessionId}: {sessionId: string | null}) => {
      renders.push(id);
      return id + ':' + sessionId;
    }}};
  });
  const {ExtensionTile} = extensionRenderers(extensions, registry);
  const render = (sessionId: string) => renderToStaticMarkup(<ExtensionTile tile="alpha.panel" sessionId={sessionId} />);
  assert.equal(render('a'), 'alpha:a');
  registry.setEnabled('alpha', false);
  assert.match(render('b'), /disabled/);
  registry.setEnabled('alpha', true);
  assert.equal(render('b'), 'alpha:b');
  assert.deepEqual(renders, ['alpha', 'alpha']);
});
