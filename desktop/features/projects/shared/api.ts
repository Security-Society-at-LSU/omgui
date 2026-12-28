import {
  type Decoded, oneOf, int, record, text, stringOrNull, flag, project, exactRecord, utf8Text, hexToken,
  fitsUtf8,
} from '../../../app/shared/validation';
import {parseProjectName} from '../../../app/shared/projectName';
import {defineRequests, request, type ApiFor} from '../../../app/shared/request';
import {parseSessionId} from '../../../app/shared/sessionId';

export type ProjectSummary = Decoded<typeof summaryFields>;
export type ProjectSessionItem = Decoded<typeof sessionFields>;
export type ProjectOverview = Decoded<typeof overviewFields>;

export interface PinnedProjectFile {
  path: string;
  note?: string;
}

export interface ProjectSettingsEdit {
  revision: string;
  instructions: string;
  pinned: PinnedProjectFile[];
  digestModel: string | null;
}

export interface ChosenProjectFolder {
  folder: string;
  token: string;
}

export interface ProjectWorkspace {
  folder: string | null;
  available: boolean;
}

export interface CreateProjectInput {
  name: string;
  token: string;
  instructions: string;
}

export type ProjectsApi = ApiFor<typeof projectsRequests>;

function settingsRevision(value: unknown): string {
  if (typeof value !== 'string' || !/^[a-f0-9]{64}$/.test(value)) throw new TypeError('Invalid project settings revision');
  return value;
}

const digestState = oneOf('missing', 'fresh', 'stale');

function timestamp(value: unknown, label: string) {
  return int(value, Number.MIN_SAFE_INTEGER, Number.MAX_SAFE_INTEGER, label);
}

function parsePinnedFileResponse(value: unknown, index: number): PinnedProjectFile {
  const object = record(value, `pinned file at index ${index}`);
  const {path, note} = object;
  if (typeof path !== 'string' || (note !== undefined && note !== null && typeof note !== 'string')) {
    throw new TypeError(`Invalid pinned file at index ${index}`);
  }
  return typeof note === 'string' && note.length > 0 ? {path, note} : {path};
}

const sessionFields = {
  id: (value: unknown, label: string) => text(value, label, Infinity),
  title: stringOrNull,
  harness: stringOrNull,
  created: timestamp,
  lastActive: timestamp,
  turns: (value: unknown, label: string) => int(value, 0, Number.MAX_SAFE_INTEGER, label),
  excluded: flag,
  digestState: (value: unknown) => digestState(value, 'project session digest state'),
  digestModel: stringOrNull,
  digestSummary: stringOrNull,
  digestDecisions(value: unknown, label: string): string[] {
    if (!Array.isArray(value) || !value.every(item => typeof item === 'string')) {
      throw new TypeError(`Invalid ${label}`);
    }
    return value;
  },
};

export const summaryFields = {
  name: parseProjectName,
  cwd: stringOrNull,
  sessions: (value: unknown, label: string) => int(value, 0, Number.MAX_SAFE_INTEGER, label),
  lastActive: timestamp,
};

export const overviewFields = {
  name: parseProjectName,
  cwd: stringOrNull,
  revision: settingsRevision,
  instructions: (value: unknown, label: string) => text(value, label, Infinity),
  pinned(value: unknown) {
    if (!Array.isArray(value)) throw new TypeError('Invalid project overview');
    return value.map(parsePinnedFileResponse);
  },
  digestModel: stringOrNull,
  sessions(value: unknown) {
    if (!Array.isArray(value)) throw new TypeError('Invalid project overview');
    return value.map((session, index) => project(sessionFields, session, `project session at index ${index}`));
  },
};

export interface ProjectActionsApi {
  renameProject(from: string, to: string): Promise<void>;
  deleteProject(project: string): Promise<void>;
}

const MAX_PROJECT_INSTRUCTIONS_BYTES = 256 * 1024;
const MAX_PINNED_PROJECT_FILES = 256;
const MAX_PIN_PATH_BYTES = 1024;
const MAX_PIN_NOTE_BYTES = 2048;
const MAX_MODEL_BYTES = 256;

