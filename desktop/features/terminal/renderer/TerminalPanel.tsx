import {client} from './client';
import type {TerminalViewProps} from './api';
import {useLayoutEffect, useMemo, useRef, useState} from 'react';
import {Button, HStack, Text, TextArea, VStack} from '@astryxdesign/core';
import {assertTerminalCommand, terminalOutputLimit, type TerminalSnapshot} from '../shared/api';
import {parseAnsiOutput} from '../../../ui/ansi';

const pollMs = 200;

function errorMessage(cause: unknown) {
  return cause instanceof Error ? cause.message : String(cause);
}

export function TerminalOutput({text, label, isVisible = true}: TerminalViewProps & {isVisible?: boolean}) {
  const output = useMemo(() => {
    const {text: plain, spans} = parseAnsiOutput(text);
    if (!spans) return plain;
    const parts = [];
    let offset = 0;
    for (const {start, end, fg, bg} of spans) {
      if (start > offset) parts.push(plain.slice(offset, start));
      const chunk = plain.slice(start, end);
      parts.push(fg || bg
        ? <Text key={parts.length} type="inherit" style={{color: fg, backgroundColor: bg}}>{chunk}</Text>
        : chunk);
      offset = end;
    }
    if (offset < plain.length) parts.push(plain.slice(offset));
    return parts;
  }, [text]);
  const transcript = useRef<HTMLPreElement>(null);
  const followsOutput = useRef(true);
  useLayoutEffect(() => {
    const element = transcript.current;
    if (isVisible && element && followsOutput.current) element.scrollTop = element.scrollHeight;
  }, [isVisible, text]);
  return <pre ref={transcript} tabIndex={0} className="terminal-output reserves-keyboard" aria-label={label} role="region"
    onScroll={event => {
      if (!isVisible) return;
      const {scrollTop, scrollHeight, clientHeight} = event.currentTarget;
      followsOutput.current = scrollHeight - scrollTop - clientHeight <= 1;
    }} style={{flex: '1 1 auto', minHeight: 'var(--spacing-8)', overflow: 'auto', margin: 0, padding: 'var(--spacing-2)',
      whiteSpace: 'pre-wrap', overflowWrap: 'anywhere', background: 'var(--color-background-body)', borderRadius: 'var(--radius-element)'}}>
    {output}
  </pre>;
}

type Phase = 'idle' | 'starting' | 'running' | 'stopping';
type Request = {handle: string; timer?: number; running?: boolean; stopping?: boolean; writing?: boolean};
const emptyOutput = {text: '', truncated: false};
type OutputListener = (value: typeof emptyOutput) => void;

export function createTerminalBuffer() {
  let output = emptyOutput;
  let publish: OutputListener | undefined;
  return {
    listen(listener: OutputListener) {
      publish = listener;
      listener(output);
      return () => { publish = undefined; };
    },
    reset() {
      output = emptyOutput;
      publish?.(output);
    },
    append(snapshot: TerminalSnapshot) {
      if (!snapshot.output && !snapshot.truncated) return;
      const room = terminalOutputLimit - snapshot.output.length;
      output = {
        text: (!snapshot.truncated && room > 0 ? output.text.slice(-room) : '') + snapshot.output.slice(-terminalOutputLimit),
        truncated: output.truncated || snapshot.truncated || output.text.length > room,
      };
      publish?.(output);
    },
  };
}

function TerminalScrollback({buffer, isRunning, isVisible}: {
  buffer: {listen(listener: OutputListener): () => void};
  isRunning: boolean;
  isVisible: boolean;
}) {
  const [output, setOutput] = useState(emptyOutput);
  useLayoutEffect(() => {
    if (isVisible) return buffer.listen(setOutput);
  }, [buffer, isVisible]);

  return <>
    {output.truncated && <Text type="supporting">Older terminal output was omitted.</Text>}
    {(isRunning || output.text) && <TerminalOutput isVisible={isVisible} text={output.text} label="Terminal output" />}
  </>;
}

