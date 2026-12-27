import {Button, HStack, Icon, Text, Token} from '@astryxdesign/core';
import {
  DropdownMenu, DropdownMenuDivider, DropdownMenuItem, DropdownMenuRadioGroup, DropdownMenuRadioItem, DropdownMenuSubMenu,
} from '@astryxdesign/core/DropdownMenu';
import {memo, type ReactElement, type RefObject, useLayoutEffect, useRef, useState} from 'react';
import {InputIcon} from '../../../ui/InputIcons';
import {effortTitle, useModelSearch, type ModelPickerProps} from './MobileModelSheet';
import {modelMark} from './ModelMarks';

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

export const DesktopModelMenu = memo(function DesktopModelMenu(props: DesktopModelMenuProps) {
  const {isDefaultOpen, modelLabel, models, model, onModel, effort, isDisabled, provider, presets, onRole, hasModel} = props;
  const [open, setOpen] = useState(false);
  const effortLabel = effortTitle(effort);
  useLayoutEffect(() => { if (isDefaultOpen) setOpen(true); }, [isDefaultOpen, setOpen]);
  const results = useRef<HTMLDivElement>(null);
  const width = 'min(20rem, calc(100vw - var(--spacing-8)))';

  return (
    <DropdownMenu placement="above" alignment="end" menuWidth={width} isMenuOpen={open}
      onOpenChange={setOpen}
      renderTrigger={trigger => (
        <Button {...trigger} label={`Model: ${modelLabel}`} variant="ghost" size="sm"
          className="session-control-trigger model-menu-trigger" isDisabled={isDisabled}
          aria-description={effortLabel ? `Effort: ${effortLabel}` : undefined}
          endContent={<HStack gap={1} vAlign="center">
            {effortLabel && <Text type="inherit" color="secondary" className="model-menu-effort">{effortLabel}</Text>}
            <InputIcon name="down" />
          </HStack>}>
          <Text type="inherit" maxLines={1}>{modelLabel}</Text>
        </Button>
      )}
    >
      {open && renderChoices()}
    </DropdownMenu>
  );

  function renderChoices() {
    const undo = models.find(item => item.isAction);
    const check = <Icon icon="check" size="sm" color="blue" />;
    const active = presets.find(item => item.active);
    return <>
      <DropdownMenuRadioGroup className="model-menu-choices" label="Model presets" value={active?.name ?? ''}
        onChange={name => { if (name && name !== active?.name) onRole(name); }}>
        {!active && hasModel && modelLabel && <DropdownMenuRadioItem value=""
          label={presetTitle(provider ?? 'Current', modelLabel)} endContent={check} />}
        {presets.map(item => <DropdownMenuRadioItem key={item.name} value={item.name}
          label={presetTitle(item.name, item.label)} endContent={item.active && check} />)}
      </DropdownMenuRadioGroup>
      {(hasModel || presets.length > 0) && <DropdownMenuDivider />}
      {effortLabel && <DropdownMenuSubMenu isDisabled={effort.isDisabled} description={effort.disabledMessage}
        label={setting('Effort', effortLabel)}>
        <DropdownMenuRadioGroup className="model-menu-choices" label="Effort" value={effort.value} onChange={effort.onChange}>
          {effort.options.map(item => <DropdownMenuRadioItem key={item.value} {...item} endContent={item.value === effort.value && check} />)}
        </DropdownMenuRadioGroup>
      </DropdownMenuSubMenu>}
      {effortLabel && <DropdownMenuDivider />}
      <MoreModels models={models} hasSearch={props.hasSearch} model={model} onModel={onModel}
        results={results} width={width} check={check} />
      {undo && <DropdownMenuItem label={undo.displayLabel} onClick={() => onModel(undo.value)} />}
    </>;
  }
});

function MoreModels(props: Pick<ModelPickerProps, 'models' | 'hasSearch' | 'model' | 'onModel'> & {
  results: RefObject<HTMLDivElement | null>; width: string; check: ReactElement;
}) {
  const {model, onModel, results, width, check} = props;
  const {resetSearch, search, filteredModels, noMatches} = useModelSearch(props);

  return <DropdownMenuSubMenu label="More models" menuWidth={width} onOpenChange={next => { if (!next) resetSearch(); }}
    header={search('sm', event => {
      if (event.nativeEvent.isComposing || !['ArrowDown', 'ArrowUp', 'Enter'].includes(event.key)) return;
      const rows = results.current?.querySelectorAll<HTMLElement>('[role="menuitemradio"]');
      if (!rows?.length) return;
      event.preventDefault();
      event.stopPropagation();
      if (event.key === 'Enter') rows[0].click();
      else rows[event.key === 'ArrowDown' ? 0 : rows.length - 1].focus();
    })}>
    {noMatches && <DropdownMenuItem label="No matching models" isDisabled />}
    <DropdownMenuRadioGroup ref={results} className="model-menu-choices" label="Model" value={model} onChange={onModel}>
      {filteredModels.map(item => !item.isAction && <DropdownMenuRadioItem key={item.value}
        value={item.value} icon={modelMark(item.brand)}
        label={<Text type="inherit" maxLines={1}>{item.displayLabel}</Text>}
        endContent={<HStack gap={2} vAlign="center">
          {item.description && <Text type="supporting" maxLines={1}>{item.description}</Text>}
          {item.value === model && check}
        </HStack>} />)}
    </DropdownMenuRadioGroup>
  </DropdownMenuSubMenu>;
}
