import {useMemo, useState} from 'react';
import {
  Badge, Banner, Button, CheckboxInput, HStack, Heading, List, ListItem, Selector, Spinner, Switch, Text,
  TextArea, TextInput, VStack,
} from '@astryxdesign/core';
import {
  addBar, BAR_PLACE_LABELS, buttonActionKinds, buttonBarIds, buttonConditions, deriveControlId, isValidControlId, moveBar,
  PINNED_COMPOSER_BAR, putButton, removeBar, removeButton,
  type ActiveProfile, type GuardedAction, type ProfileButton, type ProfileControls, type ProfilePlace,
} from '../../profiles/shared/api';
import {buttonEligibility, buttonShortcuts, editAction, mapButtonStep} from './buttonActions';
import {parseShortcut} from '../../../ui/keymap';
import {client} from './client';
import {useSlots} from './slots';

const banner = {container: 'section', collapsible: false} as const;
const actionOptions = [...buttonActionKinds];
const conditionOptions = [{value: '', label: 'Always'}, ...buttonConditions];

interface ButtonDraft extends ProfileButton {
  previousId: string | null;
  autoId: boolean;
  recreating: boolean;
  bars: Set<string>;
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
  const active = snapshot?.active;
  const draft = active && drafts.get(active.slug);
  const shortcutWarning = useMemo(() => active &&
    buttonShortcuts(active.buttons, navigator.platform, active.origin).notices.join('; '), [active]);

  function setDraft(change: (current?: ButtonDraft) => ButtonDraft | undefined) {
    if (!active) return;
    setDrafts(previous => {
      const updated = new Map(previous);
      const next = change(previous.get(active.slug));
      if (next) updated.set(active.slug, next);
      else updated.delete(active.slug);
      return updated;
    });
  }

  const close = () => setDraft(() => undefined);
  const edit = (change: Partial<ButtonDraft>) => setDraft(current => current && {...current, ...change});
  const editCollections = (change: (lists: Pick<ButtonDraft, 'actions' | 'bars'>) => void) => setDraft(current => {
    if (!current) return;
    const lists = {bars: new Set(current.bars), actions: current.actions.slice()};
    change(lists);
    return {...current, ...lists};
  });
  const membership = (id: string, checked: boolean) => editCollections(({bars}) => checked ? bars.add(id) : bars.delete(id));

  function startEditing(button: ProfileButton | null, bars = active?.bars ?? []) {
    setDraft(() => ({
      ...(button ?? {id: '', label: '', icon: null, iconOnly: false, tooltip: null, keys: null, actions: [], legacy: null}),
      previousId: button?.id ?? null,
      autoId: !button,
      recreating: false,
      bars: new Set(button ? buttonBarIds(bars, button.id) : []),
    }));
  }

  const saveControls = (profile: ActiveProfile, change: (controls: ProfileControls) => ProfileControls) =>
    client().profilesSave({slug: profile.slug,
      controls: {...change({buttons: profile.buttons, bars: profile.bars}), revision: profile.revisions.controls}});

  const saveDraft = () => {
    if (!active) return;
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
    void updateProfile(() => saveControls(active, controls => putButton(controls, previousId, button, [...bars])),
      `Saved button “${label}”.`, current => {
        const saved = current?.buttons.find(candidate => candidate.id === id);
        if (saved && current) startEditing(saved, current.bars);
      });
  };

  const deleteButton = (id: string) => active && void updateProfile(
    () => saveControls(active, controls => removeButton(controls, id)), `Deleted button “${id}”.`, close,
  );

  function saveBar(change: {kind: 'add' | 'move'; id: string; place: ProfilePlace} | {kind: 'remove'; id: string}) {
    if (!active) return;
    const {id, kind} = change;
    if (kind === 'add') {
      if (!isValidControlId(id)) return setError('Use only lowercase letters, digits and hyphens in the bar ID.');
      if (active.bars.some(bar => bar.id === id)) return setError('A bar already has that ID.');
    }
    const message = kind === 'move' ? `Moved bar “${id}” to ${BAR_PLACE_LABELS[change.place]}.`
      : `${kind === 'add' ? 'Added' : 'Removed'} bar “${id}”.`;
    void updateProfile(() => saveControls(active, controls =>
      kind === 'add' ? addBar(controls, id, change.place)
        : kind === 'move' ? moveBar(controls, id, change.place)
          : removeBar(controls, id)), message, () => {
      if (kind === 'remove') membership(id, false);
      if (kind === 'add' && id === barId.trim()) setBarId('');
    });
  }

