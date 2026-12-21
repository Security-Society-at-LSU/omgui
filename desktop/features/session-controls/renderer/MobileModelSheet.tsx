// Copyright (c) Meta Platforms, Inc. and affiliates.

import {useId, useState, type ReactNode} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {BottomSheet} from '@astryxdesign/core/BottomSheet';
import {Icon} from '@astryxdesign/core/Icon';
import {VStack} from '@astryxdesign/core/Layout';
import {List, ListItem} from '@astryxdesign/core/List';
import {SegmentedControl, SegmentedControlItem} from '@astryxdesign/core/SegmentedControl';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {InputIcon} from '../../../ui/InputIcons';
import {modelMark} from './ModelMarks';
import {filterModels, type ModelPickerOptionPlan} from './modelIdentity';
import {useSlots} from './slots';

type EffortOption = {value: string; label: string};

export interface ModelPickerProps {
  isDefaultOpen: boolean;
  modelLabel: string | null;
  effortLabel: string | null;
  models: readonly ModelPickerOptionPlan[];
  hasSearch: boolean;
  feedback?: {text: string; error: boolean};
  model: string;
  onModel: (value: string) => void;
  efforts: readonly EffortOption[];
  effort: string;
  onEffort: (value: string) => void;
  effortNote?: string;
  isDisabled: boolean;
  isEffortDisabled: boolean;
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

export function MobileModelSheet({
  isDefaultOpen,
  modelLabel,
  effortLabel,
  models,
  hasSearch,
  feedback,
  model,
  onModel,
  efforts,
  effort,
  onEffort,
  effortNote,
  isDisabled,
  isEffortDisabled,
}: ModelPickerProps) {
  const {SheetTitle} = useSlots();
  const [open, setOpen] = useState(isDefaultOpen);
  const [query, setQuery] = useState('');
  const {filteredModels, noMatches} = filterModels(models, hasSearch ? query : '');
  const longEffortList = efforts.length > 4 || efforts.some(item => item.label.length > 7);

  function close() {
    setOpen(false);
    setQuery('');
  }
  function trigger(icon: 'model' | 'effort', label: string, value: string | null) {
    return value !== null && <Button label={`${label}: ${value}`} variant="ghost" size="sm"
      className="session-control-trigger mobile-model-trigger" aria-haspopup="dialog" aria-expanded={open}
      icon={<InputIcon name={icon} />} endContent={<InputIcon name="down" />} onClick={() => setOpen(true)}>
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
          {hasSearch && <TextInput
            label="Search models"
            isLabelHidden
            placeholder="Search models"
            size="md"
            value={query}
            onChange={setQuery}
            autoComplete="off"
            hasSpellCheck={false}
          />}
          {noMatches && <Text role="status" color="secondary">
            No matching models
          </Text>}
          {filteredModels.length > 0 && choiceList('Model', filteredModels, model, isDisabled, onModel, 'mobile-model-list')}
        </ChoiceSection>}
        {efforts.length > 0 && <ChoiceSection title="Reasoning effort">
          {longEffortList ? choiceList('Reasoning effort', efforts, effort, isEffortDisabled, onEffort) :
            <SegmentedControl
              label="Reasoning effort"
              size="md"
              layout="fill"
              value={effort}
              isDisabled={isEffortDisabled}
              onChange={onEffort}
            >
              {efforts.map(item => <SegmentedControlItem key={item.value} value={item.value} label={item.label} />)}
            </SegmentedControl>}
          {effortNote && <Text type="supporting">{effortNote}</Text>}
        </ChoiceSection>}
        <Button
          label="Done"
          variant="primary"
          size="lg"
          width="100%"
          onClick={close}
        />
      </VStack>
    </BottomSheet>
  </>;
}
