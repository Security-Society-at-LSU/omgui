import {Button} from '@astryxdesign/core/Button';
import {
  DropdownMenu, DropdownMenuDivider, DropdownMenuItem, DropdownMenuRadioGroup, DropdownMenuRadioItem, DropdownMenuSubMenu,
} from '@astryxdesign/core/DropdownMenu';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {Token} from '@astryxdesign/core/Token';
import {useLayoutEffect, useRef, useState} from 'react';
import {InputIcon} from '../../../ui/InputIcons';
import type {ModelPickerProps} from './MobileModelSheet';
import {modelMark} from './ModelMarks';
import {filterModels} from './modelIdentity';

interface DesktopModelMenuProps extends ModelPickerProps {
  provider?: string;
  presets: {name: string; label: string; active: boolean}[];
  onRole: (name: string) => void;
  hasModel: boolean;
}

function setting(name: string, value: string) {
  return <HStack gap={3} hAlign="between" vAlign="center" width="100%">
    <Text type="inherit">{name}</Text>
    <Text type="inherit" color="secondary" maxLines={1}>{value}</Text>
  </HStack>;
}

function presetTitle(role: string, model: string) {
  return <HStack gap={2} vAlign="center" className="model-menu-summary">
    <Text type="inherit" maxLines={1}>{role}</Text>
    <Token label={model} size="sm" />
  </HStack>;
}

export function DesktopModelMenu({
  isDefaultOpen, modelLabel, effortLabel, models, hasSearch, model, onModel, efforts, effort, onEffort,
  effortNote, isDisabled, isEffortDisabled, provider, presets, onRole, hasModel,
}: DesktopModelMenuProps) {
  const [open, setOpen] = useState(false);
  useLayoutEffect(() => { if (isDefaultOpen) setOpen(true); }, [isDefaultOpen]);
  const results = useRef<HTMLDivElement>(null);
  const [query, setQuery] = useState('');
  const {filteredModels, noMatches} = filterModels(models, hasSearch ? query : '');
  const undo = models.find(item => item.isAction);
  const check = <Icon icon="check" size="sm" color="blue" />;
  const active = presets.find(item => item.active);
  const width = 'min(20rem, calc(100vw - var(--spacing-8)))';

  return (
    <DropdownMenu placement="above" alignment="end" menuWidth={width} isMenuOpen={open}
      onOpenChange={next => {
        setOpen(next);
        if (!next) setQuery('');
      }}
      renderTrigger={trigger => (
        <Button {...trigger} label={`Model: ${modelLabel}`} variant="ghost" size="sm"
          className="session-control-trigger model-menu-trigger" isDisabled={isDisabled}
          aria-description={effortLabel ? `Effort: ${effortLabel}` : undefined}
          endContent={<HStack gap={1} vAlign="center">
            {effortLabel && <Text type="inherit" color="secondary" className="model-menu-effort">{effortLabel}</Text>}
            <InputIcon name="down" />
          </HStack>}>
          <Text type="inherit" maxLines={1} className="session-control-value">{modelLabel}</Text>
        </Button>
      )}
    >
      <DropdownMenuRadioGroup className="model-menu-choices" label="Model presets" value={active?.name ?? ''}
        onChange={name => { if (name && name !== active?.name) onRole(name); }}>
        {!active && hasModel && modelLabel && <DropdownMenuRadioItem value=""
          label={presetTitle(provider ?? 'Current', modelLabel)} endContent={check} />}
        {presets.map(item => <DropdownMenuRadioItem key={item.name} value={item.name}
          label={presetTitle(item.name, item.label)} endContent={item.active && check} />)}
      </DropdownMenuRadioGroup>
      {(hasModel || presets.length > 0) && <DropdownMenuDivider />}
      {effortLabel && <DropdownMenuSubMenu isDisabled={isEffortDisabled} description={effortNote}
        label={setting('Effort', effortLabel)}>
        <DropdownMenuRadioGroup className="model-menu-choices" label="Effort" value={effort} onChange={onEffort}>
          {efforts.map(item => <DropdownMenuRadioItem key={item.value} value={item.value} label={item.label} endContent={item.value === effort && check} />)}
        </DropdownMenuRadioGroup>
      </DropdownMenuSubMenu>}
      {effortLabel && <DropdownMenuDivider />}
      <DropdownMenuSubMenu label="More models" menuWidth={width} onOpenChange={next => { if (!next) setQuery(''); }}
        header={hasSearch && <TextInput label="Search models" isLabelHidden placeholder="Search models"
          value={query} onChange={setQuery} size="sm" onKeyDown={event => {
            if (event.nativeEvent.isComposing || !['ArrowDown', 'ArrowUp', 'Enter'].includes(event.key)) return;
            const rows = results.current?.querySelectorAll<HTMLElement>('[role="menuitemradio"]');
            if (!rows?.length) return;
            event.preventDefault();
            event.stopPropagation();
            if (event.key === 'Enter') rows[0].click();
            else rows[event.key === 'ArrowDown' ? 0 : rows.length - 1].focus();
          }} autoComplete="off" hasSpellCheck={false} />}>
        {noMatches && <DropdownMenuItem label="No matching models" isDisabled />}
        <DropdownMenuRadioGroup ref={results} className="model-menu-choices" label="Model" value={model} onChange={onModel}>
          {filteredModels.map(item => !item.isAction && <DropdownMenuRadioItem key={item.value}
            value={item.value} icon={modelMark(item.brand)}
            label={<Text type="inherit" maxLines={1}>{item.displayLabel}</Text>}
            endContent={<HStack gap={2} vAlign="center">
              {item.description && <Text type="supporting" color="secondary" maxLines={1}>{item.description}</Text>}
              {item.value === model && check}
            </HStack>} />)}
        </DropdownMenuRadioGroup>
      </DropdownMenuSubMenu>
      {undo && <DropdownMenuItem label={undo.displayLabel} onClick={() => onModel(undo.value)} />}
    </DropdownMenu>
  );
}
