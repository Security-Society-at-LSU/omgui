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
  type GuardedAction, type ProfileButton, type ProfilePlace,
} from '../../profiles/shared/api';
import {buttonEligibility, buttonShortcuts, mapButtonStep} from './buttonActions';
import {parseShortcut} from '../../../ui/keymap';
import {client} from './client';
import {useSlots} from './slots';

const actionOptions = [...buttonActionKinds];
const conditionOptions = [{value: '', label: 'Always'}, ...buttonConditions];

interface ButtonDraft extends ProfileButton {
  previousId: string | null;
  autoId: boolean;
  recreating: boolean;
  bars: string[];
}

const iconOptions = [
  {value: '', label: 'No icon'},
  'arrow-up', 'bot', 'brain', 'check', 'chevron-down', 'chevron-left', 'chevron-right', 'chevron-up', 'circle-dot', 'cpu',
  'external-link', 'file-text', 'files', 'folder', 'gauge', 'git-compare', 'git-fork', 'globe', 'image', 'loader-circle',
  'mic', 'mic-off', 'monitor', 'paperclip', 'panel-right', 'panel-right-close', 'pin', 'plus', 'search', 'shield',
  'sliders-horizontal', 'sparkles', 'square', 'terminal', 'triangle-alert', 'wrench', 'play', 'zap', 'eye', 'grip-vertical',
  'circle-check', 'circle-x', 'circle-slash', 'circle-dashed', 'clock', 'timer', 'refresh-cw', 'rotate-ccw', 'git-branch',
  'git-pull-request', 'git-commit-horizontal', 'circle', 'house', 'arrow-left', 'ellipsis', 'file-code', 'pencil', 'chat',
  'panels', 'layout',
];
const placeOptions = Object.entries(BAR_PLACE_LABELS).map(([value, label]) => ({value, label}));

function isPlace(value: string): value is ProfilePlace {
  return Object.hasOwn(BAR_PLACE_LABELS, value);
}

