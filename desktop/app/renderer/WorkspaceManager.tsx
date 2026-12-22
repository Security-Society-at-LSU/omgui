import {useLayoutEffect, useRef, type ReactNode} from 'react';
import {VStack} from '@astryxdesign/core/Layout';

export type WorkspaceTarget = {field: 'profiles' | 'appearance' | 'buttons'; nonce: number};

export function WorkspaceManager({profiles, appearance, buttons, target}: {
  profiles: ReactNode;
  appearance: ReactNode;
  buttons: ReactNode;
  target?: WorkspaceTarget;
}) {
  const editor = useRef<HTMLElement>(null);
  const handled = useRef<number>(undefined);
  useLayoutEffect(() => {
    if (!target || handled.current === target.nonce) return;
    const field = editor.current?.querySelector<HTMLElement>(`[data-workspace-field="${target.field}"]`);
    if (!field) return;
    handled.current = target.nonce;
    field.scrollIntoView({block: 'start', inline: 'nearest'});
    field.focus({preventScroll: true});
  }, [target]);

  return <VStack as="section" aria-label="Workspace manager" ref={editor} className="workspace-manager"
    width="100%" height="100%" minHeight={0} gap={0}>
    <VStack as="header" data-workspace-field="profiles" tabIndex={-1} padding={3}>
      {profiles}
    </VStack>
    <VStack className="workspace-editor" isScrollable minHeight={0} paddingInline={3} paddingBlockEnd={3} gap={4}>
      <VStack data-workspace-field="appearance" tabIndex={-1}>{appearance}</VStack>
      <VStack data-workspace-field="buttons" tabIndex={-1}>{buttons}</VStack>
    </VStack>
  </VStack>;
}
