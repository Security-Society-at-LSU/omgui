import {client} from './client';
import type {ProjectActionDialogProps} from './api';
import {HistoryActionDialog} from '../../../ui/HistoryList';
import {createSlots} from '../../../ui/slots';

interface ProjectSlots {
  useProjectNotesGuard: () => (project: string, renamedTo: string | undefined, change: () => Promise<void>) => Promise<void>;
}

const {useSlots, provide} = createSlots<ProjectSlots>();
export const provideProjects = provide;

export function ProjectActionDialog({action: {kind, project}, onClose, onChanged}: ProjectActionDialogProps) {
  const {useProjectNotesGuard} = useSlots();
  const guard = useProjectNotesGuard();

  function rename(name: string) {
    const renamedTo = name.trim();
    return guard(project, renamedTo, () => client().renameProject(project, renamedTo));
  }

  function finish(name?: string) {
    onClose();
    onChanged(project, name?.trim());
  }

  if (kind === 'rename') return <HistoryActionDialog kind="rename" title="Rename project" label="Project name"
    name={project} onSubmit={rename} onSuccess={finish} onClose={onClose} />;
  return <HistoryActionDialog kind="delete" title="Delete project" onClose={onClose}
    onSubmit={() => guard(project, undefined, () => client().deleteProject(project))} onSuccess={() => finish()}>
    Delete “{project}” and its instructions, notes and project pins? Its sessions will be kept without a project.
    Your project folder and session journals will not be deleted.
  </HistoryActionDialog>;
}
