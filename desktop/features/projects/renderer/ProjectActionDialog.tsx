import {client} from './client';
import type {ProjectActionDialogProps} from './api';
import {HistoryActionDialog} from '../../../ui/HistoryList';

export function ProjectActionDialog({action: {kind, project}, onClose, onChanged}: ProjectActionDialogProps) {
  function finish(name?: string) {
    onClose();
    onChanged(project, name?.trim());
  }

  if (kind === 'rename') return <HistoryActionDialog kind="rename" title="Rename project" label="Project name"
    name={project} onSubmit={name => client().renameProject(project, name.trim())} onSuccess={finish} onClose={onClose} />;
  return <HistoryActionDialog kind="delete" title="Delete project" onClose={onClose}
    onSubmit={() => client().deleteProject(project)} onSuccess={() => finish()}>
    Delete “{project}” and its instructions, notes and project pins? Its sessions will be kept without a project.
    Your project folder and session journals will not be deleted.
  </HistoryActionDialog>;
}