export function TerminalPanel({session, project, isVisible}: {session: string; project: string; isVisible: boolean}) {
  const [phase, setPhase] = useState<Phase>('idle');
  const [notice, setNotice] = useState('Start a local shell for this project.');
  const [error, setError] = useState('');
  const [command, setCommand] = useState('');
  const [writing, setWriting] = useState(false);
  const [buffer] = useState(createTerminalBuffer);
  const active = useRef<Request | null>(null);
  const commandInput = useRef<HTMLTextAreaElement>(null);
  const api = client();

  useLayoutEffect(() => () => {
    const request = active.current;
    active.current = null;
    if (request && !request.stopping) {
      window.clearTimeout(request.timer);
      void api.terminalStop(session, request.handle).catch(() => {});
    }
  }, [api, session]);

  useLayoutEffect(() => {
    if (phase === 'running') commandInput.current?.focus();
  }, [phase]);

  function isActive(request: Request) {
    return active.current === request && !request.stopping;
  }

  function finish(message: string) {
    active.current = null;
    setPhase('idle');
    setWriting(false);
    setNotice(message);
  }

  function receive(request: Request, snapshot: TerminalSnapshot) {
    if (!isActive(request)) return;
    buffer.append(snapshot);
    if (snapshot.state === 'running') {
      if (!request.running) {
        request.running = true;
        setNotice('Shell running. Enter a single command line.');
        setPhase('running');
      }
      request.timer = window.setTimeout(async () => {
        try { receive(request, await api.terminalRead(session, request.handle)); }
        catch (cause) { void stop(request, cause); }
      }, pollMs);
    } else {
      finish(snapshot.message ?? (snapshot.state === 'cancelled' ? 'Terminal was not started.' : 'Terminal exited.'));
    }
  }

  async function start() {
    if (active.current) return;
    const request: Request = {handle: crypto.randomUUID()};
    active.current = request;
    buffer.reset();
    setCommand('');
    setError('');
    setPhase('starting');
    setNotice('Waiting for permission to start the shell…');
    try { receive(request, await api.terminalStart(session, request.handle, project)); }
    catch (cause) {
      if (!isActive(request)) return;
      finish('Could not start the terminal.');
      setError(errorMessage(cause));
    }
  }

  async function stop(request: Request, reason?: unknown) {
    if (!isActive(request)) return;
    request.stopping = true;
    window.clearTimeout(request.timer);
    setPhase('stopping');
    try { await api.terminalStop(session, request.handle); }
    catch (cause) { reason ??= cause; }
    if (active.current !== request) return;
    finish('Terminal stopped.');
    setError(reason == null ? '' : errorMessage(reason));
  }

  const canSubmit = phase === 'running' && !writing && !!command.trim();
  async function submit() {
    const request = active.current;
    if (!canSubmit || !request || !isActive(request) || request.writing) return;
    try {
      assertTerminalCommand(command);
      request.writing = true;
      setWriting(true);
      setError('');
      await api.terminalSubmit(session, request.handle, command);
      if (isActive(request)) setCommand(current => current === command ? '' : current);
    } catch (cause) {
      if (isActive(request)) setError(errorMessage(cause));
    } finally {
      request.writing = false;
      if (isActive(request)) setWriting(false);
    }
  }

  return <VStack as="section" aria-label={`Terminal for ${project}`} width="100%" height="100%" minHeight={0}
    gap={2} isScrollable style={{minWidth: 0}}>
    <Text as="h3" type="supporting" weight="semibold" wordBreak="break-word">{project}</Text>
    <HStack gap={2} wrap="wrap">
      {phase === 'idle'
        ? <Button label="Start terminal" size="sm" variant="primary" onClick={() => void start()} />
        : <Button label={phase === 'starting' ? 'Cancel start' : 'Stop terminal'} size="sm"
          isDisabled={phase === 'stopping'} onClick={() => { if (active.current) void stop(active.current); }} />}
      <Text role="status" type="supporting">{notice}</Text>
    </HStack>
    {error && <Text role="alert" type="supporting" wordBreak="break-word" style={{color: 'var(--color-error)'}}>{error}</Text>}
    <TerminalScrollback buffer={buffer} isRunning={phase === 'running'} isVisible={isVisible} />
    {phase === 'running' && <form onSubmit={event => { event.preventDefault(); void submit(); }} onKeyDown={event => {
      if (event.target !== commandInput.current || event.key !== 'Enter' || event.shiftKey || event.nativeEvent.isComposing) return;
      event.preventDefault();
      if (!event.repeat) void submit();
    }}>
      <HStack className="terminal-action" gap={2} vAlign="end" wrap="wrap">
        <TextArea ref={commandInput} label="Command" size="sm" isLabelHidden placeholder="Command" controlClassName="terminal-command reserves-keyboard" width="100%" rows={1} value={command}
          enterKeyHint="go" hasAutoCorrect={false} hasSpellCheck={false} autoCapitalize="none"
          onChange={value => { setCommand(value); setError(''); }} />
        <Button type="submit" label="Run command" size="sm" isLoading={writing} isDisabled={!canSubmit} />
      </HStack>
    </form>}
  </VStack>;
}
