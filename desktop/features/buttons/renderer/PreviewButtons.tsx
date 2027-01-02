import {useEffect, useRef} from 'react';
import {Button, HStack} from '@astryxdesign/core';
import {
  BAR_PLACE_LABELS, idsInPlace, moveInPlace,
  type ProfileControls, type ProfilePlace,
} from '../../profiles/shared/api';
import {ButtonIcon, hasButtonIcon} from './icons';

const MIME = 'application/x-omgui-button';

export function PreviewButtons({place, controls, selected, onSelect, onChange, onAdd, isDisabled = false}: {
  place: ProfilePlace;
  controls: ProfileControls;
  selected: string | null;
  onSelect: (id: string) => void;
  onChange: (controls: ProfileControls) => void;
  onAdd: () => void;
  isDisabled?: boolean;
}) {
  const dragged = useRef<string | null>(null);
  const nodes = useRef(new Map<string, HTMLButtonElement | null>());
  const pendingFocus = useRef<string | null>(null);
  const ids = idsInPlace(controls.bars, place);
  const byId = new Map(controls.buttons.map(button => [button.id, button]));
  const buttons = ids.flatMap(id => {
    const button = byId.get(id);
    return button ? [button] : [];
  });

  useEffect(() => {
    const id = pendingFocus.current;
    if (id === null) return;
    pendingFocus.current = null;
    nodes.current.get(id)?.focus();
  });

  const select = (id: string) => {
    pendingFocus.current = id;
    onSelect(id);
  };

  const move = (id: string, to: number) => {
    if (isDisabled) return;
    const from = ids.indexOf(id);
    const target = Math.min(ids.length - 1, Math.max(0, to));
    if (from < 0 || target === from) return;
    pendingFocus.current = id;
    onChange(moveInPlace(controls, id, place, target));
    onSelect(id);
  };

  return (
      <HStack gap={1} vAlign="center" wrap="wrap" role="group" aria-label={`${BAR_PLACE_LABELS[place]} buttons`}>
        {buttons.map(button => {
          const icon = hasButtonIcon(button.icon) ? <ButtonIcon name={button.icon} /> : undefined;
          const index = ids.indexOf(button.id);
          const isSelected = selected === button.id;
          return (
            <HStack key={button.id} gap={0.5} vAlign="center"
              onDragOver={event => {
                if (isDisabled || dragged.current === null || dragged.current === button.id) return;
                event.preventDefault();
                event.dataTransfer.dropEffect = 'move';
              }}
              onDrop={event => {
                if (isDisabled) return;
                const id = dragged.current ?? event.dataTransfer.getData(MIME);
                dragged.current = null;
                if (!id || id === button.id) return;
                event.preventDefault();
                move(id, index);
              }}>
              <Button ref={element => { nodes.current.set(button.id, element); }} label={button.label} size="sm"
                variant={isSelected ? 'secondary' : 'ghost'}
                aria-pressed={isSelected}
                tooltip={button.legacy !== null ? 'Legacy button. Select it to recreate it as actions.' : button.tooltip || button.label}
                isIconOnly={button.iconOnly && icon !== undefined} icon={icon}
                draggable={!isDisabled}
                onDragStart={event => {
                  dragged.current = button.id;
                  event.dataTransfer.effectAllowed = 'move';
                  event.dataTransfer.setData(MIME, button.id);
                }}
                onDragEnd={() => { dragged.current = null; }}
                onClick={() => select(button.id)}
                onKeyDown={event => {
                  if (event.altKey && (event.key === 'ArrowLeft' || event.key === 'ArrowRight')) {
                    event.preventDefault();
                    move(button.id, index + (event.key === 'ArrowLeft' ? -1 : 1));
                    return;
                  }
                  if (event.key === 'Enter' || event.key === ' ') {
                    event.preventDefault();
                    select(button.id);
                  }
                }} />
            </HStack>
          );
        })}
        <Button label={`Add button to ${BAR_PLACE_LABELS[place].toLowerCase()}`} icon={<ButtonIcon name="plus" />}
          size="sm" variant="ghost" isDisabled={isDisabled} onClick={onAdd} />
      </HStack>
  );
}
