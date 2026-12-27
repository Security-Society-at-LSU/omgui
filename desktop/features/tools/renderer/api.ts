import type {ActivityPreview, MessageActivity} from '../../../app/shared/api';

export type ToolPreviewProps = (ActivityPreview | {kind: 'text'; output: string}) & {
  live: boolean; animateInitially: boolean; status?: MessageActivity['status'];
};

export type ToolsPanelProps = {
  detached?: boolean; pluginsRequest?: {project: string}; embedded?: boolean;
  harness?: string | null; harnesses?: readonly {id: string; label?: string; unavailableReason?: string | null}[] | null;
};
