import assert from 'node:assert/strict';
import {test} from 'node:test';
import {createElement} from 'react';
import {renderToStaticMarkup} from 'react-dom/server';
import {revisionSource, SessionFeed, useSessionRevision} from '../../../ui/sessionFeed';
import type {DeliveryOutcome, SendOutcome} from '../../../app/shared/api';
import {emptyDraft} from './promptDraft';
import {createSessionOperations} from './sessionOperations';

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((accept, decline) => { resolve = accept; reject = decline; });
  return {promise, resolve, reject};
}

function delivery() {
  const navigation = {current: 0};
  const receipt = deferred<DeliveryOutcome>();
  const queued = deferred<void>();
  const submitted = {...emptyDraft, text: 'first'};
  const calls: string[] = [];
  const api = {
    async send(): Promise<SendOutcome> {
      calls.push('send');
      return {state: 'queued', receipt: 'ticket', rowId: 'row'};
    },
    awaitDelivery(id: string, ticket: string) {
      calls.push(`${id}:${ticket}`);
      queued.resolve();
      return receipt.promise;
    },
    async withdrawQueuedMessage(id: string, ticket: string) { calls.push(`withdraw ${id}:${ticket}`); },
    async interrupt() { throw new Error('offline'); },
    async reconnectSession() { throw new Error('offline'); },
  };
  const refreshes = new Set<string>();
  const store = createSessionOperations({api, navigation,
    transcripts: {getSnapshot: () => ({id: null}), refetch: id => refreshes.add(id)},
    focusEditor: () => calls.push('focus'), invalidateHistory: () => calls.push('refresh')});
  const {drafts} = store;
  drafts.setDraft('a', submitted);
  return {api, store, drafts, submitted, calls, navigation, receipt, refreshes, queued: queued.promise};
}

test('a deleted session drains its receipt without restoring a late rejected draft', async () => {
  const {store, submitted, drafts, calls, receipt} = delivery();
  const sending = store.send('a', submitted);
  store.clear('a');
  receipt.resolve({state: 'rejected', message: 'late'});
  assert.match(String(await sending), /removed/);
  assert.deepEqual(calls, ['send', 'a:ticket']);
  assert.equal(store.get('a'), undefined);
  assert.equal(drafts.getSnapshot('a').draft, emptyDraft);
});

test('editing a queued message restores once and never focuses a different session', async () => {
  const {store, submitted, drafts, calls, navigation, receipt, refreshes, queued} = delivery();
  const sending = store.send('a', submitted);
  assert.match(String(await store.send('a', submitted)), /in progress/);
  await queued;
  await store.withdrawQueued('a', 'row', 'edit');
  await store.withdrawQueued('a', 'row', 'cancel');
  navigation.current++;
  refreshes.clear();
  receipt.resolve({state: 'withdrawn'});
  assert.match(String(await sending), /withdrawn/);
  assert.deepEqual(calls, ['send', 'a:ticket', 'refresh', 'withdraw a:ticket', 'refresh']);
  assert.ok(refreshes.has('a'));
  assert.equal(drafts.getSnapshot('a').draft.text, 'first');
  assert.deepEqual(store.get('a')?.outgoing, []);
});

test('an older receipt cannot end a newer send, and lost confirmation never resubmits', async () => {
  const {api, store, submitted, drafts, receipt, queued} = delivery();
  const first = store.send('a', submitted);
  await queued;
  const second = deferred<SendOutcome>();
  api.send = () => second.promise;
  const sending = store.send('a', {...submitted, text: 'second'});
  receipt.reject(new Error('disconnected'));
  assert.match(String(await first), /Could not confirm delivery/);
  assert.equal(store.get('a')?.send, true);
  assert.match(store.get('a')!.deliveryFailure!.message, /disconnected/);
  second.resolve({state: 'accepted'});
  assert.equal(await sending, true);
  assert.equal(store.get('a')?.send, false);
  assert.deepEqual(store.get('a')?.outgoing?.map(item => item.message.text), ['second']);
  assert.equal(drafts.getSnapshot('a').draft, emptyDraft);
});

test('a control failure reaches both the composer and the caller that depends on it', async () => {
  const {store, drafts} = delivery();
  const result = await store.control('a', 'interrupt');
  assert.match(String(result), /Could not interrupt the session. offline/);
  assert.equal(drafts.getSnapshot('a').error, result);
});

