import {
  isValidControlId, setPlacement, uniqueButtonId,
  type ProfileButton, type ProfileControls, type ProfileOrigin, type ProfilePlace,
} from '../../profiles/shared/api';
import {parseShortcut} from '../../../ui/keymap';
import {buttonShortcuts} from './buttonActions';

export interface ButtonProblemReport {
  label?: string;
  id?: string;
  keys?: string;
  actions?: string;
  blocking: boolean;
}

export function createButton(controls: ProfileControls, place: ProfilePlace | null) {
  const id = uniqueButtonId(controls, 'New button');
  const button: ProfileButton = {
    id, label: 'New button', icon: null, tooltip: null, keys: null, iconOnly: false,
    actions: [{kind: 'notify', value: ''}], legacy: null,
  };
  const next: ProfileControls = {buttons: [...controls.buttons, button], bars: controls.bars};
  return {controls: place === null ? next : setPlacement(next, id, place, true), id};
}

export function changeButton(controls: ProfileControls, id: string, change: Partial<ProfileButton>, isNew: boolean) {
  const index = controls.buttons.findIndex(button => button.id === id);
  if (index < 0) return {controls, id};
  const current = controls.buttons[index];
  const next: ProfileButton = {...current, ...change};
  if (change.id === undefined) next.id = current.id;
  if (isNew && change.id === undefined && change.label !== undefined &&
    current.id === uniqueButtonId(controls, current.label, current.id)) {
    next.id = uniqueButtonId(controls, next.label, current.id);
  }
  const buttons = controls.buttons.slice();
  buttons[index] = next;
  if (next.id === current.id) return {controls: {...controls, buttons}, id};
  const bars = controls.bars.map(bar => ({...bar, buttons: bar.buttons.map(slot => slot === current.id ? next.id : slot)}));
  return {controls: {buttons, bars}, id: next.id};
}

export function buttonProblems(button: ProfileButton, controls: ProfileControls, platform: string, origin: ProfileOrigin): ButtonProblemReport {
  if (button.legacy !== null) return {blocking: false};
  const report: ButtonProblemReport = {blocking: false};
  if (!button.label.trim()) {
    report.label = 'Enter a label.';
    report.blocking = true;
  }
  const id = (button.id ?? '').trim();
  if (!isValidControlId(id)) {
    report.id = 'Use only lowercase letters, digits and hyphens in the ID.';
    report.blocking = true;
  } else if (controls.buttons.some(other => other.id === button.id && other !== button)) {
    report.id = 'Another button already uses this ID.';
    report.blocking = true;
  }
  const keys = button.keys?.trim() ?? '';
  if (keys && !parseShortcut(keys)) {
    report.keys = 'Invalid shortcut. Try ctrl+shift+r or alt+f5.';
    report.blocking = true;
  } else if (keys) {
    const ordered = controls.buttons.includes(button)
      ? controls.buttons
      : [...controls.buttons, button];
    const prefix = `Button \`${button.id}\`: ${keys} is already `;
    const notices = buttonShortcuts(ordered, platform, origin).notices;
    const conflict = notices.find(notice => notice.startsWith(prefix));
    if (conflict) report.keys = `Shortcut is already ${conflict.slice(prefix.length)}.`;
  }
  if (!button.actions.length) {
    report.actions = 'Add at least one action.';
    report.blocking = true;
  }
  return report;
}
