import {useDomainResource} from '../../../ui/useDomainResource';
import {client} from './client';
import type {SessionActionDialogProps} from './api';
import {useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HistoryActionDialog} from '../../../ui/HistoryList';
import {HStack} from '@astryxdesign/core/Layout';
import {Selector} from '@astryxdesign/core/Selector';
import {Text} from '@astryxdesign/core/Text';
import {sessionTitle} from '../shared/api';

const noProject = '\0';

export function SessionActionDialog({action: {kind, row}, onClose, onChanged}: SessionActionDialogProps) {
  function finish() {
    onChanged(kind, row.id);
    onClose();
  }

  if (kind === 'rename') return <HistoryActionDialog kind="rename" title="Rename session" label="Session name"
    name={row.title} original={row.title.trim()} onSubmit={title => client().renameSession(row.id, title)} onSuccess={finish} onClose={onClose} />;
  if (kind === 'delete') return <HistoryActionDialog kind="delete" title="Delete session" onClose={onClose}
    onSubmit={() => client().deleteSession(row.id)} onSuccess={finish}>
    Delete “{sessionTitle(row)}” and its local transcript? This cannot be undone.
  </HistoryActionDialog>;
  return <MoveSession id={row.id} from={row.project?.trim() || noProject} onClose={onClose} onSuccess={finish} />;
}

const loadProjects = () => client().listNoteProjects();

function MoveSession({id, from, onClose, onSuccess}: {id: string; from: string; onClose: () => void; onSuccess: () => void}) {
  const [project, setProject] = useState(from);
  const {value: projects, error, reload} = useDomainResource(loadProjects);
  const options = [{label: 'No project', value: noProject}, ...(projects ?? []).map(name => ({label: name, value: name}))];
  if (from !== noProject && !projects?.includes(from)) {
    options.push({label: from, value: from});
  }

  return <HistoryActionDialog kind="move" title="Move to project" confirm="Move session" valid={project !== from}
    onSubmit={() => client().moveSession(id, project === noProject ? null : project)} onSuccess={onSuccess} onClose={onClose}>
    {pending => <>
      <Selector label="Destination project" value={project} options={options} onChange={value => setProject(value ?? noProject)}
        isDisabled={pending} isLoading={!projects && !error} hasSearch={options.length > 8} />
      {error && <HStack gap={2} vAlign="center" wrap="wrap">
        <Text type="supporting" role="alert">Could not load projects.</Text>
        <Button label="Retry" size="sm" onClick={reload} />
      </HStack>}
    </>}
  </HistoryActionDialog>;
}
