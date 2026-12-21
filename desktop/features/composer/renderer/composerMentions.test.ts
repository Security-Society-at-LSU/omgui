import assert from 'node:assert/strict';
import {test} from 'node:test';
import {suggestionIndex} from './ComposerSuggestions';
import {completionInsertion} from './composerCompletion';
import {mentionCompletion, mentionTrigger, projectMention} from './composerMentions';

test('mention decoding keeps the surrounding text and does not capture ordinary email addresses', () => {
  const draft = 'Compare @"src/my draft.txt" with the original';
  assert.deepEqual(mentionCompletion(draft, draft.indexOf(' draft'), draft.indexOf(' draft')),
    {start: draft.indexOf('@'), end: draft.indexOf(' with'), query: 'src/my'});
  const email = 'Send to tester@example.com';
  assert.equal(mentionCompletion(email, email.length, email.length), null);
  assert.equal(mentionCompletion(draft, draft.length, draft.length), null);
});

test('explicit mentions insert a separated token and use harness quoting for special file names', () => {
  assert.deepEqual(mentionTrigger('leftRight', 4, 4), {value: ' @ ', caret: 6});
  assert.equal(projectMention('src/calc.py'), '@src/calc.py');
  assert.equal(projectMention('src/my data.csv'), '@"src/my data.csv"');
  assert.equal(projectMention('resources/@ref'), '@"resources/@ref"');
  assert.equal(projectMention('resources/a"b'), undefined);
});

test('accepting a selected file after a search refresh quotes its path and preserves the next word', () => {
  const draft = 'Read @src/my next';
  const caret = draft.indexOf(' next');
  const token = mentionCompletion(draft, caret, caret);
  assert.ok(token);
  const paths = ['src/my.txt', 'src/my file.txt'];
  const rows = paths.map(key => ({key, label: key}));
  const selected = rows[suggestionIndex(rows, 'files', {popup: 'files', key: paths[1]})];
  const mention = projectMention(selected.key);
  assert.ok(mention);
  const inserted = completionInsertion(draft, token, mention);
  assert.equal(draft.slice(0, token.start) + inserted + draft.slice(token.end), 'Read @"src/my file.txt" next');
});
