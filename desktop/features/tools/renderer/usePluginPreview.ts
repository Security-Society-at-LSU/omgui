import {useEffect, useRef, useState} from 'react';
import type {PluginAction, PluginHarness, PluginOutcome, PluginPreview, PluginRow} from '../shared/api';
import {client} from './client';
import {actionFor} from './toolsModel';

interface ActionState {
  pending?: PluginAction;
  planning?: boolean;
  preview?: PluginPreview;
  outcome?: PluginOutcome;
  running?: boolean;
  error?: string;
  notice?: string;
}

function discard(id: number) {
  void client().toolsPluginCancel(id).catch(() => {});
}

export function usePluginPreview(project: string, onOutcome: (outcome: PluginOutcome) => void) {
  const [state, setState] = useState<ActionState>({});
  const generation = useRef(0);
  const active = useRef<number | undefined>(undefined);

  function invalidate() {
    generation.current++;
    if (active.current !== undefined) discard(active.current);
    active.current = undefined;
  }

  useEffect(() => {
    setState({});
    return invalidate;
  }, [project]);

  async function execute(request: PluginAction | PluginPreview, toggleName?: string) {
    const current = generation.current;
    let plan: PluginPreview | undefined;
    try {
      if ('id' in request) {
        plan = request;
      } else {
        setState({planning: true});
        plan = await client().toolsPluginPreview(project, request);
        if (current !== generation.current) return discard(plan.id);
        if (toggleName === undefined) {
          active.current = plan.id;
          setState({preview: plan});
          return;
        }
      }

      setState({running: true});
      const outcome = await client().toolsPluginRun(plan.id);
      if (current !== generation.current) return;
      active.current = undefined;
      setState(outcome ? {outcome} : {notice: 'The plugin action was cancelled.'});
      if (outcome) onOutcome(outcome);
    } catch (cause) {
      if (plan && (toggleName !== undefined || active.current === plan.id)) discard(plan.id);
      if (current !== generation.current) return;
      active.current = undefined;
      setState({error: toggleName === undefined ? String(cause) : `Could not update ${toggleName}.`});
    }
  }

  return {
    state,
    busy: Boolean(state.pending || state.preview || state.planning || state.running),
    onPending: (pending: PluginAction) => setState({pending}),
    onPreview: (action: PluginAction) => execute(action),
    onConfirm: (plan: PluginPreview) => execute(plan),
    onCancel() {
      invalidate();
      setState({});
    },
    toggle: (harness: PluginHarness, row: PluginRow, kind: 'enable' | 'disable') =>
      execute(actionFor(harness, row, kind), row.name),
  };
}
