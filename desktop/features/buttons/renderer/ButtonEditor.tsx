import {useRef, useState, type KeyboardEvent} from 'react';
import {
  Button, CheckboxInput, Collapsible, Grid, HStack, Heading, List, ListItem, Selector, Switch, Text, TextArea, TextInput,
  VStack,
} from '@astryxdesign/core';
import {
  BAR_PLACE_LABELS, buttonActionKinds, buttonConditions, idsInPlace, moveInPlace, removeButton, setPlacement,
  type GuardedAction, type ProfileButton, type ProfileControls, type ProfileOrigin, type ProfilePlace,
} from '../../profiles/shared/api';
import {parseShortcut} from '../../../ui/keymap';
import {buttonEligibility, editAction, mapButtonStep} from './buttonActions';
import {buttonProblems, changeButton, createButton} from './buttonDraft';
import {ButtonIcon, buttonIconNames} from './icons';

const actionOptions = [...buttonActionKinds];
const conditionOptions = [{value: '', label: 'Always'}, ...buttonConditions];
const places: readonly ProfilePlace[] = ['topbar', 'composer', 'tile'];
const errorText = {color: 'var(--color-text-error)'} as const;
const iconChoices = ['', ...buttonIconNames] as const;

function IconPicker({value, onChange, isDisabled}: {value: string | null; onChange: (icon: string | null) => void; isDisabled: boolean}) {
  const nodes = useRef(new Map<string, HTMLButtonElement | null>());
  const selected = value !== null && (iconChoices as readonly string[]).includes(value) ? value : '';
  const choose = (name: string) => onChange(name || null);
  const keyDown = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    const last = iconChoices.length - 1;
    let target = index;
    if (event.key === 'ArrowRight' || event.key === 'ArrowDown') target = (index + 1) % iconChoices.length;
    else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') target = (index + last) % iconChoices.length;
    else if (event.key === 'Home') target = 0;
    else if (event.key === 'End') target = last;
    else return;
    event.preventDefault();
    const name = iconChoices[target];
    choose(name);
    nodes.current.get(name)?.focus();
  };
  const option = (name: string, index: number) => {
    const isSelected = selected === name;
    const label = name || 'No icon';
    return <Button key={label} ref={element => { nodes.current.set(name, element); }} label={label}
      size="sm" variant={isSelected ? 'secondary' : 'ghost'}
      icon={name ? <ButtonIcon name={name} /> : undefined}
      isIconOnly={!!name} role="radio" aria-checked={isSelected}
      tabIndex={isSelected ? 0 : -1} isDisabled={isDisabled}
      tooltip={name || undefined}
      onClick={() => choose(name)}
      onKeyDown={event => keyDown(event, index)} />;
  };
  return <VStack gap={1}>
    <Text type="label">Icon</Text>
    <VStack role="radiogroup" aria-label="Icon" gap={1}>
      <HStack gap={1} wrap="wrap">
        {option('', 0)}
        {value !== null && !(iconChoices as readonly string[]).includes(value) &&
          <Text type="supporting" color="secondary">Unknown icon “{value}”. The button shows its text label.</Text>}
      </HStack>
      <Grid columns={8} gap={1}>
        {iconChoices.slice(1).map((name, index) => option(name, index + 1))}
      </Grid>
    </VStack>
  </VStack>;
}

export function ButtonEditor({controls, saved, origin, selected, onSelect, onChange, run, isDisabled = false}: {
  controls: ProfileControls;
  saved: ProfileControls;
  origin: ProfileOrigin;
  selected: string | null;
  onSelect: (id: string | null) => void;
  onChange: (controls: ProfileControls) => void;
  run: (button: ProfileButton) => void;
  isDisabled?: boolean;
}) {
  const button = selected ? controls.buttons.find(item => item.id === selected) ?? null : null;
  if (!button) {
    return <VStack gap={3}>
      <HStack gap={2} vAlign="center" hAlign="between" wrap="wrap">
        <Heading level={4}>Buttons</Heading>
        <Button label="New button" size="sm" variant="primary" isDisabled={isDisabled}
          onClick={() => {
            const created = createButton(controls, null);
            onChange(created.controls);
            onSelect(created.id);
          }} />
      </HStack>
      {!controls.buttons.length && <Text type="supporting">No buttons yet.</Text>}
      {controls.buttons.length > 0 && <List aria-label="Buttons" edge="flush" density="compact">
        {controls.buttons.map(item => {
          const placed = places.filter(place => idsInPlace(controls.bars, place).includes(item.id));
          const where = placed.length ? placed.map(place => BAR_PLACE_LABELS[place]).join(', ') : 'Not placed';
          return <ListItem key={item.id} label={<HStack gap={2} vAlign="center" wrap="wrap">
              <ButtonIcon name={item.icon} />
              <Text weight="semibold">{item.label}</Text>
            </HStack>}
            description={where}
            endContent={<Text type="code" color="secondary">{item.id}</Text>}
            onClick={() => onSelect(item.id)} />;
        })}
      </List>}
    </VStack>;
  }
  return <SelectedEditor button={button} controls={controls} saved={saved} origin={origin} onSelect={onSelect}
    onChange={onChange} run={run} isDisabled={isDisabled} />;
}