function parseProjectNameInput(value: unknown): string {
  if (typeof value !== 'string' || /[\p{Cc}\uD800-\uDFFF]/u.test(value)) {
    throw new TypeError('Invalid project name');
  }
  const trimmed = value.trim();
  if (!trimmed) {
    throw new TypeError('Invalid project name');
  }
  return parseProjectName(trimmed);
}

function parseCreateProjectInput(value: unknown): CreateProjectInput {
  const input = exactRecord(value, ['name', 'token', 'instructions'], 'Invalid new project input');
  const {name, token, instructions} = input;
  const text = utf8Text(instructions, MAX_PROJECT_INSTRUCTIONS_BYTES, 'project instructions');
  return {
    name: parseProjectNameInput(name),
    token: hexToken(token, 'project folder selection'),
    instructions: text,
  };
}

function parsePinnedProjectFileInput(value: unknown): PinnedProjectFile {
  const {path, note} = exactRecord(value, ['path'], 'Invalid pinned file', 'note');
  if (typeof path !== 'string' || !path.trim() || /[\0\uD800-\uDFFF]/u.test(path) || !fitsUtf8(path.trim(), MAX_PIN_PATH_BYTES)) {
    throw new TypeError('Invalid pinned file path');
  }
  const trimmedNote = note === undefined ? '' : utf8Text(note, MAX_PIN_NOTE_BYTES, 'pinned file note').trim();
  return trimmedNote ? {path: path.trim(), note: trimmedNote} : {path: path.trim()};
}

function parseProjectSettingsEdit(value: unknown): ProjectSettingsEdit {
  const {revision, instructions, pinned, digestModel} = exactRecord(value,
    ['revision', 'instructions', 'pinned', 'digestModel'], 'Invalid project settings');
  const text = utf8Text(instructions, MAX_PROJECT_INSTRUCTIONS_BYTES, 'project instructions');
  if (!Array.isArray(pinned) || pinned.length > MAX_PINNED_PROJECT_FILES) {
    throw new TypeError('Invalid pinned files list');
  }
  if (digestModel !== null && (typeof digestModel !== 'string' || /[\p{Cc}\uD800-\uDFFF]/u.test(digestModel) || !fitsUtf8(digestModel, MAX_MODEL_BYTES))) {
    throw new TypeError('Invalid digest model');
  }
  const trimmedModel = digestModel === null ? null : digestModel.trim() || null;
  return {
    revision: settingsRevision(revision),
    instructions: text,
    pinned: pinned.map(parsePinnedProjectFileInput),
    digestModel: trimmedModel,
  };
}

export const projectsRequests = defineRequests({
  listProjects: request<ProjectSummary[]>(0, () => []),
  projectWorkspace: request<ProjectWorkspace, [project: string]>(1, ([project]) => [parseProjectName(project)]),
  projectOverview: request<ProjectOverview, [project: string]>(1, ([project]) => [parseProjectName(project)]),
  chooseProjectFolder: request<ChosenProjectFolder | null>(0, () => []),
  createProject: request<string, [input: CreateProjectInput]>(1, ([input]) => [parseCreateProjectInput(input)]),
  setProjectFolder: request<string | null, [project: string]>(1, ([project]) => [parseProjectName(project)]),
  saveProjectSettings: request<ProjectOverview, [project: string, edit: ProjectSettingsEdit]>(2, ([project, edit]) => [
    parseProjectName(project),
    parseProjectSettingsEdit(edit),
  ]),
  setProjectSessionIncluded: request<boolean, [sessionId: string, included: boolean]>(2, ([sessionId, included]) => {
    if (typeof included !== 'boolean') throw new TypeError('Invalid session context flag');
    return [parseSessionId(sessionId), included];
  }),
}, {
  activation: {
    chooseProjectFolder: 'Choosing a project folder requires a user gesture.',
    setProjectFolder: 'Changing a project folder requires a user gesture.',
  },
});