export function ButtonsPanel({run}: {run: (button: ProfileButton) => void}) {
  const {useProfileEditor} = useSlots();
  const {snapshot, error, loading, busy, notice, setError, update: updateProfile} = useProfileEditor();
  const [drafts, setDrafts] = useState(() => new Map<string, ButtonDraft>());
  const [barId, setBarId] = useState('');
  const [barPlace, setBarPlace] = useState<ProfilePlace>('topbar');

  const control = {size: 'sm', isDisabled: busy} as const;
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

  function startEditing(button: ProfileButton | null, bars = active?.bars ?? []) {
    setDraft({
      ...(button ?? {id: '', label: '', icon: null, iconOnly: false, tooltip: null, keys: null, actions: [], legacy: null}),
      previousId: button?.id ?? null,
      autoId: !button,
      recreating: false,
      bars: button ? buttonBarIds(bars, button.id) : [],
    });
  }

  const saveDraft = () => {
    if (!draft) return;
    const {previousId, bars, icon, iconOnly, actions} = draft;
    const label = draft.label.trim();
    const id = draft.id.trim();
    const keys = draft.keys?.trim() || null;
    if (!label) return setError('Enter a label.');
    if (!isValidControlId(id)) return setError('Use only lowercase letters, digits and hyphens in the ID.');
    if (keys && !parseShortcut(keys)) return setError('Invalid shortcut. Try ctrl+shift+r or alt+f5.');
    if (!actions.length) return setError('Add at least one action.');
    const button = {id, label, icon, iconOnly, keys, actions, tooltip: draft.tooltip?.trim() || null, legacy: null};
    void updateProfile(() => client().profilesSaveButton({previousId, button, bars}), `Saved button “${label}”.`, current => {
      const saved = current?.buttons.find(candidate => candidate.id === id);
      if (saved && current) startEditing(saved, current.bars);
    });
  };

  const deleteButton = (id: string) => void updateProfile(
    () => client().profilesDeleteButton(id), `Deleted button “${id}”.`, () => setDraft(undefined),
  );

  const addBar = (id: string, place: ProfilePlace) => {
    if (!isValidControlId(id)) return setError('Use only lowercase letters, digits and hyphens in the bar ID.');
    if (active?.bars.some(bar => bar.id === id)) return setError('A bar already has that ID.');
    void updateProfile(() => client().profilesSaveBar({kind: 'add', id, place}), `Added bar “${id}”.`, () => {
      if (id === barId.trim()) setBarId('');
    });
  };

  const addCustomBar = () => addBar(barId.trim(), barPlace);
  const placement = (place: ProfilePlace, id?: string) => (
    <Selector {...control} label={id ? `Placement for ${id}` : 'Placement'} isLabelHidden={!!id}
      value={place} options={placeOptions}
      onChange={value => {
        if (!isPlace(value) || value === place) return;
        if (!id) return setBarPlace(value);
        void updateProfile(() => client().profilesSaveBar({kind: 'move', id, place: value}),
          `Moved bar “${id}” to ${BAR_PLACE_LABELS[value]}.`);
      }} />
  );

  const removeBar = (id: string) => void updateProfile(
    () => client().profilesSaveBar({kind: 'remove', id}), `Removed bar “${id}”.`,
    () => setDraft(current => ({...current, bars: current.bars.filter(bar => bar !== id)})),
  );

  const edit = (change: Partial<ButtonDraft>) => setDraft(current => ({...current, ...change}));
  const moveAction = (from: number, to: number) => {
    if (!draft) return;
    const actions = draft.actions.slice();
    actions.splice(to, 0, ...actions.splice(from, 1));
    edit({actions});
  };

  const ghostButton = (label: string, onClick: () => void, disabled = false) => (
    <Button label={label} size="sm" variant="ghost" isDisabled={busy || disabled} onClick={onClick} />
  );

  return (
    <VStack as="section" aria-label="Buttons" width="100%" gap={3}>
      <HStack gap={2} vAlign="center" hAlign="between" wrap="wrap">
        <HStack gap={2} vAlign="center">
          <Heading level={3}>Buttons</Heading>
          {active && <Badge label={active.buttons.length} />}
        </HStack>
        {active && !draft && <Button label="New button" {...control} variant="primary" onClick={() => startEditing(null)} />}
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
                <TextInput {...control} label="Label" placeholder="Button label" value={draft.label}
                  onChange={label => edit({label, ...(draft.autoId ? {id: deriveControlId(label)} : {})})} />
                <TextInput {...control} label="ID" placeholder="button-id" value={draft.id}
                  onChange={id => edit({id, autoId: false})} />
              </HStack>
              <HStack gap={2} wrap="wrap" vAlign="end">
                <Selector {...control} label="Icon" value={draft.icon ?? ''} options={iconOptions}
                  onChange={icon => edit({icon: icon || null})} />
                <Switch {...control} label="Icon only" value={draft.iconOnly} onChange={iconOnly => edit({iconOnly})} />
              </HStack>
              <HStack gap={2} wrap="wrap">
                <TextInput {...control} label="Tooltip" placeholder="Optional tooltip" value={draft.tooltip ?? ''}
                  onChange={tooltip => edit({tooltip})} />
                <TextInput {...control} label="Keys" placeholder="ctrl+shift+r" value={draft.keys ?? ''}
                  onChange={keys => edit({keys})} />
              </HStack>
              {draft.legacy !== null && (
                <VStack gap={2}>
                  <TextArea label="Legacy source" description="Disabled. Use this source as a reference; saving actions replaces it."
                    rows={6} value={draft.legacy} isReadOnly hasSpellCheck={false} />
                  {!draft.recreating && <Button label="Recreate as actions" {...control}
                    onClick={() => edit({recreating: true})} />}
                </VStack>
              )}
              {(draft.legacy === null || draft.recreating) && (
                <VStack gap={2}>
                  <Heading level={4}>Actions</Heading>
                  <Text type="supporting">
                    Actions run in order. Shell commands require confirmation.
                  </Text>
                  {draft.actions.map((action, index) => {
                    const update = (next: GuardedAction) => edit({actions: draft.actions.map((item, i) => i === index ? next : item)});
                    const result = mapButtonStep(action, index, active.origin);
                    return (
                      <VStack key={index} gap={1}>
                        <HStack gap={2} wrap="wrap">
                          <Selector {...control} label="Action" options={actionOptions} value={action.kind}
                            onChange={value => {
                              const kind = value as GuardedAction['kind'];
                              const fields = action.when ? {value: action.value, when: action.when} : {value: action.value};
                              update(kind === 'set' ? {...fields, kind, key: ''} : {...fields, kind});
                            }} />
                          <Selector {...control} label="When" options={conditionOptions} value={action.when ?? ''}
                            onChange={value => {
                              const next = {...action};
                              if (value) next.when = value as GuardedAction['when'];
                              else delete next.when;
                              update(next);
                            }} />
                        </HStack>
                        {action.kind === 'set' && <TextInput {...control} label="Key" placeholder="color.accent" value={action.key}
                          onChange={key => update({...action, key})} />}
                        <TextArea label="Value" rows={2} value={action.value} isDisabled={busy} hasSpellCheck={false}
                          onChange={value => update({...action, value})} />
                        {'reason' in result && <Text type="supporting">{result.reason}</Text>}
                        <HStack gap={1}>
                          {ghostButton('Up', () => moveAction(index, index - 1), index === 0)}
                          {ghostButton('Down', () => moveAction(index, index + 1), index + 1 >= draft.actions.length)}
                          {ghostButton('Remove', () => edit({actions: draft.actions.filter((_, i) => i !== index)}))}
                        </HStack>
                      </VStack>
                    );
                  })}
                  <Button label="Add action" size="sm" isDisabled={busy || draft.actions.length >= 64}
                    onClick={() => edit({actions: [...draft.actions, {kind: 'notify', value: ''}]})} />
                </VStack>
              )}
              <VStack gap={1}>
                <Heading level={4}>Bar membership</Heading>
                {active.bars.length === 0
                  ? <Text type="supporting">Add a bar below to place this button.</Text>
                  : active.bars.map(bar => (
                    <CheckboxInput key={bar.id} {...control} label={`${bar.id} (${BAR_PLACE_LABELS[bar.place]})`}
                      value={draft.bars.includes(bar.id)}
                      onChange={checked => edit({bars: [...draft.bars.filter(id => id !== bar.id), ...(checked ? [bar.id] : [])]})} />
                  ))}
              </VStack>
              <HStack gap={2} wrap="wrap">
                <Button label="Save button" size="sm" variant="primary" isDisabled={busy || !draft.actions.length} onClick={saveDraft} />
                {draft.previousId && <Button label="Delete button" {...control} variant="destructive"
                  onClick={() => deleteButton(draft.previousId!)} />}
                {ghostButton('Close editor', () => setDraft(undefined))}
              </HStack>
            </VStack>
          )}

          <VStack gap={2}>
            {!draft && active.buttons.length === 0 ? <Text type="supporting">No buttons in this profile.</Text> : active.buttons.length > 0 && (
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
                        <Button label="Run" size="sm" isDisabled={busy || !eligibility.runnable} onClick={() => run(button)} />
                        {ghostButton('Edit', () => startEditing(button))}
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
                <Button label="Add pinned composer bar" {...control}
                  onClick={() => addBar(PINNED_COMPOSER_BAR, 'composer')} />
              )}
            </HStack>
            {active.bars.length > 0 && (
              <List aria-label="Profile bars" edge="flush" density="compact">
                {active.bars.map(bar => (
                  <ListItem key={bar.id} label={bar.id}
                    description={`${bar.buttons.length} button${bar.buttons.length === 1 ? '' : 's'}`}
                    endContent={<HStack gap={2} vAlign="center">
                      {placement(bar.place, bar.id)}
                      {ghostButton('Remove', () => removeBar(bar.id))}
                    </HStack>} />
                ))}
              </List>
            )}
            <HStack gap={2} vAlign="end" wrap="wrap">
              <TextInput {...control} label="Bar ID" placeholder="review-tools" value={barId}
                onChange={setBarId} onEnter={addCustomBar} />
              {placement(barPlace)}
              <Button label="Add bar" size="sm" isDisabled={busy || !barId.trim()}
                onClick={addCustomBar} />
            </HStack>
          </VStack>
        </>
      )}
    </VStack>
  );
}
