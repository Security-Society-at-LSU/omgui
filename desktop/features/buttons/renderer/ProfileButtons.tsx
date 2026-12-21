import {client} from './client';
import {useCallback, useEffect, useMemo, useRef, useState, type ReactNode} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '../../../ui/TileDialog';
import {Icon, type IconName} from '@astryxdesign/core/Icon';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {useToast} from '@astryxdesign/core/Toast';
import type {ActiveProfile, ButtonAction, PreparedButton, ProfileButton, ProfileButtonContext} from '../../profiles/shared/api';
import {buttonCommand, buttonExtension} from './extension';
import {analyzePreparedButton, executeMappedActions, type RendererActionHost} from './buttonActions';
import {errorMessage} from '../../../app/shared/errorMessage';

const BUTTON_ICONS: Readonly<Record<string, IconName>> = {
  'arrow-up': 'arrowUp', check: 'check', 'chevron-down': 'chevronDown', 'chevron-left': 'chevronLeft',
  'chevron-right': 'chevronRight', 'circle-check': 'success', 'circle-x': 'error', clock: 'clock', timer: 'clock',
  ellipsis: 'moreHorizontal', 'external-link': 'externalLink', layout: 'viewColumns', mic: 'microphone',
  panels: 'viewColumns', search: 'search', square: 'stop', 'triangle-alert': 'warning', wrench: 'wrench',
};

function buttonIcon(button: Pick<ProfileButton, 'icon'>): IconName | undefined {
  return button.icon && Object.hasOwn(BUTTON_ICONS, button.icon) ? BUTTON_ICONS[button.icon] : undefined;
}

type ButtonRun = {id: string; cancel?: () => void};
type Pending = {button: ProfileButton; prepared: PreparedButton; answer(approved: boolean): void};

function describeAction(action: ButtonAction): string {
  if (action.kind === 'set') return `Set ${action.key} = ${action.value}`;
  switch (action.kind) {
    case 'command': return `Run command ${action.value}`;
    case 'prompt': return action.value.trim() ? `Send prompt: ${action.value}` : 'Send an empty prompt (no-op)';
    case 'insert': return `Insert into the draft: ${action.value}`;
    case 'shell': return `Shell: ${action.value}`;
    case 'open': return `Open tile ${action.value}`;
    case 'close': return `Close tile ${action.value}`;
    case 'focus': return `Focus tile ${action.value}`;
    case 'theme': return `Switch to theme ${action.value}`;
    case 'profile': return `Switch to profile ${action.value}`;
    case 'notify': return `Show notice: ${action.value}`;
    case 'copy': return `Copy to the clipboard: ${action.value}`;
  }
}

export function useButtonRunner(
  host: () => Omit<RendererActionHost, 'notify' | 'runShell'>,
  profile: ActiveProfile | null,
  context: () => ProfileButtonContext,
) {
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
      const controls = host();
      const prepared = await extension.dispatch(buttonCommand(button.id), (slug, id) =>
        client().profilesPrepareButton(slug, id, context()));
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
  }, [context, extension, host, toast]);

  if (!pending) return {run, dialog: undefined};
  const {button, prepared, answer} = pending;
  const imported = prepared.origin === 'imported';
  const title = imported ? 'Run imported button' : 'Run shell command';
  const onOpenChange = (open: boolean) => { if (!open) answer(false); };
  const commands: string[] = [];
  const effects: string[] = [];
  for (const action of prepared.actions) {
    if (action.kind === 'shell') commands.push(action.value);
    else if (imported) effects.push(describeAction(action));
  }
  const codeLine = (line: string, index: number) => <Text key={index} type="code">{line}</Text>;
  const dialog: ReactNode = (
    <Dialog aria-label={title} isOpen width="min(90vw, 30rem)" onOpenChange={onOpenChange}>
      <VStack gap={3}>
        <DialogHeader title={`${title}?`} onOpenChange={onOpenChange} />
        <Text as="p">
          {imported
            ? `“${button.label}” comes from an imported profile. Review exactly what it will do before it runs.`
            : `“${button.label}” runs shell commands outside Oh My GUI.`}
        </Text>
        {commands.length > 0 && (
          <VStack gap={1}>
            <Text weight="semibold">Shell command{commands.length === 1 ? '' : 's'}</Text>
            {commands.map(codeLine)}
            <Text type="supporting" color="secondary">Working folder</Text>
            <Text type="code">{prepared.shellCwd}</Text>
          </VStack>
        )}
        {effects.length > 0 && (
          <VStack gap={1}>
            <Text weight="semibold">Other effects from this imported button</Text>
            {effects.map(codeLine)}
          </VStack>
        )}
        <HStack gap={2} hAlign="end">
          <Button label="Cancel" size="sm" variant="ghost" onClick={() => answer(false)} />
          <Button label="Run once" size="sm" variant="primary" onClick={() => answer(true)} />
        </HStack>
      </VStack>
    </Dialog>
  );
  return {run, dialog};
}

export function ProfileButtonBar({buttons, label, run}: {buttons: readonly ProfileButton[]; label: string; run: (button: ProfileButton) => void}) {
  if (!buttons.length) return null;
  return (
    <HStack gap={1} vAlign="center" wrap="wrap" role="toolbar" aria-label={label} className="profile-button-bar">
      {buttons.map(button => {
        const icon = buttonIcon(button);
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