function SelectedEditor({button, controls, saved, origin, onSelect, onChange, run, isDisabled}: {
  button: ProfileButton;
  controls: ProfileControls;
  saved: ProfileControls;
  origin: ProfileOrigin;
  onSelect: (id: string | null) => void;
  onChange: (controls: ProfileControls) => void;
  run: (button: ProfileButton) => void;
  isDisabled: boolean;
}) {
  const [typed, setTyped] = useState<{id: string; text: string}>();
  const idText = typed?.id === button.id ? typed.text : button.id;
  const idProblemOf = (id: string) => buttonProblems({...button, id},
    {...controls, buttons: controls.buttons.filter(item => item !== button)}, navigator.platform, origin).id;
  const idProblem = idProblemOf(idText);
  const problems = buttonProblems(button, controls, navigator.platform, origin);
  const isNew = !saved.buttons.some(item => item.id === button.id);
  const stored = saved.buttons.find(item => item.id === button.id);
  const unchanged = stored !== undefined && JSON.stringify(stored) === JSON.stringify(button);
  const eligibility = buttonEligibility(button, origin);
  const runReason = !unchanged ? 'Save to test this button.'
    : !eligibility.runnable ? eligibility.reasons.join(' ') || 'This button cannot run here.'
      : undefined;
  const keysInvalid = !!button.keys?.trim() && !parseShortcut(button.keys.trim());
  const edit = (change: Partial<ProfileButton>) => {
    const result = changeButton(controls, button.id, change, isNew);
    if (result.controls !== controls) onChange(result.controls);
    if (result.id !== button.id) onSelect(result.id);
  };
  const control = {size: 'sm', isDisabled} as const;
  const ghost = (label: string, onClick: () => void, disabled = false) =>
    <Button label={label} size="sm" variant="ghost" isDisabled={isDisabled || disabled} onClick={onClick} />;
  const actionAt = (index: number): GuardedAction => button.actions[index];
  const setActions = (change: (actions: GuardedAction[]) => void) => {
    const actions = button.actions.slice();
    change(actions);
    edit({actions});
  };
  const moveAction = (index: number, to: number) => setActions(actions => {
    actions.splice(to, 0, ...actions.splice(index, 1));
  });
  const updateAction = (index: number, next: GuardedAction) => setActions(actions => {
    actions.splice(index, 1, next);
  });

  return <VStack gap={3}>
    <HStack gap={2} vAlign="center" hAlign="between" wrap="wrap">
      <Heading level={4}>{isNew ? 'New button' : 'Edit button'}</Heading>
      {ghost('All buttons', () => onSelect(null))}
    </HStack>

    <HStack gap={2} wrap="wrap" vAlign="start">
      <TextInput {...control} label="Label" placeholder="Button label" value={button.label}
        status={problems.label ? {type: 'error', message: problems.label} : undefined}
        onChange={label => edit({label})} />
      <TextInput {...control} label="Tooltip" placeholder="Optional tooltip" value={button.tooltip ?? ''}
        onChange={tooltip => edit({tooltip: tooltip || null})} />
    </HStack>

    <IconPicker value={button.icon} isDisabled={isDisabled} onChange={icon => edit({icon})} />

    <HStack><Switch {...control} label="Icon only" value={button.iconOnly} onChange={iconOnly => edit({iconOnly})} /></HStack>

    <TextInput {...control} label="Shortcut" placeholder="ctrl+shift+r" value={button.keys ?? ''}
      status={problems.keys ? {type: keysInvalid ? 'error' : 'warning', message: problems.keys} : undefined}
      onChange={keys => edit({keys: keys || null})} />

    <VStack gap={1}>
      <Text type="label">Show in</Text>
      <HStack gap={2} wrap="wrap">
        {places.map(place => <CheckboxInput key={place} {...control} label={BAR_PLACE_LABELS[place]}
          value={idsInPlace(controls.bars, place).includes(button.id)}
          onChange={checked => onChange(setPlacement(controls, button.id, place, checked))} />)}
      </HStack>
    </VStack>

    {places.map(place => {
      const ids = idsInPlace(controls.bars, place);
      const index = ids.indexOf(button.id);
      if (index < 0) return null;
      return <HStack key={place} gap={2} vAlign="center" wrap="wrap">
        <Text type="supporting">{BAR_PLACE_LABELS[place]}</Text>
        {ghost('Move earlier', () => onChange(moveInPlace(controls, button.id, place, index - 1)), index <= 0)}
        {ghost('Move later', () => onChange(moveInPlace(controls, button.id, place, index + 1)), index >= ids.length - 1)}
      </HStack>;
    })}

    {button.legacy !== null && <VStack gap={2}>
      <TextArea {...control} label="Legacy source" rows={6} value={button.legacy} isReadOnly hasSpellCheck={false}
        description="Disabled. Use this source as a reference; recreating it replaces the legacy source with actions." />
      <HStack gap={2} wrap="wrap">
        <Button label="Recreate as actions" size="sm" isDisabled={isDisabled}
          onClick={() => edit({legacy: null, actions: [{kind: 'notify', value: ''}]})} />
      </HStack>
    </VStack>}

    {button.legacy === null && <VStack gap={2}>
      <Heading level={5}>Actions</Heading>
      <Text type="supporting">Actions run in order. Shell commands require confirmation.</Text>
      {problems.actions && <Text type="supporting" role="alert" style={errorText}>{problems.actions}</Text>}
      {button.actions.map((action, index) => {
        const step = mapButtonStep(action, index, origin);
        return <VStack key={index} gap={1}>
          <HStack gap={2} wrap="wrap">
            <Selector {...control} label="Action" options={actionOptions} value={action.kind}
              onChange={kind => updateAction(index, editAction(action, kind))} />
            <Selector {...control} label="When" options={conditionOptions} value={action.when ?? ''}
              onChange={when => updateAction(index, editAction(action, action.kind, when))} />
          </HStack>
          {action.kind === 'set' && <TextInput {...control} label="Key" placeholder="color.accent" value={action.key}
            onChange={key => updateAction(index, {...action, key})} />}
          <TextArea {...control} label="Value" rows={2} value={action.value} hasSpellCheck={false}
            onChange={value => updateAction(index, {...action, value})} />
          {'reason' in step && <Text type="supporting" color="secondary">{step.reason}</Text>}
          <HStack gap={1} wrap="wrap">
            {ghost('Up', () => moveAction(index, index - 1), index === 0)}
            {ghost('Down', () => moveAction(index, index + 1), index + 1 >= button.actions.length)}
            {ghost('Remove', () => setActions(actions => actions.splice(index, 1)))}
          </HStack>
        </VStack>;
      })}
      <HStack>
        <Button label="Add action" size="sm" isDisabled={isDisabled || button.actions.length >= 64}
          onClick={() => setActions(actions => actions.push({kind: 'notify', value: ''}))} />
      </HStack>
    </VStack>}

    <Collapsible trigger={<Text type="label">Advanced</Text>} defaultIsOpen={false}>
      <TextInput {...control} label="ID" placeholder="button-id" value={idText}
        status={idProblem ? {type: 'error', message: `${idProblem} The ID is still ${button.id}.`} : undefined}
        description="Lowercase letters, digits and hyphens."
        onChange={id => {
          const invalid = idProblemOf(id);
          setTyped(invalid ? {id: button.id, text: id} : undefined);
          if (!invalid) edit({id});
        }} />
    </Collapsible>

    <HStack gap={2} vAlign="center" wrap="wrap">
      <Button label="Run" size="sm" variant="primary" isDisabled={isDisabled || runReason !== undefined}
        onClick={() => run(button)} />
      {runReason && <Text type="supporting" color="secondary">{runReason}</Text>}
      <Button label="Delete button" size="sm" variant="destructive" isDisabled={isDisabled}
        onClick={() => {
          onChange(removeButton(controls, button.id));
          onSelect(null);
        }} />
    </HStack>
  </VStack>;
}
