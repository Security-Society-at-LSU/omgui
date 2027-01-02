import {useState} from 'react';
import {Banner, ClickableCard, HStack, Text, TextInput, VStack} from '@astryxdesign/core';
import {Dialog, DialogHeader} from '../../../ui/TileDialog';
import type {ProfileLayoutTile} from '../../profiles/shared/api';
import {useSlots} from './slots';
import {isBuiltinTile, type BuiltinTile} from '../shared/api';
import {tileMetadata} from './catalog';

const pane = (tile: BuiltinTile): ProfileLayoutTile => ({tabs: [tile], active: 0});

export type LayoutTemplate = {name: string; description: string; main: ProfileLayoutTile};

export const layoutTemplates = [
  {
    name: 'Development',
    description: 'Files on the left quarter, Chat above Terminal on the right',
    main: {split: 'row', ratio: 1 / 4, a: pane('files'),
      b: {split: 'column', ratio: 2 / 3, a: pane('chat'), b: pane('terminal')}},
  },
  {
    name: 'Code review',
    description: 'Chat on the left third, Diff on the right two-thirds',
    main: {split: 'row', ratio: 1 / 3, a: pane('chat'), b: pane('files')},
  },
  {name: 'Blank', description: 'One empty pane. Choose your first tile.', main: pane('blank')},
] satisfies LayoutTemplate[];

function Preview({node, flex = 1, review}: {node: ProfileLayoutTile; flex?: number; review: boolean}) {
  if ('split' in node) {
    const Stack = node.split === 'row' ? HStack : VStack;
    return <Stack gap={1} style={{flex}}>
      <Preview review={review} node={node.a} flex={node.ratio} />
      <Preview review={review} node={node.b} flex={1 - node.ratio} />
    </Stack>;
  }
  const tile = node.tabs[node.active];
  return <VStack align="center" justify="center" style={{flex, borderRadius: 'var(--radius-inner)',
    background: tile === 'chat' ? 'var(--color-accent-muted)' : 'var(--color-background-body)',
    border: tile === 'blank' ? 'thin dashed var(--color-border-emphasized)' : 'thin solid var(--color-border)'}}>
    <Text type="supporting" weight="medium">{review && tile === 'files' ? 'Files (Diff)' : tile === 'blank' ? 'Choose a tile' : isBuiltinTile(tile) && tileMetadata(tile).title}</Text>
  </VStack>;
}

export function TemplateCard({template, isDisabled, onChoose}: {
  template: LayoutTemplate; isDisabled?: boolean; onChoose: (template: LayoutTemplate) => void;
}) {
  return <ClickableCard label={template.name} width="100%" padding={2} isDisabled={isDisabled}
    onClick={() => onChoose(template)}>
    <VStack gap={2}>
      <VStack role="img" aria-label={template.description} height="8rem">
        <Preview review={template.name === 'Code review'} node={template.main} />
      </VStack>
      <Text weight="semibold" justify="center" display="block">{template.name}</Text>
    </VStack>
  </ClickableCard>;
}

type LayoutTemplatesProps = {
  initialName: string;
  switchProfile: (slug: string, review: boolean) => Promise<boolean | void>;
  onClose: () => void;
};

export function LayoutTemplates(props: LayoutTemplatesProps) {
  return <TemplateDialog {...props} />;
}

function TemplateDialog({initialName, switchProfile, onClose}: LayoutTemplatesProps) {
  const {useProfileEditor} = useSlots();
  const {snapshot, error, busy, createProfile} = useProfileEditor();
  const [name, setName] = useState(initialName);
  const [created, setCreated] = useState<string>();

  function open(template: LayoutTemplate) {
    if (!snapshot?.active || created) return;
    void createProfile({
      name: name.trim() || template.name, sourceSlug: snapshot.activeSlug, chatFirstPreview: false,
      layout: {main: template.main, hidden: [], windows: []},
    }, async slug => {
      setCreated(slug);
      const switched = await switchProfile(slug, template.name === 'Code review');
      if (switched === false) setCreated(undefined);
      onClose();
    });
  }

  const close = (open: boolean) => { if (!open && !busy) onClose(); };
  const problem = error ?? snapshot?.activeError;
  return <Dialog isOpen aria-label="Layout templates" width="min(94vw, 48rem)" onOpenChange={close}>
    <VStack gap={3} width="100%">
      <DialogHeader title="Layout templates" hasDivider={false} onOpenChange={close} />
      <Text>Choose a layout to open it in a new profile. Switch back anytime in Profiles.</Text>
      <TextInput label="Profile name" isOptional placeholder="Use the template name" value={name} onChange={setName}
        isDisabled={busy || !!created} width="100%" />
      {problem && <Banner status="error" container="section" role="alert" collapsible={false}
        title={created ? `Created ${created}, but couldn't switch. Select Switch in Profiles to try again.` : 'Could not open layout'}
        description={problem} />}
      <HStack gap={3} wrap="wrap">
        {layoutTemplates.map(template => <VStack key={template.name} style={{flex: '1 1 12rem'}}>
          <TemplateCard template={template} isDisabled={!snapshot?.active || busy || !!created} onChoose={open} />
        </VStack>)}
      </HStack>
    </VStack>
  </Dialog>;
}
