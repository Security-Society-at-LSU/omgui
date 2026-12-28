import {defineRequests, request, type ApiFor} from '../../../app/shared/request';
import {parseSessionId} from '../../../app/shared/sessionId';
import {parseProjectName} from '../../../app/shared/projectName';

export type DiffApi = ApiFor<typeof diffRequests>;

export type ProjectDiff =
  | {status: 'not-repository' | 'clean'}
  | {status: 'changed'; staged: DiffGroup; unstaged: DiffGroup; untracked: string[]};

type DiffGroup = {files: ProjectDiffFile[]; patch: string};

export type ProjectDiffFile = {
  path: string;
  previousPath?: string;
  added: number | null;
  removed: number | null;
};

export const diffRequests = defineRequests({
  projectDiff: request<ProjectDiff, [session: string, project: string]>(2, ([id, project]) => [parseSessionId(id), parseProjectName(project)]),
});
