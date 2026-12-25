import type {NavigationCommand, SessionSections} from './api';

function* visibleSessions({pinned, projects, recent}: SessionSections) {
  for (const row of pinned) yield row.id;
  for (const {open, rows} of projects) if (open) for (const row of rows) yield row.id;
  for (const row of recent) yield row.id;
}

export function sessionDestination(
  sections: SessionSections, selection: string | null, command: NavigationCommand, project?: string | null,
  displayed?: Iterable<string>,
): string | null | undefined {
  if (command === 'session.new') return null;
  if (command === 'project.next' || command === 'project.previous') {
    return stepProjectSession(sections, selection, command === 'project.next', project);
  }
  if (command !== 'session.first' && command !== 'session.next' && command !== 'session.previous') {
    command satisfies never;
    return undefined;
  }
  let first: string | undefined;
  let last: string | undefined;
  const order = displayed ?? visibleSessions(sections);
  for (const id of order) {
    first ??= id;
    if (command === 'session.first') break;
    if (command === 'session.next' && last === selection) return id;
    if (command === 'session.previous' && id === selection && last !== undefined) return last;
    last = id;
  }
  const target = command === 'session.previous' ? last : first;
  return target !== selection ? target : undefined;
}

export function stepProjectSession(
  {projects}: SessionSections, selection: string | null, forward: boolean, project?: string | null,
): string | undefined {
  const count = projects.length;
  const current = projects.findIndex(entry => project === undefined ? entry.active : entry.project === project);
  const step = forward ? 1 : -1;
  let index = current >= 0 ? current : forward ? -1 : 0;
  for (let remaining = count; remaining > 0; remaining--) {
    index = (index + step + count) % count;
    const first = projects[index].rows[0]?.id;
    if (first !== undefined) return first !== selection ? first : undefined;
  }
  return undefined;
}