test('a queued prompt reports dispatch, not admission, and preserves newer text on rejection', async () => {
  for (const accepted of [false, true]) {
    const {store, submitted, drafts, receipt, queued} = delivery();
    const sending = store.send('a', submitted);
    await queued;
    drafts.setDraft('a', {...emptyDraft, text: 'new'});
    receipt.resolve(accepted ? {state: 'accepted'} : {state: 'rejected', message: 'closed'});
    const result = await sending;
    if (accepted) assert.equal(result, true);
    else assert.match(String(result), /Message not sent. closed/);
    assert.equal(drafts.getSnapshot('a').draft.text, accepted ? 'new' : 'first\n\nnew');
  }
});

test('two composers observe one complete state per send and rejection, with no cross-session notifications', async () => {
  const {api, store, drafts, submitted} = delivery();
  const result = deferred<SendOutcome>();
  api.send = () => result.promise;
  const observed: string[][] = [[], []];
  const read = () => {
    const state = store.get('a');
    return [drafts.getSnapshot('a').draft.text, state?.send, state?.outgoing?.length, state?.sendFeedback?.failed].join('/');
  };
  const stop = observed.map(rows => drafts.subscribe('a', () => rows.push(read())));
  const operations: string[] = [];
  store.subscribe('a', () => operations.push(read()));
  store.subscribe('b', () => assert.fail('Wrong session'));
  const sent = store.send('a', submitted);
  drafts.setDraft('a', {...emptyDraft, text: 'next'});
  stop[0]();
  result.resolve({state: 'rejected', message: 'offline'});
  await sent;
  const restored = 'first\n\nnext/false/0/true';
  assert.deepEqual(observed[0], ['/true/1/', 'next/true/1/']);
  assert.deepEqual(observed[1], [...observed[0], restored]);
  assert.deepEqual(operations, ['/true/1/', restored]);
});

test('launch takes its original draft and clears errors before publishing the outgoing message', () => {
  const {store, drafts, submitted} = delivery();
  drafts.setDraft(null, submitted);
  drafts.setError(null, 'previous');
  const seen: string[] = [];
  const stop = store.subscribe(null, () => {
    assert.equal(drafts.getSnapshot(null).draft, emptyDraft);
    assert.equal(drafts.getSnapshot(null).error, undefined);
    seen.push(store.get(null)!.outgoing![0].message.text);
  });
  assert.ok(store.beginLaunch(submitted));
  assert.equal(store.beginLaunch(), false);
  assert.equal(store.get(null)?.starting, true);
  assert.deepEqual(seen, [submitted.text]);
  stop();
  drafts.subscribe(null, () => {
    assert.equal(store.get(null)?.sendFeedback?.failed, true);
    assert.equal(store.get(null)?.outgoing, undefined);
  });
  store.finishLaunch({message: 'offline', failed: true}, submitted);
  assert.equal(store.get(null)?.starting, false);
  assert.equal(drafts.getSnapshot(null).draft, submitted);
});

test('a failed withdrawal can be retried and its late failure cannot undo delivery', async () => {
  const {api, store, drafts, submitted, receipt, queued} = delivery();
  const sending = store.send('a', submitted);
  await queued;
  api.withdrawQueuedMessage = async () => { throw new Error('busy'); };
  await store.withdrawQueued('a', 'row', 'cancel');
  assert.match(drafts.getSnapshot('a').error!, /busy/);
  assert.equal(store.get('a')?.outgoing?.[0].submission?.withdrawal, undefined);
  const late = deferred<void>();
  api.withdrawQueuedMessage = () => late.promise;
  const edit = store.withdrawQueued('a', 'row', 'edit');
  assert.equal(store.get('a')?.outgoing?.[0].submission?.withdrawal?.action, 'edit');
  receipt.resolve({state: 'accepted'});
  await sending;
  late.reject(new Error('too late'));
  await edit;
  assert.equal(store.get('a')?.outgoing?.[0].submission, undefined);
  assert.equal(store.get('a')?.outgoing?.[0].accepted, true);
  assert.equal(drafts.getSnapshot('a').draft, emptyDraft);
  assert.equal(drafts.getSnapshot('a').error, undefined);
});

