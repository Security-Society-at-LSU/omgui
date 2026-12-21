import assert from 'node:assert/strict';
import {test} from 'node:test';
import {renderToStaticMarkup} from 'react-dom/server';
import {AgentDraftStatus} from './AgentDefinitionsScreen';
import {RoleFeedback} from './WorkflowsScreen';

test('changing chat during a save keeps the draft pinned until the editor reports failure', () => {
  const render = (busy: boolean, error?: string) => renderToStaticMarkup(
    <AgentDraftStatus changedChat pickerBusy={false} editor={{busy, feedback: {error}}} onDiscard={assert.fail} />);
  const saving = render(true);
  assert.match(saving, /Discard draft and follow chat/);
  assert.match(saving, /<button[^>]* aria-disabled="true"/);
  const failed = render(false, 'Could not write agent');
  assert.match(failed, /Could not write agent/);
  assert.match(failed, /Discard draft and follow chat/);
  assert.doesNotMatch(failed, /<button[^>]* aria-disabled="true"/);
});

test('late role notices and errors only appear for the selection that applied the role', () => {
  const target = {session: 'first', harness: 'omp', project: 'work'};
  for (const feedback of [{notice: 'Role selected'}, {error: 'Role unavailable'}]) {
    const result = {target, feedback};
    const render = (current: typeof target) => renderToStaticMarkup(<RoleFeedback target={current} result={result} />);
    assert.match(render(target), /Role selected|Role unavailable/);
    assert.equal(render({...target, session: 'second'}), '');
    assert.equal(render({...target, project: 'elsewhere'}), '');
    assert.equal(render({...target, harness: 'codex'}), '');
    assert.equal(render({...target}), '');
  }
});
