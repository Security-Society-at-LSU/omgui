import type {ComposerProps} from './api';
import {useSlots} from './slots';
import {memo, useCallback, useEffect, useId, useMemo, useRef, useState, useSyncExternalStore, type KeyboardEvent} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {ChatComposer} from '@astryxdesign/core/Chat';
import {useMediaQuery} from '@astryxdesign/core/hooks';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {Token} from '@astryxdesign/core/Token';
import {VisuallyHidden} from '@astryxdesign/core/VisuallyHidden';
import type {Transcript} from '../../transcript/shared/api';
import type {BusySendMode} from '../../preferences/shared/api';
import {describePromptFileType} from '../shared/promptFiles';
import {formatFileSize} from '../shared/api';
import type {ComposerControlAccess} from '../../session-controls/shared/api';
import {FolderIcon} from '../../../ui/SidebarIcons';
import {InputIcon} from '../../../ui/InputIcons';
import {useComposer, useConversationStatus} from './composerContext';
import {AttachFiles} from './AttachImages';
import {
  commandSuggestions, completionInsertion, draftModelCommand, draftModelCommands, draftModelSelection,
  modelArgumentSuggestions, modelRoleCommand, sameCompletion, slashCompletion, type CompletionToken,
} from './composerCompletion';
import {HarnessPicker} from './NewSessionControls';
import {ComposerGlow} from './ComposerGlow';
import {mentionCompletion, mentionTrigger, projectMention, useProjectSuggestions} from './composerMentions';
import {ComposerStatus, Elapsed, WorkingIndicator} from './ComposerStatus';
import {useComposerSuggestions, type ComposerSuggestion} from './ComposerSuggestions';
import {ComposerTextarea} from './ComposerTextarea';
import {type DraftScope, harnessIsReady} from './draftLaunch';
import {AttachedImagePreview, PastedImage} from './PastedImage';
import {changeDraftText, hasDraftContent, type Draft, activeImages, addFiles, isPngFile, pasteImages, removeFile, removeImage, unavailableOmpSessionCommand} from './promptDraft';
import {usePaneSlot} from '../../../ui/usePaneSlot';
import {FileChipIcon} from '../../../ui/FileChipIcon';
import {harnessNames} from '../../../ui/harnessNames';

type Todo = NonNullable<Transcript['todos']>[number];

const todoStatus: Record<Todo['state'], string> = {
  pending: 'Pending',
  in_progress: 'In progress',
  done: 'Done',
  blocked: 'Blocked',
  cancelled: 'Cancelled',
};

const SessionTodos = memo(function SessionTodos({todos}: {todos: Transcript['todos']}) {
  if (!todos?.length) return null;

  const done = todos.reduce((count, todo) => count + Number(todo.state === 'done'), 0);
  return (
    <details className="session-todos" open>
      <summary>
        <Text type="supporting" weight="semibold">Session todos</Text>
        <Text type="supporting" color="secondary"> · {done} of {todos.length} done</Text>
      </summary>
      <ul className="todo-list" aria-label="Session todos" role="list">
        {todos.map(({id, text, state, phase}) => (
          <li key={id}>
            <Text as="p" type="supporting">{text}</Text>
            <Text as="p" type="supporting" color="secondary">
              <Text type="inherit" className="todo-status" data-state={state}>{todoStatus[state]}</Text>
              {phase && <> · Phase: {phase}</>}
            </Text>
          </li>
        ))}
      </ul>
    </details>
  );
});

