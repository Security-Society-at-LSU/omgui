import {client} from './client';
import {useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode} from 'react';
import {Button, HStack, Icon, Text, VStack, type IconName} from '@astryxdesign/core';
import {ActionDialog} from '../../../ui/TileDialog';
import {useToast} from '@astryxdesign/core/Toast';
import type {ActiveProfile, PreparedButton, ProfileButton, ProfileButtonContext} from '../../profiles/shared/api';
import {buttonCommand, buttonExtension} from './extension';
import {analyzePreparedButton, executeMappedActions, type RendererActionHost} from './buttonActions';
import {errorMessage} from '../../../app/shared/errorMessage';

const BUTTON_ICONS: Readonly<Record<string, IconName>> = {
  'arrow-up': 'arrowUp', check: 'check', 'chevron-down': 'chevronDown', 'chevron-left': 'chevronLeft',
  'chevron-right': 'chevronRight', 'circle-check': 'success', 'circle-x': 'error', clock: 'clock', timer: 'clock',
  ellipsis: 'moreHorizontal', 'external-link': 'externalLink', layout: 'viewColumns', mic: 'microphone',
  panels: 'viewColumns', search: 'search', square: 'stop', 'triangle-alert': 'warning', wrench: 'wrench',
};

type ButtonRun = {id: string; cancel?: () => void};
type Pending = {button: ProfileButton; prepared: PreparedButton; answer(approved: boolean): void};

const actionLabels = {
  command: 'Run command',
  prompt: 'Send prompt:',
  insert: 'Insert into the draft:',
  open: 'Open tile',
  close: 'Close tile',
  focus: 'Focus tile',
  theme: 'Switch to theme',
  profile: 'Switch to profile',
  notify: 'Show notice:',
  copy: 'Copy to the clipboard:',
};

export function useButtonRunner(
  createHost: () => Omit<RendererActionHost, 'notify' | 'runShell'> & {context: ProfileButtonContext},
  profile: ActiveProfile | null,
) {
  const committedHost = useRef(createHost);
  useLayoutEffect(() => { committedHost.current = createHost; });
  const toast = useToast();
  const extension = useMemo(() => profile && buttonExtension(profile), [profile]);
  const running = useRef<ButtonRun | undefined>(undefined);
  const [pending, setPending] = useState<Pending>();

  useEffect(() => () => {
    running.current?.cancel?.();
    running.current = undefined;
  }, []);

  const run = useCallback(async (button: ProfileButton) => {
    if (!extension) return void toast({body: 'No active profile to run this button from.', type: 'error'});
    if (running.current) {
      return void toast({body: running.current.id === button.id
        ? `Button “${button.label}” is already running.`
        : 'Wait for the running button to finish.'});
    }

    const runState: ButtonRun = {id: button.id};
    running.current = runState;
    let plan: PreparedButton | undefined;
    try {
      const controls = committedHost.current();
      const prepared = await extension.dispatch(buttonCommand(button.id), (slug, id) =>
        client().profilesPrepareButton(slug, id, controls.context));
      plan = prepared;
      if (running.current !== runState) return;
      let analysis = analyzePreparedButton(prepared);
      if (!analysis.runnable) {
        return void toast({body: `Button “${button.label}” can't run here. ${analysis.reason}`, type: 'error'});
      }
      if (analysis.needsConfirmation) {
        const approved = await new Promise<boolean>(answer => {
          runState.cancel = () => answer(false);
          setPending({button, prepared, answer});
        });
        if (running.current !== runState) return;
        setPending(undefined);
        if (!approved) return;
      }
      if (prepared.origin === 'imported') {
        plan = await client().profilesConfirmButton(prepared.id);
        if (running.current !== runState) return;
        analysis = analyzePreparedButton(plan);
        if (!analysis.runnable) throw new Error(analysis.reason);
      }
      const planId = plan.id;
      await executeMappedActions(analysis.actions, {
        ...controls,
        notify: text => toast({body: text}),
        runShell: index => client().profilesRunButtonShell(planId, index),
      });
    } catch (error) {
      toast({body: `Button “${button.label}”: ${errorMessage(error)}`, type: 'error'});
    } finally {
      if (plan) void client().profilesFinishButton(plan.id).catch(() => {});
      if (running.current === runState) running.current = undefined;
    }
  }, [extension, toast]);

  if (!pending) return {run, dialog: undefined};
  const {button, prepared, answer} = pending;
  const imported = prepared.origin === 'imported';
  const title = imported ? 'Run imported button' : 'Run shell command';
  const commands: string[] = [];
  const effects: string[] = [];
  for (const action of prepared.actions) {
    const {kind, value} = action;
    if (kind === 'shell') commands.push(value);
    else if (imported) {
      if (kind === 'set') effects.push(`Set ${action.key} = ${value}`);
      else if (kind === 'prompt' && !value.trim()) effects.push('Send an empty prompt (no-op)');
      else effects.push(`${actionLabels[kind]} ${value}`);
    }
  }
  const codeLine = (line: string, index: number) => <Text key={index} type="code">{line}</Text>;
  const dialog: ReactNode = (
    <ActionDialog title={title + '?'} aria-label={title} showClose width="min(90vw, 30rem)"
      onCancel={() => answer(false)}
      confirm={{label: 'Run once', size: 'sm', variant: 'primary', onClick: () => answer(true)}}>
      <Text as="p">
        {imported
          ? `“${button.label}” comes from an imported profile. Review exactly what it will do before it runs.`
          : `“${button.label}” runs shell commands outside Oh My GUI.`}
      </Text>
      {commands.length > 0 && (
        <VStack gap={1}>
          <Text weight="semibold">Shell command{commands.length === 1 ? '' : 's'}</Text>
          {commands.map(codeLine)}
          <Text type="supporting">Working folder</Text>
          <Text type="code">{prepared.shellCwd}</Text>
        </VStack>
      )}
      {effects.length > 0 && (
        <VStack gap={1}>
          <Text weight="semibold">Other effects from this imported button</Text>
          {effects.map(codeLine)}
        </VStack>
      )}
    </ActionDialog>
  );
  return {run, dialog};
}

export function ProfileButtonBar({buttons, label, run}: {buttons: readonly ProfileButton[]; label: string; run: (button: ProfileButton) => void}) {
  if (!buttons.length) return null;
  return (
    <HStack gap={1} vAlign="center" wrap="wrap" role="toolbar" aria-label={label} className="profile-button-bar">
      {buttons.map(button => {
        const icon = button.icon && Object.hasOwn(BUTTON_ICONS, button.icon) ? BUTTON_ICONS[button.icon] : undefined;
        return (
          <Button key={button.id} label={button.label} size="sm" variant="ghost" isDisabled={button.legacy !== null}
            tooltip={button.legacy !== null ? 'Recreate this legacy button in Buttons.' : button.tooltip || button.label}
            isIconOnly={button.iconOnly && icon !== undefined} icon={icon && <Icon icon={icon} size="sm" />}
            onClick={() => run(button)} />
        );
      })}
    </HStack>
  );
}
