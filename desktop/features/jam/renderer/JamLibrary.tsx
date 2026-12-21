import {client} from './client';
import {useLayoutEffect, useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '../../../ui/TileDialog';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Selector} from '@astryxdesign/core/Selector';
import {Text} from '@astryxdesign/core/Text';
import {TextArea} from '@astryxdesign/core/TextArea';
import {TextInput} from '@astryxdesign/core/TextInput';
import type {JamLibraryRequest} from '../shared/api';

type GraphSource = {name: string; source: string};
type Confirmation = 'run' | 'discard-edit' | 'discard-close';

type LibraryState = {
  selected: string | null;
  preview?: GraphSource;
  draft?: GraphSource;
  confirm?: Confirmation;
  status?: string;
  error?: string;
};

function focusButton(button: HTMLButtonElement | null) {
  button?.focus();
}

export function JamLibrary({sessionId, hasLiveRun, onRun}: {
  sessionId: string; hasLiveRun: boolean; onRun: () => void;
}) {
  const [isOpen, setIsOpen] = useState(false);
  const [names, setNames] = useState<string[]>();
  const [graph, setGraph] = useState<LibraryState>({selected: null});
  const {selected, preview, draft, confirm, status, error} = graph;
  const [pending, setPending] = useState<JamLibraryRequest['kind']>();
  const inFlight = useRef<JamLibraryRequest>(undefined);

  useLayoutEffect(() => () => { inFlight.current = undefined; }, []);

  function close() {
    setIsOpen(false);
    setNames(undefined);
    setGraph({selected: null});
  }

  async function request(action: JamLibraryRequest) {
    if (inFlight.current) return;
    inFlight.current = action;
    setPending(action.kind);
    setGraph(action.kind === 'open' ? {selected} : {...graph, error: undefined, status: undefined});
    try {
      const result = await client().jamLibrary(sessionId, action);
      if (inFlight.current !== action) return;
      setNames(result.names);
      if (action.kind === 'run') {
        close();
        onRun();
      } else if (action.kind === 'open' || action.kind === 'save') {
        if (result.source === undefined) throw new Error('No graph source was returned.');
        const status = action.kind === 'save' ? `Saved “${action.name}” as a new copy.` : `Opened “${action.name}”.`;
        setGraph({selected: action.name, preview: {name: action.name, source: result.source}, status});
      }
    } catch (reason) {
      if (inFlight.current !== action) return;
      const error = reason instanceof Error ? reason.message : String(reason);
      setGraph(current => ({...current, confirm: undefined, error}));
    } finally {
      if (inFlight.current === action) {
        inFlight.current = undefined;
        setPending(undefined);
      }
    }
  }

  const dirty = !!draft && (draft.source !== preview?.source || draft.name !== '');
  const copyName = draft?.name.trim() ?? '';
  const nameTaken = !!names?.includes(copyName);

  function exit(closeLibrary: boolean, discard = false) {
    if (inFlight.current) return;
    if (confirm && !discard) setGraph({...graph, confirm: undefined});
    else if (dirty && !discard) setGraph({...graph, confirm: closeLibrary ? 'discard-close' : 'discard-edit'});
    else if (closeLibrary) close();
    else setGraph({selected, preview});
  }

  return <>
    <Button label="Saved jams" size="sm" variant="secondary" aria-haspopup="dialog" onClick={() => {
      setIsOpen(true);
      void request({kind: 'list'});
    }} />
    {isOpen && <Dialog isOpen width="min(92vw, 46rem)" maxHeight="85dvh" purpose="form"
      onOpenChange={open => { if (!open) exit(true); }}>
      <VStack gap={3}>
        <DialogHeader title="Saved jams" subtitle="Open, edit or run a saved graph from this project." />
        {confirm && preview ? <>
          <Text as="p" weight="semibold">{confirm === 'run' ? `Run “${preview.name}”?` : 'Discard this unsaved copy?'}</Text>
          <Text as="p">{confirm === 'run'
            ? 'This starts a Jam run in this conversation using its current permissions. Ask first still requires approval.'
            : 'Changes to the TOML and copy name will be lost. The saved graph will not change.'}</Text>
          {confirm === 'run' && hasLiveRun && <Text role="status">Finish or cancel the active run first.</Text>}
          <HStack hAlign="end" gap={2} wrap="wrap">
            <Button label="Back" variant="ghost" ref={focusButton} isDisabled={!!pending} onClick={() => exit(false)} />
            {confirm === 'run'
              ? <Button label="Start run" variant="primary" isLoading={pending === 'run'} isDisabled={hasLiveRun}
                onClick={() => { if (!hasLiveRun) void request({kind: 'run', ...preview}); }} />
              : <Button label="Discard changes" variant="destructive" onClick={() => exit(confirm === 'discard-close', true)} />}
          </HStack>
        </> : <>
          {pending === 'list' && <Text role="status">Loading saved jams…</Text>}
          {names && (names.length === 0 ? <Text>No saved jams in this project.</Text> : <HStack align="end" gap={2} wrap="wrap">
            <Selector label="Project graph" placeholder="Choose a saved jam" options={names} value={selected}
              hasClear hasSearch isDisabled={!!pending || !!draft} onChange={name => setGraph({selected: name})} />
            <Button label="Open" variant="secondary" isLoading={pending === 'open'} isDisabled={!selected || !!draft || (!!pending && pending !== 'open')}
              onClick={() => { if (selected) void request({kind: 'open', name: selected}); }} />
          </HStack>)}
          {preview && <>
            <Text as="h3" weight="semibold" style={{overflowWrap: 'anywhere'}}>{preview.name}</Text>
            {draft ? <>
              <TextArea label="Edit graph TOML" value={draft.source} width="100%" rows={12} hasAutoFocus
                hasSpellCheck={false} isReadOnly={!!pending} onChange={source => setGraph({...graph, draft: {...draft, source}})} />
              <TextInput label="Copy name" description="Save a new project graph without changing the original."
                value={draft.name} isReadOnly={!!pending} hasSpellCheck={false}
                status={nameTaken ? {type: 'error', message: 'Choose a name that is not already in this project.'} : undefined}
                onChange={name => setGraph({...graph, draft: {...draft, name}})} />
            </> : <TextArea label="Saved graph TOML" value={preview.source} width="100%" rows={12}
              description="Read-only preview of the full source, including node IDs and edge outcomes." isReadOnly hasSpellCheck={false} />}
          </>}
          {error && <Text role="alert" style={{overflowWrap: 'anywhere'}}>{error}</Text>}
          {status && <Text role="status">{status}</Text>}
          {!draft && preview && hasLiveRun && <Text type="supporting">Finish or cancel the active run before starting another.</Text>}
          <HStack hAlign="end" gap={2} wrap="wrap">
            <Button label="Close" variant="ghost" isDisabled={!!pending} onClick={() => exit(true)} />
            {!names && error && <Button label="Retry" variant="secondary" onClick={() => void request({kind: 'list'})} />}
            {preview && (draft ? <>
              <Button label="Cancel edit" variant="ghost" isDisabled={!!pending} onClick={() => exit(false)} />
              <Button label="Save copy" variant="primary" isLoading={pending === 'save'} isDisabled={!copyName || nameTaken || !draft.source.trim()}
                onClick={() => void request({kind: 'save', from: preview.name, name: copyName, source: draft.source})} />
            </> : <>
              <Button label="Edit TOML" variant="secondary" onClick={() => setGraph({selected, preview, draft: {name: '', source: preview.source}})} />
              <Button label="Run" variant="secondary" isDisabled={hasLiveRun} onClick={() => setGraph({selected, preview, confirm: 'run'})} />
            </>)}
          </HStack>
        </>}
      </VStack>
    </Dialog>}
  </>;
}