  const addCustomBar = () => saveBar({kind: 'add', id: barId.trim(), place: barPlace});
  const placement = (place: ProfilePlace, id?: string) => (
    <Selector {...control} label={id ? `Placement for ${id}` : 'Placement'} isLabelHidden={!!id}
      value={place} options={placeOptions}
      onChange={value => {
        if (!isPlace(value) || value === place) return;
        if (!id) return setBarPlace(value);
        saveBar({kind: 'move', id, place: value});
      }} />
  );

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

      {error && <Banner status="error" {...banner} role="alert"
        title="Button error" description={error} />}
      {notice && <Banner status="info" {...banner} role="status" title={notice} />}
      {shortcutWarning && <Banner status="warning" {...banner} role="status"
        title="Some button shortcuts are inactive" description={shortcutWarning} />}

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
                  <Text type="supporting">Actions run in order. Shell commands require confirmation.</Text>
                  {draft.actions.map((action, index) => {
                    const update = (next: GuardedAction) => editCollections(({actions}) => actions.splice(index, 1, next));
                    const move = (to: number) => editCollections(({actions}) => {
                      actions.splice(to, 0, ...actions.splice(index, 1));
                    });
                    const result = mapButtonStep(action, index, active.origin);
                    return (
                      <VStack key={index} gap={1}>
                        <HStack gap={2} wrap="wrap">
                          <Selector {...control} label="Action" options={actionOptions} value={action.kind}
                            onChange={kind => update(editAction(action, kind))} />
                          <Selector {...control} label="When" options={conditionOptions} value={action.when ?? ''}
                            onChange={when => update(editAction(action, action.kind, when))} />
                        </HStack>
                        {action.kind === 'set' && <TextInput {...control} label="Key" placeholder="color.accent" value={action.key}
                          onChange={key => update({...action, key})} />}
                        <TextArea label="Value" rows={2} value={action.value} isDisabled={busy} hasSpellCheck={false}
                          onChange={value => update({...action, value})} />
                        {'reason' in result && <Text type="supporting">{result.reason}</Text>}
                        <HStack gap={1}>
                          {ghostButton('Up', () => move(index - 1), index === 0)}
                          {ghostButton('Down', () => move(index + 1), index + 1 >= draft.actions.length)}
                          {ghostButton('Remove', () => editCollections(({actions}) => actions.splice(index, 1)))}
                        </HStack>
                      </VStack>
                    );
                  })}
                  <Button label="Add action" size="sm" isDisabled={busy || draft.actions.length >= 64}
                    onClick={() => editCollections(({actions}) => actions.push({kind: 'notify', value: ''}))} />
                </VStack>
              )}
              <VStack gap={1}>
                <Heading level={4}>Bar membership</Heading>
                {active.bars.length === 0
                  ? <Text type="supporting">Add a bar below to place this button.</Text>
                  : active.bars.map(bar => (
                    <CheckboxInput key={bar.id} {...control} label={`${bar.id} (${BAR_PLACE_LABELS[bar.place]})`}
                      value={draft.bars.has(bar.id)}
                      onChange={checked => membership(bar.id, checked)} />
                  ))}
              </VStack>
              <HStack gap={2} wrap="wrap">
                <Button label="Save button" size="sm" variant="primary" isDisabled={busy || !draft.actions.length} onClick={saveDraft} />
                {draft.previousId && <Button label="Delete button" {...control} variant="destructive"
                  onClick={() => deleteButton(draft.previousId!)} />}
                {ghostButton('Close editor', close)}
              </HStack>
            </VStack>
          )}

          <VStack gap={2}>
            {!draft && !active.buttons.length && <Text type="supporting">No buttons in this profile.</Text>}
            {active.buttons.length > 0 && (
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
                      description={`${eligibility.summary}${bars.length ? `; ${bars.join(', ')}` : ''}`}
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
                  onClick={() => saveBar({kind: 'add', id: PINNED_COMPOSER_BAR, place: 'composer'})} />
              )}
            </HStack>
            {active.bars.length > 0 && (
              <List aria-label="Profile bars" edge="flush" density="compact">
                {active.bars.map(bar => (
                  <ListItem key={bar.id} label={bar.id}
                    description={`${bar.buttons.length} button${bar.buttons.length === 1 ? '' : 's'}`}
                    endContent={<HStack gap={2} vAlign="center">
                      {placement(bar.place, bar.id)}
                      {ghostButton('Remove', () => saveBar({kind: 'remove', id: bar.id}))}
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
