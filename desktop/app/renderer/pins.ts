import type {WorkspaceApi} from '../shared/api';
import {createSubscriptions} from '../../ui/subscriptions';

type PinApi = Pick<WorkspaceApi, 'listSessionPins' | 'listProjectPins' | 'setSessionPinned' | 'setProjectPinned'>;
type Snapshot = {pins: Set<string> | null; projectPins: Set<string> | null; pinError: string | null};
type Edit = (snapshot: Snapshot) => Snapshot;

export function createPinStore(api: PinApi) {
  const {subscribe, notify} = createSubscriptions();
  let snapshot: Snapshot = {pins: null, projectPins: null, pinError: null};
  let pending: Edit[] | undefined;

  function publish(next: Snapshot) {
    if (next === snapshot) return;
    snapshot = next;
    notify();
  }

  function edit(apply: Edit) {
    pending?.push(apply);
    publish(apply(snapshot));
  }

  async function loadPins() {
    const edits: Edit[] = [];
    pending = edits;
    const before = snapshot;
    let loaded: Snapshot;
    try {
      const [sessions, projects] = await Promise.all([api.listSessionPins(), api.listProjectPins()]);
      loaded = {pins: new Set(sessions), projectPins: new Set(projects), pinError: null};
    } catch {
      loaded = {...before, pinError: 'Could not load pins.'};
    }
    if (pending !== edits) return;
    pending = undefined;
    publish(edits.reduce((state, apply) => apply(state), loaded));
  }

  async function changePin(kind: 'session' | 'project', name: string, pinned: boolean): Promise<true | string> {
    try {
      if (kind === 'session') await api.setSessionPinned(name, pinned);
      else await api.setProjectPinned(name, pinned);
    } catch {
      const pinError = `Could not ${pinned ? 'pin' : 'unpin'} the ${kind}.`;
      edit(state => ({...state, pinError}));
      return pinError;
    }
    const key = kind === 'session' ? 'pins' : 'projectPins';
    edit(state => {
      if (!state[key]) return state;
      const next = new Set(state[key]);
      if (pinned) next.add(name);
      else next.delete(name);
      return {...state, [key]: next, pinError: null};
    });
    return true;
  }

  function removeSessionPin(id: string) {
    edit(state => {
      if (!state.pins?.has(id)) return state;
      const pins = new Set(state.pins);
      pins.delete(id);
      return {...state, pins};
    });
  }

  return {subscribe, getSnapshot: () => snapshot, loadPins, changePin, removeSessionPin};
}