test('an old control failure cannot clear the same action in a replacement session', async () => {
  const {api, store, drafts} = delivery();
  const old = deferred<never>();
  api.interrupt = () => old.promise;
  const pending = store.control('a', 'interrupt');
  store.clear('a');
  const current = deferred<never>();
  api.interrupt = () => current.promise;
  const next = store.control('a', 'interrupt');
  old.reject(new Error('stale'));
  await pending;
  assert.equal(store.get('a')?.interrupt, true);
  assert.equal(drafts.getSnapshot('a').error, undefined);
  current.reject(new Error('current'));
  await next;
  assert.equal(store.get('a')?.interrupt, false);
  assert.match(drafts.getSnapshot('a').error!, /current/);
});

async function reuseQueueRow(previous: 'accepted' | 'pending') {
  const {api, store, drafts, submitted, receipt, queued} = delivery();
  const first = store.send('a', submitted);
  await queued;
  if (previous === 'accepted') {
    receipt.resolve({state: 'accepted'});
    assert.equal(await first, true);
  } else {
    api.send = async () => ({state: 'queued', receipt: 'replacement', rowId: 'row'});
  }
  const next = deferred<DeliveryOutcome>();
  const admitted = deferred<void>();
  api.awaitDelivery = () => {
    admitted.resolve();
    return next.promise;
  };
  const second = store.send('a', {...submitted, text: previous === 'accepted' ? 'new' : 'replacement'});
  await admitted.promise;
  return {store, drafts, receipt, first, second, next};
}

test('a reused queue row belongs only to the latest receipt', async () => {
  const {store, drafts, receipt, first, second, next} = await reuseQueueRow('pending');
  receipt.resolve({state: 'rejected', message: 'late'});
  assert.match(String(await first), /no longer available/);
  assert.equal(drafts.getSnapshot('a').draft, emptyDraft);
  assert.deepEqual(store.get('a')?.outgoing?.map(row => row.submission?.receipt), ['replacement']);
  next.resolve({state: 'accepted'});
  assert.equal(await second, true);
});

test('removing a session during attachment reads prevents a send into a replacement session', async () => {
  const {store, submitted, calls, drafts} = delivery();
  const file = new File(['content'], 'test.txt');
  const sending = store.send('a', {...submitted, files: [{id: 1, file}], lastFile: 1});
  store.clear('a');
  drafts.setDraft('a', submitted);
  assert.match(String(await sending), /removed/);
  assert.deepEqual(calls, []);
  assert.equal(drafts.getSnapshot('a').draft, submitted);
});

test('a delivery awaiting transcript reconciliation leaves a reused queue ID to the new submission', async () => {
  const {store, second, next} = await reuseQueueRow('accepted');
  const rows = store.get('a')?.outgoing;
  assert.deepEqual(rows?.map(row => row.queueId), [undefined, 'row']);
  assert.equal(rows?.[1].submission?.draft.text, 'new');
  next.resolve({state: 'accepted'});
  assert.equal(await second, true);
});

test('session revision readers follow their own session and skip an inactive selection', () => {
  const {store} = delivery();
  const reads: string[] = [];
  const operations = {
    get(id: string) { reads.push(id); return store.get(id); },
    subscribe: store.subscribe,
  };
  const feed = {subscribe: () => () => {}, operations};
  function Revision({id}: {id: string | null}) { return String(useSessionRevision(id) ?? 0); }
  const render = (id: string | null) => renderToStaticMarkup(createElement(SessionFeed, {value: feed}, createElement(Revision, {id})));
  store.invalidate('a');
  assert.equal(render(null), '0');
  assert.equal(renderToStaticMarkup(createElement(Revision, {id: 'a'})), '0');
  assert.deepEqual(reads, []);
  assert.equal(render('b'), '0');
  assert.equal(render('a'), '1');
  const revisions: (number | undefined)[] = [];
  const {subscribe, read} = revisionSource(feed, 'a');
  const stop = subscribe(() => revisions.push(read()));
  for (const inactive of [revisionSource(feed, null), revisionSource(null, 'a')]) {
    inactive.subscribe(() => assert.fail('an inactive reader has nothing to follow'));
  }
  store.invalidate('b');
  store.invalidate('a');
  stop();
  store.invalidate('a');
  assert.deepEqual(revisions, [2]);
  assert.equal(render('a'), '3');
});
