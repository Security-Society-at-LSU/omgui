import {client} from './client';
import {useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, StackItem, VStack} from '@astryxdesign/core/Layout';
import {Markdown} from '@astryxdesign/core/Markdown';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Heading, Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import type {BtwRecord, BtwSnapshot, BtwTurn} from '../shared/api';
import {
  btwUnavailableMessage,
  canAskBtw,
  isBtwBusy,
  isBtwRecordRunning,
  upsertBtwRecord,
  useSessionSnapshot,
} from './sessionActivityModel';
import {errorMessage} from '../../../app/shared/errorMessage';
import './sessionActivity.css';

const loadBtw = (id: string) => client().sessionBtw(id);

function pollBtw(snapshot: BtwSnapshot | undefined): number | undefined {
  if (snapshot?.available && snapshot.bound) return isBtwBusy(snapshot) ? 350 : 1_800;
}

interface SideQuestionsProps {
  sessionId: string | null;
  shown: boolean;
  onFindSession: () => void;
}

export function SideQuestionsPanel(props: SideQuestionsProps) {
  return <SideQuestionsContent key={props.sessionId ?? ''} {...props} />;
}

function BtwResponse({turn}: {turn: BtwTurn}) {
  return (
    <>
      {turn.answer ? (
        <section className="btw-answer">
          <Markdown headingLevelStart={4}>{turn.answer}</Markdown>
        </section>
      ) : turn.status === 'running' ? (
        <Spinner label="Thinking…" />
      ) : null}
      {turn.status === 'cancelled' && !turn.error && <Text type="supporting" color="secondary">Cancelled</Text>}
      {turn.error && <Text type="supporting" role="alert" className="activity-error">{turn.error}</Text>}
    </>
  );
}

function SideQuestionsContent({sessionId, shown, onFindSession}: SideQuestionsProps) {
  const {current: {snapshot, error}, refresh, updateSnapshot} =
    useSessionSnapshot(sessionId, shown, loadBtw, 'selected', pollBtw);
  const [drafts, setDrafts] = useState(() => new Map<string | null, string>());
  const [askingTarget, setAskingTarget] = useState<string | null>();
  const [cancellingId, setCancellingId] = useState<string>();
  const [actionError, setActionError] = useState<string>();
  const asking = useRef(false);

  function setDraft(id: string | null, value: string) {
    setDrafts(prev => {
      const next = new Map(prev);
      if (value) next.set(id, value);
      else next.delete(id);
      return next;
    });
  }

  async function askQuestion(prompt: string, recordId: string | null) {
    if (!sessionId || asking.current || isBtwBusy(snapshot) || !canAskBtw(snapshot, prompt)) return;
    asking.current = true;
    setActionError(undefined);
    setAskingTarget(recordId);
    try {
      const record = await client().sessionBtwAsk(sessionId, prompt.trim(), recordId);
      setDraft(recordId, '');
      updateSnapshot(previous => {
        const records = upsertBtwRecord(previous.records, record);
        return {...previous, records, running: records.some(isBtwRecordRunning)};
      });
    } catch (cause) {
      setActionError(errorMessage(cause));
    } finally {
      asking.current = false;
      setAskingTarget(undefined);
    }
  }

  const cancelRecord = async (record: BtwRecord) => {
    if (!sessionId) return;
    setActionError(undefined);
    setCancellingId(record.id);
    try {
      await client().sessionBtwCancel(sessionId, record.id);
      refresh();
    } catch (cause) {
      setActionError(errorMessage(cause));
    } finally {
      setCancellingId(undefined);
    }
  };

  if (!sessionId) {
    return (
      <section className="activity-tile btw-panel btw-empty" aria-label="Side questions">
        <VStack gap={2} hAlign="center" className="btw-intro">
          <Heading level={2}>Side questions</Heading>
          <Text color="secondary" justify="center" textWrap="balance">
            Choose a session to ask a question without interrupting the main conversation.
          </Text>
          <Button label="Find a session" size="sm" icon={<Icon icon="search" size="sm" />} onClick={onFindSession} />
        </VStack>
      </section>
    );
  }

  const ready = snapshot?.available && snapshot.bound;
  const busy = askingTarget !== undefined || isBtwBusy(snapshot);
  const records = snapshot?.records ?? [];

  function renderComposer(record?: BtwRecord) {
    const id = record?.id ?? null;
    const prompt = drafts.get(id) ?? '';
    const sending = askingTarget === id;
    const submit = () => void askQuestion(prompt, id);
    return (
      <HStack gap={2} vAlign="center" className="btw-compose">
        <StackItem size="fill">
          <TextInput
            label={record ? `Follow-up for ${record.question}` : 'Ask a side question'}
            isLabelHidden
            placeholder={record ? 'Ask a follow-up…' : 'Ask a side question…'}
            width="100%"
            value={prompt}
            isDisabled={sending}
            onChange={value => setDraft(id, value)}
            onEnter={submit}
          />
        </StackItem>
        <Button size="sm" variant={record ? 'secondary' : 'primary'} label={sending ? 'Asking…' : 'Ask'}
          isDisabled={busy || !canAskBtw(snapshot, prompt)} onClick={submit} />
      </HStack>
    );
  }

  return (
    <section className="activity-tile btw-panel" aria-label="Side questions">
      <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
        <Heading level={2}>Side questions</Heading>
        <Button size="sm" variant="ghost" label="Refresh" onClick={refresh} />
      </HStack>
      {(error || actionError) && (
        <Text type="supporting" role="alert" className="activity-error">{actionError ?? error}</Text>
      )}
      {!snapshot && !error && <Spinner label="Loading side questions…" />}
      {snapshot && !ready && <Text color="secondary" role="status">{btwUnavailableMessage(snapshot)}</Text>}
      {ready && renderComposer()}
      {ready && records.length === 0 && (
        <Text color="secondary">Side questions won’t interrupt the main conversation.</Text>
      )}

      {records.length > 0 && (
        <VStack gap={2} className="activity-list btw-history">
          {records.map(record => {
            const running = isBtwRecordRunning(record);
            const cancelling = cancellingId === record.id;
            return (
              <article key={record.id} className="btw-thread">
                <HStack gap={2} vAlign="center" hAlign="between">
                  <StackItem size="fill">
                    <Text className="btw-question">{record.question}</Text>
                  </StackItem>
                  {running && (
                    <Button size="sm" variant="secondary" label={cancelling ? 'Cancelling…' : 'Cancel'}
                      isDisabled={cancelling} onClick={() => void cancelRecord(record)} />
                  )}
                </HStack>
                <BtwResponse turn={record} />
                {record.followUps.length > 0 && (
                  <VStack gap={2} className="btw-followups">
                    {record.followUps.map((turn, index) => (
                      <VStack key={`${record.id}:turn:${index}`} gap={1}>
                        <Text className="btw-question">{turn.question}</Text>
                        <BtwResponse turn={turn} />
                      </VStack>
                    ))}
                  </VStack>
                )}
                {ready && !running && renderComposer(record)}
              </article>
            );
          })}
        </VStack>
      )}
    </section>
  );
}
