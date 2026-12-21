import {useMemo, useState} from 'react';
import {Badge} from '@astryxdesign/core/Badge';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {List, ListItem} from '@astryxdesign/core/List';
import {Selector} from '@astryxdesign/core/Selector';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Switch} from '@astryxdesign/core/Switch';
import {Heading, Text} from '@astryxdesign/core/Text';
import {TextArea} from '@astryxdesign/core/TextArea';
import {TextInput} from '@astryxdesign/core/TextInput';
import {
  BAR_PLACE_LABELS, buttonActionKinds, buttonBarIds, buttonConditions, deriveControlId, isValidControlId, PINNED_COMPOSER_BAR,
  type GuardedAction, type ProfileBar, type ProfileButton, type ProfilePlace,
} from '../../profiles/shared/api';
import {buttonEligibility, buttonShortcuts, mapButtonStep} from './buttonActions';
import {parseShortcut} from '../../../ui/keymap';
import {useSlots} from './slots';

const actionOptions = [...buttonActionKinds];
const conditionOptions = [{value: '', label: 'Always'}, ...buttonConditions];

interface ButtonDraft extends ProfileButton {
  previousId: string | null;
  autoId: boolean;
  tooltip: string;
  keys: string;
  recreating: boolean;
  bars: string[];
}

const PROFILE_ICON_NAMES = [
  'arrow-up', 'bot', 'brain', 'check', 'chevron-down', 'chevron-left', 'chevron-right', 'chevron-up', 'circle-dot', 'cpu',
  'external-link', 'file-text', 'files', 'folder', 'gauge', 'git-compare', 'git-fork', 'globe', 'image', 'loader-circle',
  'mic', 'mic-off', 'monitor', 'paperclip', 'panel-right', 'panel-right-close', 'pin', 'plus', 'search', 'shield',
  'sliders-horizontal', 'sparkles', 'square', 'terminal', 'triangle-alert', 'wrench', 'play', 'zap', 'eye', 'grip-vertical',
  'circle-check', 'circle-x', 'circle-slash', 'circle-dashed', 'clock', 'timer', 'refresh-cw', 'rotate-ccw', 'git-branch',
  'git-pull-request', 'git-commit-horizontal', 'circle', 'house', 'arrow-left', 'ellipsis', 'file-code', 'pencil', 'chat',
  'panels', 'layout',
];
const NO_ICON = '';
const iconOptions = [{value: NO_ICON, label: 'No icon'}, ...PROFILE_ICON_NAMES];
const placeOptions = Object.entries(BAR_PLACE_LABELS).map(([value, label]) => ({value, label}));

function isPlace(value: string): value is ProfilePlace {
  return Object.hasOwn(BAR_PLACE_LABELS, value);
}

function createDraft(button: ProfileButton | null, bars: readonly ProfileBar[]): ButtonDraft {
  return {
    previousId: button?.id ?? null,
    autoId: !button,
    id: button?.id ?? '',
    label: button?.label ?? '',
    tooltip: button?.tooltip ?? '',
    keys: button?.keys ?? '',
    iconOnly: button?.iconOnly ?? false,
    icon: button?.icon ?? null,
    actions: button?.actions ?? [],
    legacy: button?.legacy ?? null,
    recreating: false,
    bars: button ? buttonBarIds(bars, button.id) : [],
  };
}

function buttonError(button: ProfileButton): string | undefined {
  if (!button.label) return 'Enter a label.';
  if (!isValidControlId(button.id)) return 'Use only lowercase letters, digits and hyphens in the ID.';
  if (button.keys && !parseShortcut(button.keys)) return 'Invalid shortcut. Try ctrl+shift+r or alt+f5.';
  if (!button.actions.length) return 'Add at least one action.';
}

interface ButtonsPanelProps {
  run: (button: ProfileButton) => void;
}

