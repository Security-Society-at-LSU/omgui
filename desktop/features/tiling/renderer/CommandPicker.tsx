import {useContext, useEffect, useRef, useState, type KeyboardEvent, type MouseEventHandler, type ReactNode, type SVGProps} from 'react';
import {PopupSettings} from '../../../ui/TileDialog';
import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {tileCategories, type TileCategory} from './catalog';

export function TileGroups<T>({items, category, render, filtering}: {
  items: readonly T[];
  category: (item: T) => TileCategory;
  render: (item: T) => ReactNode;
  filtering: boolean;
}) {
  const [expanded, setExpanded] = useState<Partial<Record<TileCategory, boolean>>>({});
  if (filtering) return <>{items.map(render)}</>;
  return <>{tileCategories.map(name => {
    const group = items.filter(item => category(item) === name);
    if (!group.length) return null;
    const open = !!expanded[name];
    return <VStack key={name} gap={0}>
      <Button className="tile-menu-item tile-category" variant="ghost" size="sm" width="100%"
        label={name} aria-expanded={open} endContent={<Icon icon={open ? 'chevronDown' : 'chevronRight'} size="sm" />}
        onClick={() => setExpanded(current => ({...current, [name]: !current[name]}))} />
      {open && <VStack gap={0} paddingInlineStart={2} role="group" aria-label={name}>{group.map(render)}</VStack>}
    </VStack>;
  })}</>;
}

export type PickerAction = {
  category?: TileCategory;
  id: string;
  label: string;
  description?: string;
  tileTitle?: string;
  switchTo?: {title: string; run: () => void};
  run: (host?: HTMLElement | null) => void;
};

function SwitchIcon(props: SVGProps<SVGSVGElement>) {
  return <svg {...props} viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth={1.5}
    strokeLinecap="round" strokeLinejoin="round"><path d="M2 8h9M7 4l4 4-4 4M14 3v10" /></svg>;
}

export function SwitchTileButton({title, onClick}: {title: string; onClick: MouseEventHandler<HTMLButtonElement>}) {
  const label = `Switch to ${title}`;
  return <button type="button" className="tile-icon" aria-label={label} title={label} onClick={onClick}>
    <Icon icon={SwitchIcon} size="sm" aria-hidden="true" />
  </button>;
}

export function CommandPicker({title, actions, filter, onDismiss}: {
  filter?: ReactNode;
  title: string;
  actions: readonly PickerAction[];
  onDismiss: () => void;
}) {
  const [query, setQuery] = useState('');
  const search = useRef<HTMLInputElement>(null);
  const {local} = useContext(PopupSettings);
  const normalized = query.trim().toLocaleLowerCase();
  const terms = normalized.split(/\s+/).filter(Boolean);
  const filtered = terms.length ? actions.filter(({label, description}) => {
    const text = `${label} ${description ?? ''}`.toLocaleLowerCase();
    return terms.every(term => text.includes(term));
  }).sort((a, b) => rank(a) - rank(b)) : actions;

  function rank(action: PickerAction) {
    const label = action.label.toLocaleLowerCase();
    if (label === normalized) return 0;
    if (action.tileTitle?.toLocaleLowerCase() === normalized) return 1;
    if (label.startsWith(normalized)) return 2;
    return terms.every(term => label.includes(term)) ? 3 : 4;
  }

  useEffect(() => { search.current?.focus({preventScroll: true}); }, []);

  function activate(action: PickerAction) {
    onDismiss();
    action.run();
  }

  function onKeyDown(event: KeyboardEvent<HTMLElement>) {
    if (event.defaultPrevented || event.nativeEvent.isComposing || event.ctrlKey || event.metaKey || event.altKey) return;
    const fromSearch = event.target === search.current;
    if (event.key === 'Enter' && fromSearch && filtered[0] && (!filter || terms.length)) {
      event.preventDefault();
      activate(filtered[0]);
    } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      const choices = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>('.workbench-command-results button'));
      const index = choices.findIndex(button => button === event.target);
      if ((!fromSearch && index === -1) || !choices.length) return;
      event.preventDefault();
      const next = event.key === 'ArrowDown' ? index + 1 : (fromSearch ? choices.length - 1 : index - 1);
      (choices[next] ?? search.current)?.focus();
    }
  }

  const row = (action: PickerAction) => <HStack key={action.id} vAlign="center" hAlign="between" gap={2}>
    <Button className="workbench-command-choice" size="sm" variant="ghost" width="100%"
      label={action.label} aria-description={action.description} onClick={() => activate(action)} />
    {action.switchTo ? <SwitchTileButton title={action.switchTo.title}
      onClick={() => { onDismiss(); action.switchTo!.run(); }} /> : action.description &&
      <Text type="supporting" color="secondary" className="workbench-command-detail">{action.description}</Text>}
  </HStack>;

  return <VStack gap={2} padding={3} onKeyDown={onKeyDown}>
    <HStack vAlign="center" hAlign="between" gap={2}>
      <Text as="h2">{title}</Text>
      <Button label="Close" size="sm" variant="ghost" onClick={onDismiss} />
    </HStack>
    <TextInput ref={search} hasAutoFocus={!local} label={`Search ${title.toLocaleLowerCase()}`} isLabelHidden startIcon="search" hasClear placeholder={title === 'Tile catalog' ? 'Search tiles…' : 'Search commands, settings and tiles…'}
      autoComplete="off" hasSpellCheck={false} value={query} onChange={setQuery} width="100%" />
    {filter}
    <VStack className="workbench-command-results" gap={0} data-filtering={terms.length || undefined}>
      {filter
        ? <TileGroups items={filtered} filtering={!!terms.length} category={action => action.category ?? 'Manage'} render={row} />
        : filtered.map(row)}
      {!filtered.length && <Text role="status" color="secondary">{query.trim() ? 'No matches' : 'No actions available'}</Text>}
    </VStack>
  </VStack>;
}
