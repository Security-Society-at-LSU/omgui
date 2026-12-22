// Copyright (c) Meta Platforms, Inc. and affiliates.

import {useId, useState, type KeyboardEventHandler, type ReactNode} from 'react';
import {
  BottomSheet, Button, Icon, List, ListItem, SegmentedControl, SegmentedControlItem, Text, TextInput, VStack,
} from '@astryxdesign/core';
import {InputIcon} from '../../../ui/InputIcons';
import {modelMark} from './ModelMarks';
import {filterModels, type ModelPickerOptionPlan} from './modelIdentity';
import {useSlots} from './slots';

type EffortOption = {value: string; label: string};

export interface ModelPickerProps {
  isDefaultOpen: boolean;
  modelLabel: string | null;
  models: readonly ModelPickerOptionPlan[];
  hasSearch: boolean;
  feedback?: {text: string; error: boolean};
  model: string;
  onModel: (value: string) => void;
  isDisabled: boolean;
  effort: {
    options: readonly EffortOption[];
    value: string;
    onChange: (value: string) => void;
    disabledMessage?: string;
    isDisabled: boolean;
  };
}

export function useModelPicker({models, hasSearch, effort}: ModelPickerProps, initialOpen = false) {
  const [open, setOpen] = useState(initialOpen);
  const [query, setQuery] = useState('');
  const effortLabel = effort.options.length ? effort.options.find(item => item.value === effort.value)?.label ?? 'Default' : null;

  function resetSearch(next: boolean) {
    if (!next) setQuery('');
  }
  function onOpenChange(next: boolean) {
    setOpen(next);
    resetSearch(next);
  }
  function search(size: 'sm' | 'md', onKeyDown?: KeyboardEventHandler<HTMLInputElement>) {
    return hasSearch && <TextInput label="Search models" isLabelHidden placeholder="Search models"
      value={query} onChange={setQuery} size={size} onKeyDown={onKeyDown} autoComplete="off" hasSpellCheck={false} />;
  }
  return {open, setOpen, onOpenChange, search, resetSearch, effortLabel, ...filterModels(models, hasSearch ? query : '')};
}

function ChoiceSection({title, children}: {title: string; children: ReactNode}) {
  const heading = useId();
  return <VStack as="section" gap={2} aria-labelledby={heading}>
    <Text type="supporting" as="h3" id={heading}>{title}</Text>
    {children}
  </VStack>;
}

function choiceList(label: string, items: readonly (ModelPickerOptionPlan | EffortOption)[], value: string,
  disabled: boolean, select: (value: string) => void, className?: string) {
  return <List aria-label={label} edge="flush" density="compact" className={className}>
    {items.map(item => {
      const model = 'displayLabel' in item ? item : undefined;
      const selected = !model?.isAction && item.value === value;
      return <ListItem key={item.value} label={'displayLabel' in item ? item.displayLabel : item.label}
        description={model?.description} startContent={model && !model.isAction ? modelMark(model.brand) : undefined}
        endContent={selected ? <Icon icon="check" size="sm" /> : undefined} isSelected={selected}
        isDisabled={disabled} onClick={() => select(item.value)} />;
    })}
  </List>;
}

export function MobileModelSheet(props: ModelPickerProps) {
  const {modelLabel, models, hasSearch, feedback, model, onModel, isDisabled, effort} = props;
  const {SheetTitle} = useSlots();
  const {open, onOpenChange, search, filteredModels, noMatches, effortLabel} = useModelPicker(props, props.isDefaultOpen);
  const {options, disabledMessage, ...selection} = effort;
  const longEffortList = options.length > 4 || options.some(item => item.label.length > 7);
  const close = () => onOpenChange(false);

  function trigger(icon: 'model' | 'effort', label: string, value: string | null) {
    return value !== null && <Button label={`${label}: ${value}`} variant="ghost" size="sm"
      className="session-control-trigger mobile-model-trigger" aria-haspopup="dialog" aria-expanded={open}
      icon={<InputIcon name={icon} />} endContent={<InputIcon name="down" />} onClick={() => onOpenChange(true)}>
      {value}
    </Button>;
  }

  return <>
    {trigger('model', 'Model', modelLabel)}
    {trigger('effort', 'Reasoning effort', effortLabel)}
    <BottomSheet label="Model & reasoning" isOpen={open} height={hasSearch ? 'tall' : 'hug'} onOpenChange={next => { if (!next) close(); }}>
      <VStack gap={3} className="mobile-model-sheet-body">
        <SheetTitle title="Model & reasoning" close={close} />
        {feedback && <Text role={feedback.error ? 'alert' : 'status'} type="supporting">{feedback.text}</Text>}
        {models.length > 0 && <ChoiceSection title="Model">
          {search('md')}
          {noMatches && <Text role="status" color="secondary">No matching models</Text>}
          {filteredModels.length > 0 && choiceList('Model', filteredModels, model, isDisabled, onModel, 'mobile-model-list')}
        </ChoiceSection>}
        {options.length > 0 && <ChoiceSection title="Reasoning effort">
          {longEffortList ? choiceList('Reasoning effort', options, effort.value, effort.isDisabled, effort.onChange) :
            <SegmentedControl label="Reasoning effort" size="md" layout="fill" {...selection}>
              {options.map(item => <SegmentedControlItem key={item.value} {...item} />)}
            </SegmentedControl>}
          {disabledMessage && <Text type="supporting">{disabledMessage}</Text>}
        </ChoiceSection>}
        <Button label="Done" variant="primary" size="lg" width="100%" onClick={close} />
      </VStack>
    </BottomSheet>
  </>;
}