export function ButtonsPanel({run}: ButtonsPanelProps) {
  const {useProfileEditor} = useSlots();
  const {snapshot, error, loading, busy, notice, setError, saveButton, deleteButton: removeButton, editBar} = useProfileEditor();
  const [drafts, setDrafts] = useState(() => new Map<string, ButtonDraft>());
  const [barId, setBarId] = useState('');
  const [barPlace, setBarPlace] = useState<ProfilePlace>('topbar');

  const active = snapshot?.active ?? null;
  const draft = active && drafts.get(active.slug);
  const shortcutNotices = useMemo(
    () => active ? buttonShortcuts(active.buttons, navigator.platform, active.origin).notices : [],
    [active],
  );

  function setDraft(next: ButtonDraft | undefined | ((current: ButtonDraft) => ButtonDraft)) {
    if (!active) return;
    setDrafts(previous => {
      const current = previous.get(active.slug);
      const value = typeof next === 'function' ? current && next(current) : next;
      if (current === value) return previous;
      const updated = new Map(previous);
      if (value) updated.set(active.slug, value);
      else updated.delete(active.slug);
      return updated;
    });
  }

  const saveDraft = () => {
    if (!draft) return;
    const button: ProfileButton = {
      id: draft.id.trim(),
      label: draft.label.trim(),
      icon: draft.icon,
      tooltip: draft.tooltip.trim() || null,
      keys: draft.keys.trim() || null,
      iconOnly: draft.iconOnly,
      actions: draft.actions,
      legacy: null,
    };
    const invalid = buttonError(button);
    if (invalid) {
      setError(invalid);
      return;
    }
    void saveButton({previousId: draft.previousId, button, bars: draft.bars}, (saved, bars) => setDraft(createDraft(saved, bars)));
  };

  const deleteButton = (id: string) => void removeButton(id, () => setDraft(undefined));

  const addBar = (id: string, place: ProfilePlace) => {
    if (!isValidControlId(id)) {
      setError('Use only lowercase letters, digits and hyphens in the bar ID.');
      return;
    }
    if (active?.bars.some(bar => bar.id === id)) {
      setError('A bar already has that ID.');
      return;
    }
    void editBar({kind: 'add', id, place}, () => {
      if (id === barId.trim()) setBarId('');
    });
  };

  const addCustomBar = () => addBar(barId.trim(), barPlace);
  const moveBar = (id: string, place: ProfilePlace) => void editBar({kind: 'move', id, place});

  const removeBar = (id: string) => void editBar({kind: 'remove', id}, () => {
    setDraft(current => ({...current, bars: current.bars.filter(bar => bar !== id)}));
  });

  const edit = (change: Partial<ButtonDraft>) => setDraft(current => ({...current, ...change}));
  const moveAction = (from: number, to: number) => {
    if (!draft) return;
    const actions = draft.actions.slice();
    actions.splice(to, 0, ...actions.splice(from, 1));
    edit({actions});
  };

  return (
    <VStack as="section" aria-label="Buttons" width="100%" gap={3}>
      <HStack gap={2} vAlign="center" hAlign="between" wrap="wrap">
        <HStack gap={2} vAlign="center">
          <Heading level={3}>Buttons</Heading>
          {active && <Badge label={active.buttons.length} />}
        </HStack>
        {active && !draft && <Button label="New button" size="sm" variant="primary" isDisabled={busy}
          onClick={() => setDraft(createDraft(null, active.bars))} />}
      </HStack>

      {error && <Banner status="error" container="section" role="alert" collapsible={false}
        title="Button error" description={error} />}
      {notice && <Banner status="info" container="section" role="status" collapsible={false} title={notice} />}
      {shortcutNotices.length > 0 && <Banner status="warning" container="section" role="status" collapsible={false}
        title="Some button shortcuts are inactive" description={shortcutNotices.join('; ')} />}

      {!snapshot && loading && <Spinner label="Loading profile buttons…" />}
      {active && (
        <>
          {draft && (
            <VStack gap={3}>
              <Heading level={3}>{draft.previousId ? 'Edit button' : 'New button'}</Heading>
              <HStack gap={2} wrap="wrap">
                <TextInput label="Label" placeholder="Button label" size="sm" value={draft.label} isDisabled={busy}
                  onChange={label => edit({label, ...(draft.autoId ? {id: deriveControlId(label)} : {})})} />
                <TextInput label="ID" placeholder="button-id" size="sm" value={draft.id} isDisabled={busy}
                  onChange={id => edit({id, autoId: false})} />
              </HStack>
              <HStack gap={2} wrap="wrap" vAlign="end">
                <Selector label="Icon" size="sm" value={draft.icon ?? NO_ICON} options={iconOptions} isDisabled={busy}
                  onChange={icon => edit({icon: icon || null})} />
                <Switch label="Icon only" size="sm" value={draft.iconOnly} isDisabled={busy} onChange={iconOnly => edit({iconOnly})} />
              </HStack>
              <HStack gap={2} wrap="wrap">
                <TextInput label="Tooltip" placeholder="Optional tooltip" size="sm" value={draft.tooltip} isDisabled={busy}
                  onChange={tooltip => edit({tooltip})} />
                <TextInput label="Keys" placeholder="ctrl+shift+r" size="sm" value={draft.keys} isDisabled={busy}
                  onChange={keys => edit({keys})} />
              </HStack>
              {draft.legacy !== null && (
                <VStack gap={2}>
                  <TextArea label="Legacy source" description="Disabled. Use this source as a reference; saving actions replaces it."
                    rows={6} value={draft.legacy} isReadOnly hasSpellCheck={false} />
                  {!draft.recreating && <Button label="Recreate as actions" size="sm" variant="secondary" isDisabled={busy}
                    onClick={() => edit({recreating: true})} />}
                </VStack>
              )}
              {(draft.legacy === null || draft.recreating) && (
                <VStack gap={2}>
                  <Heading level={4}>Actions</Heading>
                  <Text type="supporting" color="secondary">
                    Actions run in order. Shell commands require confirmation.
                  </Text>
                  {draft.actions.map((action, index) => {
                    const update = (next: GuardedAction) => edit({actions: draft.actions.map((item, i) => i === index ? next : item)});
                    const result = mapButtonStep(action, index, active.origin);
                    return (
                      <VStack key={index} gap={1}>
                        <HStack gap={2} wrap="wrap">
                          <Selector label="Action" size="sm" options={actionOptions} value={action.kind} isDisabled={busy}
                            onChange={value => {
                              const kind = value as GuardedAction['kind'];
                              const fields = action.when ? {value: action.value, when: action.when} : {value: action.value};
                              update(kind === 'set' ? {...fields, kind, key: ''} : {...fields, kind});
                            }} />
                          <Selector label="When" size="sm" options={conditionOptions} value={action.when ?? ''} isDisabled={busy}
                            onChange={value => {
                              const next = {...action};
                              if (value) next.when = value as GuardedAction['when'];
                              else delete next.when;
                              update(next);
                            }} />
                        </HStack>
                        {action.kind === 'set' && <TextInput label="Key" placeholder="color.accent" size="sm" value={action.key}
                          isDisabled={busy} onChange={key => update({...action, key})} />}
                        <TextArea label="Value" rows={2} value={action.value} isDisabled={busy} hasSpellCheck={false}
                          onChange={value => update({...action, value})} />
                        {'reason' in result && <Text type="supporting" color="secondary">{result.reason}</Text>}
                        <HStack gap={1}>
                          <Button label="Up" size="sm" variant="ghost" isDisabled={busy || index === 0}
                            onClick={() => moveAction(index, index - 1)} />
                          <Button label="Down" size="sm" variant="ghost" isDisabled={busy || index + 1 >= draft.actions.length}
                            onClick={() => moveAction(index, index + 1)} />
                          <Button label="Remove" size="sm" variant="ghost" isDisabled={busy}
                            onClick={() => edit({actions: draft.actions.filter((_, i) => i !== index)})} />
                        </HStack>
                      </VStack>
                    );
                  })}
                  <Button label="Add action" size="sm" variant="secondary" isDisabled={busy || draft.actions.length >= 64}
                    onClick={() => edit({actions: [...draft.actions, {kind: 'notify', value: ''}]})} />
                </VStack>
              )}
              <VStack gap={1}>
                <Heading level={4}>Bar membership</Heading>
                {active.bars.length === 0
                  ? <Text type="supporting" color="secondary">Add a bar below to place this button.</Text>
                  : active.bars.map(bar => (
                    <CheckboxInput key={bar.id} label={`${bar.id} (${BAR_PLACE_LABELS[bar.place]})`} size="sm"
                      value={draft.bars.includes(bar.id)} isDisabled={busy}
                      onChange={checked => edit({bars: [...draft.bars.filter(id => id !== bar.id), ...(checked ? [bar.id] : [])]})} />
                  ))}
              </VStack>
              <HStack gap={2} wrap="wrap">
                <Button label="Save button" size="sm" variant="primary" isDisabled={busy || !draft.actions.length} onClick={saveDraft} />
                {draft.previousId && <Button label="Delete button" size="sm" variant="destructive" isDisabled={busy}
                  onClick={() => deleteButton(draft.previousId!)} />}
                <Button label="Close editor" size="sm" variant="ghost" isDisabled={busy} onClick={() => setDraft(undefined)} />
              </HStack>
            </VStack>
          )}

          <VStack gap={2}>
            {!draft && active.buttons.length === 0 ? <Text type="supporting" color="secondary">No buttons in this profile.</Text> : active.buttons.length > 0 && (
              <List aria-label="Profile buttons" edge="flush" density="compact">
                {active.buttons.map(button => {
                  const eligibility = buttonEligibility(button, active.origin);
                  const bars = buttonBarIds(active.bars, button.id);
                  return (
                    <ListItem key={button.id} isSelected={draft?.previousId === button.id}
                      label={<HStack gap={2} vAlign="center" wrap="wrap">
                        <Text weight="semibold">{button.label}</Text>
                        <Text type="code" color="secondary">{button.id}</Text>
                        {button.keys && <Text type="code" color="secondary">{button.keys}</Text>}
                      </HStack>}
                      description={`${eligibility.summary}${bars.length ? ` · ${bars.join(', ')}` : ''}`}
                      endContent={<HStack gap={1} vAlign="center">
                        <Button label="Run" size="sm" variant="secondary" isDisabled={busy || !eligibility.runnable} onClick={() => run(button)} />
                        <Button label="Edit" size="sm" variant="ghost" isDisabled={busy}
                          onClick={() => setDraft(createDraft(button, active.bars))} />
                      </HStack>} />
                  );
                })}
              </List>
            )}
          </VStack>

          <VStack gap={3}>
            <HStack gap={2} vAlign="center" hAlign="between" wrap="wrap">
              <Heading level={3}>Bars</Heading>
              {!active.bars.some(bar => bar.id === PINNED_COMPOSER_BAR) && (
                <Button label="Add pinned composer bar" size="sm" variant="secondary" isDisabled={busy}
                  onClick={() => addBar(PINNED_COMPOSER_BAR, 'composer')} />
              )}
            </HStack>
            {active.bars.length > 0 && (
              <List aria-label="Profile bars" edge="flush" density="compact">
                {active.bars.map(bar => (
                  <ListItem key={bar.id} label={bar.id}
                    description={`${bar.buttons.length} button${bar.buttons.length === 1 ? '' : 's'}`}
                    endContent={<HStack gap={2} vAlign="center">
                      <Selector label={`Placement for ${bar.id}`} isLabelHidden size="sm" value={bar.place} options={placeOptions}
                        isDisabled={busy} onChange={value => { if (isPlace(value) && value !== bar.place) moveBar(bar.id, value); }} />
                      <Button label="Remove" size="sm" variant="ghost" isDisabled={busy} onClick={() => removeBar(bar.id)} />
                    </HStack>} />
                ))}
              </List>
            )}
            <HStack gap={2} vAlign="end" wrap="wrap">
              <TextInput label="Bar ID" placeholder="review-tools" size="sm" value={barId} isDisabled={busy}
                onChange={setBarId} onEnter={addCustomBar} />
              <Selector label="Placement" size="sm" value={barPlace} options={placeOptions} isDisabled={busy}
                onChange={value => { if (isPlace(value)) setBarPlace(value); }} />
              <Button label="Add bar" size="sm" variant="secondary" isDisabled={busy || !barId.trim()}
                onClick={addCustomBar} />
            </HStack>
          </VStack>
        </>
      )}
    </VStack>
  );
}