export function Composer({read, voice, voiceTrigger, voiceLabel, outputRate, signal, editor, rotateWords}: ComposerProps) {
  const {MobileChanges, SessionControls} = useSlots();
  const options = useComposer();
  const {id, project, harness, drafts, updateDraft, newSession, operations, operation} = options;
  const {data, error: readFailed, revalidating} = read;
  const {needsDecision, needsInput} = useConversationStatus(read);
  const {readiness, onModelReady} = newSession;
  const canStart = readiness.ready;
  const newChat = !id && !options.mobile;
  const working = data?.working ?? false;
  const [startingGoal, setStartingGoal] = useState(false);
  const sending = startingGoal || Boolean(operation?.send);
  const reconnecting = operation?.reconnect ?? false;
  const feedback = operation?.deliveryFailure ?? operation?.sendFeedback;
  const sendBlock = id
    ? reconnecting ? 'Wait for the session to reconnect before sending.'
      : data?.disconnect ? 'Reconnect this session before sending.'
      : readFailed ? 'The conversation is unavailable. Wait for it to reload and try again.'
      : !data || revalidating ? 'The conversation is still loading. Try again when it is ready.'
      : needsInput ? needsDecision ? 'Answer the pending decision before sending.' : 'The session is waiting for your input.'
      : operation?.interrupt ? 'The session is interrupting. Try again once it stops.' : undefined
    : readiness.block;
  const canInterrupt = working && !revalidating && !readFailed && !operation?.interrupt;
  const canEscapeInterrupt = canInterrupt && !needsInput && !sending;
  const phase = operation?.interrupt ? 'interrupting' : !id && newSession.starting ? 'starting'
    : readFailed || data?.disconnect ? undefined : needsInput ? 'waiting' : working ? 'working' : undefined;
  const startedAt = phase === 'working' ? read.startedAt : undefined;
  const transcript = readFailed ? undefined : data;
  const commands = transcript?.commands;
  const {todos, branch, stream, activeTurn} = data ?? {};
  const sendBlocked = (reason?: string) => operations.blocked(id, reason);
  const send = (mode?: BusySendMode, turn?: string) => { if (id) void operations.send(id, drafts.getSnapshot(id).draft, mode, turn); };
  const reconnect = useCallback(async () => Boolean(id && await operations.control(id, 'reconnect') === true), [id, operations]);
  const interrupt = useCallback(() => { if (id) void operations.control(id, 'interrupt'); }, [id, operations]);
  const recovery = data?.disconnect && <HStack gap={2} vAlign="center">
    <Text role="alert" type="supporting" className="action-error">
      Session disconnected: {data.disconnect} Check the transcript before resending.
    </Text>
    <Button label={reconnecting ? 'Reconnecting…' : 'Reconnect'} variant="secondary" size="sm"
      isDisabled={reconnecting || sending} onClick={reconnect} />
  </HStack>;
  const simpleWorking = !rotateWords && phase === 'working' && !transcript?.composerActivity && startedAt !== undefined;
  const status = simpleWorking
    ? <HStack gap={0} className="composer-status" data-phase="working">
        <VisuallyHidden role="status">Working…</VisuallyHidden>
        <Elapsed key={startedAt} startedAt={startedAt} />
      </HStack>
    : <ComposerStatus phase={phase} rotateWords={rotateWords} canInterrupt={canEscapeInterrupt} transcript={transcript} />;
  const isNonlocal = Boolean(id?.startsWith('peer:'));
  const projectLabel = project?.trim() || (isNonlocal ? 'Remote workspace' : 'No project');
  const draftSession = useRef(id);
  draftSession.current = id;
  const subscribe = useCallback((notify: () => void) => drafts.subscribe(id, notify), [drafts, id]);
  const getSnapshot = useCallback(() => drafts.getSnapshot(id), [drafts, id]);
  const {draft, error} = useSyncExternalStore(subscribe, getSnapshot);
  type ActiveCompletion = CompletionToken & {kind: 'commands' | 'files'};
  const [completion, setCompletion] = useState<{session: string | null; token: ActiveCompletion} | null>(null);
  const composingCompletion = useRef(false);
  const canMention = !!id && !!project && !isNonlocal;
  const active = completion?.session === id && !isNonlocal ? completion.token : null;
  const effectiveHarness = id ? harness : newSession.harness;
  const ompSession = effectiveHarness === 'omp';
  const draftHarnessReady = !id && Boolean(newSession.harnesses?.some(row => row.id === newSession.harness && harnessIsReady(row)));
  const [controlAccess, setControlAccess] = useState<ComposerControlAccess>();

  const scope = id ?? newSession.scope;
  const [goalScope, setGoalScope] = useState<DraftScope | string>();
  const composingGoal = goalScope === scope && ompSession && controlAccess?.state.goalStatus !== 'active';
  const [draftBlock, setDraftBlock] = useState<{scope: DraftScope | string; reason: string}>();
  useEffect(() => { setDraftBlock(undefined); }, [scope, sendBlock]);
  function reviewDecision() {
    const card = editor.current?.ownerDocument.querySelector<HTMLElement>('[data-pending-decision]');
    if (!card?.checkVisibility({visibilityProperty: true})) return options.openDecisions();
    card.focus({preventScroll: true});
    card.scrollIntoView({block: 'start'});
  }
  const chatSettings = usePaneSlot();
  const controlFeedback = usePaneSlot();
  const {onControlAccess} = options;
  const publishControls = useCallback((access: ComposerControlAccess | undefined) => {
    setControlAccess(access);
    onControlAccess?.(access);
  }, [onControlAccess]);
  const applicableControls = controlAccess?.session === id && controlAccess.state.harness === effectiveHarness &&
    (id || controlAccess.project === (project ?? null)) ? controlAccess : undefined;
  useEffect(() => {
    if (applicableControls?.state.goalStatus === 'active' && goalScope === scope) setGoalScope(undefined);
  }, [applicableControls?.state.goalStatus, goalScope, scope]);
  const localRole = Boolean(applicableControls?.state.bound &&
    !commands?.some(command => command.name === 'role' || command.aliases?.includes('role')));
  const availableCommands = useMemo(() => !ompSession ? (id ? commands : undefined)
    : !id ? draftModelCommands
    : localRole ? [...(commands ?? []), modelRoleCommand] : commands, [ompSession, id, localRole, commands]);
  const mentionQuery = active?.kind === 'files' && canMention ? active.query : undefined;
  const commandRows = useMemo(() => {
    if (active?.kind !== 'commands' || !availableCommands) return [];
    if (!active.argument) return commandSuggestions(availableCommands, active.query, ompSession);
    if (!ompSession) return [];
    if (!applicableControls) return [];
    return modelArgumentSuggestions(active, {
      models: applicableControls.state.models, roles: applicableControls.state.roles, efforts: applicableControls.efforts,
    });
  }, [active, availableCommands, applicableControls, ompSession]);
  const fileSuggestions = useProjectSuggestions(id, project, mentionQuery);
  function completionAt(input: HTMLTextAreaElement): ActiveCompletion | null {
    if (isNonlocal || composingCompletion.current || input.ownerDocument.activeElement !== input) return null;
    const {value, selectionStart: start, selectionEnd: end} = input;
    const slash = availableCommands && slashCompletion(value, start, end, availableCommands);
    if (slash) return {...slash, kind: 'commands'};
    const mention = canMention ? mentionCompletion(value, start, end) : null;
    return mention && {...mention, kind: 'files'};
  }
  function readCompletion(input: HTMLTextAreaElement) {
    const token = completionAt(input);
    setCompletion(current => token
      ? current?.session === id && current.token.kind === token.kind && sameCompletion(current.token, token) ? current : {session: id, token}
      : null);
  }
  function setEditorValue(input: HTMLTextAreaElement, text: string, caret: number) {
    input.value = text;
    input.setSelectionRange(caret, caret);
  }
  function replaceDraftText(input: HTMLTextAreaElement, start: number, end: number, value: string) {
    input.setSelectionRange(start, end);
    if (!input.ownerDocument.execCommand('insertText', false, value)) {
      setEditorValue(input, input.value.slice(0, start) + value + input.value.slice(end), start + value.length);
      updateDraft(id, changeDraftText(getSnapshot().draft, input.value));
    }
  }
  function acceptCompletion(row: ComposerSuggestion) {
    const input = editor.current;
    if (!input || !active) return;
    const token = completionAt(input);
    if (!token || token.kind !== active.kind || !sameCompletion(active, token)) return;
    const value = token.kind === 'files' ? projectMention(row.key) : row.label;
    if (!value) return;
    const insert = completionInsertion(input.value, token, value);
    const following = input.value[token.end];
    const end = following === ' ' || following === '\t' ? token.end + 1 : token.end;
    replaceDraftText(input, token.start, end, end === token.end ? insert : insert + following);
    if (token.kind === 'commands' && !token.argument) readCompletion(input);
    else setCompletion(null);
  }
  async function addFolder() {
    const input = editor.current;
    if (!input || !options.chooseFolder) return;
    try {
      const path = await options.chooseFolder();
      if (!path || draftSession.current !== id || editor.current !== input) return;
      input.focus({preventScroll: true});
      const caret = input.selectionEnd;
      const prefix = caret && !/\s/.test(input.value[caret - 1]) ? ' ' : '';
      replaceDraftText(input, caret, caret, prefix + JSON.stringify(path) + ' ');
    } catch {
      drafts.setError(id, 'Could not choose a folder.');
    }
  }

  function startCommand() {
    const input = editor.current;
    if (!input) return;
    input.focus({preventScroll: true});
    if (!input.value.startsWith('/')) replaceDraftText(input, 0, 0, input.value ? '/ ' : '/');
    input.setSelectionRange(1, 1);
    readCompletion(input);
  }

  function startMention() {
    const input = editor.current;
    if (!input) return;
    input.ownerDocument.defaultView?.requestAnimationFrame(() => {
      if (draftSession.current !== id || editor.current !== input) return;
      input.focus({preventScroll: true});
      const {value, selectionStart: start, selectionEnd: end} = input;
      if (!mentionCompletion(value, start, end)) {
        const edit = mentionTrigger(value, start, end);
        replaceDraftText(input, start, end, edit.value);
        input.setSelectionRange(edit.caret, edit.caret);
      }
      readCompletion(input);
    });
  }
  const mentioning = mentionQuery !== undefined;
  const emptyModelArgument = active?.kind === 'commands' && (active.argument === 'model' || active.argument === 'switch') && !active.query;
  const argumentStatus = emptyModelArgument && !commandRows.length
    ? applicableControls?.state.modelUnavailable ?? 'No model choices are available yet. Use the Model picker or try again.'
    : undefined;
  const suggestions = useComposerSuggestions({rows: mentioning ? fileSuggestions.rows : commandRows,
    popup: mentioning ? 'files' : commandRows.length || argumentStatus ? 'commands' : null,
    status: mentioning ? fileSuggestions.status : argumentStatus, accept: acceptCompletion, dismiss: () => setCompletion(null)});
  const acknowledgement = sending ? 'Sending message…' : !feedback?.failed ? feedback?.message : undefined;
  const shortcuts = useId();
  const promptHarness = harness && (id ? harness : harnessNames[harness] ?? harness);
  const hasSubmittableDraft = hasDraftContent(draft) && !sending && (id !== null || !newSession.starting);
  const localModelCommand = effectiveHarness === 'omp' && !id && !isNonlocal && Boolean(applicableControls) &&
    draftModelCommand(draft.text) !== undefined;
  const canSubmit = hasSubmittableDraft && (id !== null || canStart || localModelCommand);
  const images = useMemo(() => activeImages(draft), [draft]);
  const attachedFiles = draft.files;

  const mode = options.busyMessageMode;
  const alternate = mode === 'queue' ? 'steer' : 'queue';
  const touchEditor = useMediaQuery('(pointer: coarse)') && options.mobile;
  const busyHelp = `${touchEditor ? 'Tap' : 'Enter to'} ${mode}; Ctrl+Enter to ${alternate}. Steer adds to this turn when supported; Queue sends after it ends.`;
  const sendLabel = composingGoal ? 'Start goal' : !working ? 'Send' : mode === 'queue' ? 'Queue' : 'Steer';
  const placeholder = voiceLabel ?? (composingGoal ? 'Describe your goal' : working ? `${sendLabel} a message…` : newChat ? 'Describe a task or ask a question' : promptHarness ? `Ask ${promptHarness} anything…` : 'Ask anything…');
  const stop = working && (
    <Button label="Interrupt" tooltip={canEscapeInterrupt ? 'Interrupt (Esc)' : 'Interrupt'} variant="primary" size="sm"
      data-omgui-recipe="button.accent" className="composer-stop" isIconOnly isDisabled={!canInterrupt} icon={<InputIcon name="stop" />} onClick={() => {
        editor.current?.focus({preventScroll: true});
        interrupt();
      }} />
  );
  async function startGoal(snapshot: Draft) {
    if (sendBlock || working || !applicableControls || applicableControls.disabled) {
      sendBlocked(sendBlock ?? 'Wait for the session to be ready.');
      return;
    }
    if (!snapshot.text.trim() || snapshot.images.length || snapshot.files.length) {
      sendBlocked('Enter a text goal without attachments.');
      return;
    }
    setStartingGoal(true);
    let target = id;
    try {
      target = id ?? await newSession.start(false) ?? null;
      if (!target) return;
      await applicableControls.startGoal(target, snapshot.text);
      drafts.take(target, snapshot);
      drafts.setError(target, undefined);
      setGoalScope(current => current === scope ? target ?? undefined : current);
    } catch (cause) {
      drafts.setError(target, cause instanceof Error ? cause.message : String(cause));
      if (target) setGoalScope(current => current === scope ? target ?? undefined : current);
    } finally {
      setStartingGoal(false);
    }
  }
  function sendDraft(override = false) {
    if (!hasSubmittableDraft) return;
    editor.current?.focus({preventScroll: true});
    if (composingGoal) {
      void startGoal(getSnapshot().draft);
      return;
    }
    const command = harness === 'omp' && !isNonlocal && unavailableOmpSessionCommand(getSnapshot().draft.text);
    if (command) {
      sendBlocked(`${command} is not available in the desktop composer.`);
      return;
    }
    const snapshot = getSnapshot().draft;
    const modelCommand = effectiveHarness === 'omp' && draftModelCommand(snapshot.text);
    if (modelCommand && (!id || (modelCommand === 'role' && localRole))) {
      const pick = applicableControls && draftModelSelection(snapshot.text, {
        models: applicableControls.state.models, roles: applicableControls.state.roles, efforts: applicableControls.efforts,
      });
      if (!applicableControls || !pick || images.length || attachedFiles.length) {
        sendBlocked('Choose a listed model, model role or effort, and run this command without attachments.');
      } else {
        void applicableControls.select(pick.kind, pick.value, pick.modelEffort).then(applied => {
          if (!applied) {
            sendBlocked('The model selection is not available yet.');
          } else if (draftSession.current === id && getSnapshot().draft === snapshot) {
            sendBlocked();
            updateDraft(id, changeDraftText(snapshot, ''));
            setCompletion(null);
          }
        });
      }
      return;
    }
    const blocked = sendBlock ?? (!id && !canStart ? 'Choose a model for the new session first.' : undefined);
    if (blocked) {
      setDraftBlock({scope, reason: blocked});
      return;
    }
    if (!id) {
      newSession.start(true);
      return;
    }
    const delivery = working ? (override ? alternate : mode) : undefined;
    if (delivery === 'steer' && !activeTurn) {
      sendBlocked('Steer is unavailable for this turn. Use Queue to send after it ends.');
      return;
    }
    send(delivery, delivery === 'steer' ? activeTurn : undefined);
  }

  function onEditorKey(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (suggestions.onKeyDown(event)) return;
    if (event.defaultPrevented || event.metaKey || event.altKey || event.shiftKey
      || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    if (event.key === 'Tab' && !event.ctrlKey) {
      const token = completionAt(event.currentTarget);
      if (token?.kind === 'commands' && !token.query && (token.argument === 'model' || token.argument === 'switch')) {
        event.preventDefault();
        readCompletion(event.currentTarget);
        return;
      }
    }
    if (event.key === 'Escape' && !event.ctrlKey && canEscapeInterrupt) {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) interrupt();
      return;
    }
    if (event.key !== 'Enter' || (touchEditor && !event.ctrlKey)) return;
    event.preventDefault();
    if (!event.repeat) sendDraft(event.ctrlKey);
  }

  function remove(number: number) {
    const input = editor.current;
    if (!input) return;
    const {selectionStart, selectionEnd, selectionDirection} = input;
    const edit = removeImage(input.value, number, selectionStart, selectionEnd);
    if (!edit) return;
    input.focus({preventScroll: true});
    input.setSelectionRange(edit.start, edit.end);
    input.ownerDocument.execCommand(edit.inserted ? 'insertText' : 'delete', false, edit.inserted);
    input.setSelectionRange(edit.selectionStart, edit.selectionEnd, selectionDirection);
    drafts.setError(id, undefined);
  }

  function removeAttachedFile(fileId: number) {
    updateDraft(id, removeFile(getSnapshot().draft, fileId));
    drafts.setError(id, undefined);
  }

  async function attachFiles(selected: File[]): Promise<string | undefined> {
    if (!selected.length) return undefined;
    if (isNonlocal) {
      const message = 'File attachments are only supported in local sessions.';
      drafts.setError(id, message);
      return message;
    }
    const input = editor.current;
    if (!input) return undefined;
    const {value, selectionStart: start, selectionEnd: end} = input;
    const classified = await Promise.all(selected.map(async file => ({file, isPng: await isPngFile(file)})));
    if (draftSession.current !== id || editor.current !== input) return 'The conversation changed. Attach the files again.';
    const pngs = classified.filter(entry => entry.isPng).map(entry => entry.file);
    const others = classified.filter(entry => !entry.isPng).map(entry => entry.file);
    const currentDraft = getSnapshot().draft;
    if (pngs.length && (value !== input.value || start !== input.selectionStart || end !== input.selectionEnd)) {
      const message = 'The draft or selection changed. Attach the images again.';
      drafts.setError(id, message);
      return message;
    }
    const imageResult = pngs.length ? pasteImages(currentDraft, pngs, start, end) : {draft: currentDraft, inserted: ''};
    if (imageResult.warning || !imageResult.draft) {
      drafts.setError(id, imageResult.warning);
      return imageResult.warning;
    }
    const fileResult = others.length ? addFiles(imageResult.draft, others) : {draft: imageResult.draft};
    if (fileResult.warning || !fileResult.draft) {
      drafts.setError(id, fileResult.warning);
      return fileResult.warning;
    }
    drafts.setError(id, undefined);
    input.focus({preventScroll: true});
    if (imageResult.inserted && !input.ownerDocument.execCommand('insertText', false, imageResult.inserted)) {
      setEditorValue(input, fileResult.draft.text, start + imageResult.inserted.length);
    }
    updateDraft(id, fileResult.draft);
    return undefined;
  }

  const toolbar = (
    <HStack gap={1} vAlign="center" wrap="wrap" role="group" aria-label="Chat controls" className="composer-toolbar">
      <HStack ref={chatSettings.attach} gap={0} className="session-settings-slot" />
      {!options.mobile && !isNonlocal && <HarnessPicker {...newSession} current={id ? harness ?? undefined : undefined}
        chooseHarness={id ? options.newWithHarness : newSession.chooseHarness} />}
      <HStack gap={2} vAlign="center" hAlign="center" className="composer-progress">
        {startedAt !== undefined && <WorkingIndicator outputRate={outputRate} stream={simpleWorking || transcript?.composerActivity?.kind === 'thinking' ? stream : undefined} />}
        {acknowledgement ? <Text type="supporting" maxLines={1} aria-hidden="true">{acknowledgement}</Text> : status}
        {!simpleWorking && startedAt !== undefined && <Elapsed key={startedAt} startedAt={startedAt} />}
      </HStack>
      <HStack gap={1} vAlign="center" className="composer-tools">
        {voiceLabel && stop}
        {options.mobile && id && project && !isNonlocal
          ? <MobileChanges key={id} session={id} project={project} branch={branch} />
          : options.commandSearch}
      </HStack>
    </HStack>
  );

  return (
    <VStack gap={2} className="composer-area" data-new-chat={newChat || undefined}>
      {id && <SessionTodos key={id} todos={todos} />}
      {error && <Text role="alert" type="supporting" className="action-error">{error}</Text>}
      {recovery}
      {voice}
      {!sending && feedback?.failed && <Text role="alert" type="supporting" className="action-error">{feedback.message}</Text>}
      {!sending && draftBlock?.scope === scope && draftBlock.reason === sendBlock && (
        <HStack gap={2} vAlign="center" hAlign="between" wrap="wrap" role="alert" className="action-error">
          <Text type="supporting" color="inherit">Message not sent. {sendBlock} Your draft is unchanged.</Text>
          {needsDecision && <Button label="Review decision" size="sm" variant="secondary" onClick={reviewDecision} />}
        </HStack>
      )}
      <VStack ref={controlFeedback.attach} gap={0} className="session-feedback-slot" />
      {!newChat && toolbar}
      <ChatComposer
        onSubmit={() => sendDraft()}
        value={draft.text}
        density="compact"
        elevation="none"
        className="conversation-composer"
        data-inline={!newChat && !voiceLabel && !images.length && !attachedFiles.length || undefined}
        input={
          <VStack gap={2}>
            {newChat && <svg aria-hidden="true" className="new-chat-companion" viewBox="0 0 18 12" fill="currentColor" shapeRendering="crispEdges">
              <path fillRule="evenodd" d="M1 12V0h2v1h1v1h6V1h1V0h2v6h2V4h2v5h-2v3h-4v-1H5v1zm3-7v2h1V5zm5 0v2h1V5z" />
            </svg>}
            <ComposerGlow state={phase === 'working' || phase === 'waiting' ? phase : undefined} voice={signal} />
            <VisuallyHidden role="status">{acknowledgement}</VisuallyHidden>
            {images.length > 0 && <HStack gap={2} wrap="wrap" className="composer-images" role="group" aria-label="Pasted images">
              {images.map(({file, number}) => <PastedImage key={number} file={file} number={number} remove={() => remove(number)} />)}
            </HStack>}
            {attachedFiles.length > 0 && <VStack gap={1} className="composer-files">
              <HStack gap={2} wrap="wrap" role="group" aria-label="Attached files">
                {attachedFiles.map(({id: fileId, file}) => (
                  <AttachedImagePreview key={fileId} file={file}>
                    <Token
                      size="sm"
                      label={file.name}
                      icon={<Icon icon={FileChipIcon} size="sm" />}
                      endContent={<Text type="supporting" color="secondary">{describePromptFileType(file.name)} · {formatFileSize(file.size)}</Text>}
                      onRemove={() => removeAttachedFile(fileId)}
                    />
                  </AttachedImagePreview>
                ))}
              </HStack>
              <Text type="supporting" color="secondary">
                Documents and binary files are shared as local file references; the harness reads them using its tools and permissions.
              </Text>
            </VStack>}
            <section className="composer-suggestion-anchor">
              {suggestions.listbox}
              <ComposerTextarea
                ref={editor}
                aria-label="Message"
                aria-autocomplete={suggestions.controls ? 'list' : undefined}
                aria-controls={suggestions.controls}
                aria-activedescendant={suggestions.activeDescendant}
                aria-describedby={shortcuts}
                aria-keyshortcuts={canEscapeInterrupt ? 'Enter Control+Enter Shift+Enter Escape' : canSubmit ? 'Enter Control+Enter Shift+Enter' : undefined}
                className="composer-input"
                placeholder={placeholder}
                enterKeyHint="send"
                rows={1}
                value={draft.text}
                onChange={event => {
                  updateDraft(id, changeDraftText(getSnapshot().draft, event.currentTarget.value));
                  readCompletion(event.currentTarget);
                }}
                onFocus={event => readCompletion(event.currentTarget)}
                onSelect={event => readCompletion(event.currentTarget)}
                onBlur={() => {
                  composingCompletion.current = false;
                  setCompletion(null);
                }}
                onCompositionStart={() => {
                  composingCompletion.current = true;
                  setCompletion(null);
                }}
                onCompositionEnd={event => {
                  composingCompletion.current = false;
                  readCompletion(event.currentTarget);
                }}
                onPaste={event => {
                  const files = Array.from(event.clipboardData.files);
                  if (!files.length) return;
                  event.preventDefault();
                  void attachFiles(files);
                }}
                onKeyDown={onEditorKey}
              />
            </section>
          </VStack>
        }
        footerActions={(
          <>
            <AttachFiles key={id} isNonlocal={isNonlocal} insert={attachFiles}
              mention={canMention ? startMention : undefined} folder={options.chooseFolder ? addFolder : undefined}
              slash={availableCommands?.length ? startCommand : undefined} plugins={options.pluginMenu} rules={options.openRules}
              controls={applicableControls} />
            {newChat && toolbar}
            {options.composerControls}
            <VisuallyHidden id={shortcuts}>{touchEditor ? 'Enter' : 'Shift+Enter'} for a new line. While working, {busyHelp}</VisuallyHidden>
          </>
        )}
        sendButton={<HStack gap={3} vAlign="center" wrap="wrap" className="composer-send-actions">
          {voiceTrigger}
          {!voiceLabel && stop}
          {draft.text.trim() !== '' &&
            <Button label={sendLabel} tooltip={working ? busyHelp : 'Send'} variant="primary" type="button"
              data-omgui-recipe="button.accent" size="sm" isIconOnly={!working}
              isDisabled={!canSubmit} icon={<Icon icon="arrowUp" size="sm" />} onClick={() => sendDraft()} />}
        </HStack>}
      />
      <HStack gap={1} vAlign="center" hAlign="between" className="composer-context">
        {options.projectMenu ?? <Button label="Projects" aria-label="Projects" aria-description={projectLabel} aria-haspopup="dialog"
          size="sm" variant="ghost" className="composer-project" icon={<Icon icon={FolderIcon} size="sm" />}
          tooltip={project ? projectLabel : 'Choose a project'} isDisabled={newSession.starting} onClick={options.openProjects}>
          <Text type="inherit" maxLines={1} className="session-context-project">{projectLabel}</Text>
        </Button>}
        {options.peerMenu}
        <SessionControls
          session={id} harness={id ? harness ?? null : draftHarnessReady ? newSession.harness || null : null}
          project={project ?? null} onControlAccess={publishControls}
          workspaceRevision={id ? undefined : newSession.scope.workspaceRevision}
          resume={id ? reconnect : undefined} resuming={reconnecting} sending={sending}
          composingGoal={composingGoal} onComposeGoal={enabled => {
            setGoalScope(enabled ? scope : undefined);
            if (enabled) requestAnimationFrame(() => editor.current?.focus());
          }}
          onModelReady={onModelReady}
          settingsHost={chatSettings.host} feedbackHost={controlFeedback.host} />
      </HStack>
    </VStack>
  );
}

