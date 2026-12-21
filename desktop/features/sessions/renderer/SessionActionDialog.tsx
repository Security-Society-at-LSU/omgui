import {client} from './client';
import type {SessionActionDialogProps} from './api';
import {useEffect, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '../../../ui/TileDialog';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Selector} from '@astryxdesign/core/Selector';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {sessionTitle} from '../shared/api';

const noProject = '\0';
const actionNames = {rename: 'Rename session', move: 'Move to project', delete: 'Delete session'};

export function SessionActionDialog({action: {kind, row}, onClose, onChanged}: SessionActionDialogProps) {
  const heading = actionNames[kind];
  const currentProject = row.project?.trim() || noProject;
  const [title, setTitle] = useState(row.title);
  const [project, setProject] = useState(currentProject);
  const [projects, setProjects] = useState<string[] | null>();
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string>();

  useEffect(() => {
    if (kind !== 'move' || projects !== undefined) return;
    let active = true;
    void client().listNoteProjects().catch(() => null).then(result => {
      if (active) setProjects(result);
    });
    return () => { active = false; };
  }, [projects, kind]);

  const options = [{label: 'No project', value: noProject}, ...(projects ?? []).map(name => ({label: name, value: name}))];
  if (currentProject !== noProject && !projects?.includes(currentProject)) {
    options.push({label: currentProject, value: currentProject});
  }
  const trimmed = title.trim();
  const valid = kind === 'rename' ? !!trimmed && trimmed !== row.title.trim() : kind !== 'move' || project !== currentProject;

  async function submit() {
    if (pending || !valid) return;
    setPending(true);
    setError(undefined);
    try {
      if (kind === 'rename') await client().renameSession(row.id, title);
      else if (kind === 'move') await client().moveSession(row.id, project === noProject ? null : project);
      else await client().deleteSession(row.id);
    } catch (error) {
      setError(error instanceof Error ? error.message : String(error));
      setPending(false);
      return;
    }
    onChanged(kind, row.id);
    onClose();
  }

  return <Dialog aria-label={heading} isOpen width="min(90vw, 27rem)" purpose={kind === 'delete' ? 'info' : 'form'}
    onOpenChange={open => { if (!open && !pending) onClose(); }}>
    <VStack gap={3}>
      <DialogHeader title={heading} />
      {kind === 'rename' && <TextInput label="Session name" value={title} onChange={setTitle}
        isReadOnly={pending} hasAutoFocus onEnter={() => void submit()} />}
      {kind === 'move' && <>
        <Selector label="Destination project" value={project} options={options} onChange={value => setProject(value ?? noProject)}
          isDisabled={pending} isLoading={projects === undefined} hasSearch={options.length > 8} />
        {projects === null && <HStack gap={2} vAlign="center" wrap="wrap">
          <Text type="supporting" role="alert">Could not load projects.</Text>
          <Button label="Retry" size="sm" onClick={() => setProjects(undefined)} />
        </HStack>}
      </>}
      {kind === 'delete' && <Text as="p">Delete “{sessionTitle(row)}” and its local transcript? This cannot be undone.</Text>}
      {error && <Text type="supporting" role="alert">{error}</Text>}
      <HStack gap={2} hAlign="end">
        <Button label="Cancel" variant="ghost" isDisabled={pending} onClick={onClose} />
        <Button label={kind === 'move' ? 'Move session' : heading} isLoading={pending}
          isDisabled={!valid && !pending} variant={kind === 'delete' ? 'destructive' : 'primary'} onClick={() => void submit()} />
      </HStack>
    </VStack>
  </Dialog>;
}
