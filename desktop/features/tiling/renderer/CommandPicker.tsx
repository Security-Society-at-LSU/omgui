import {createContext, useCallback, useContext, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode, type SVGProps} from 'react';
import {PopupSettings} from '../../../ui/TileDialog';
import {Button, HStack, Icon, Text, TextInput, VStack, type ButtonProps} from '@astryxdesign/core';
import {tileCategories, type TileCategory} from './catalog';

const MenuQuery = createContext<string[] | undefined>(undefined);

export function TileGroups<T>({items, category, render, flat}: {
  items: readonly T[];
  category: (item: T) => TileCategory;
  render: (item: T) => ReactNode;
  flat: boolean;
}) {
  const [expanded, setExpanded] = useState<Partial<Record<TileCategory, boolean>>>({});
  const terms = useContext(MenuQuery);
  if (flat || terms?.length) return <>{items.map(render)}</>;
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

function matches(terms: string[], label: string, description = '') {
  const text = `${label} ${description}`.toLocaleLowerCase();
  return terms.every(term => text.includes(term));
}

export function PickerItem({label, description, icon, disabled, switchTo, run, onDismiss}:
  Pick<PickerAction, 'label' | 'description' | 'switchTo' | 'run'> & {
    icon?: ButtonProps['icon']; disabled?: boolean; onDismiss?: () => void;
  }) {
  const menu = useContext(MenuQuery);
  if (menu?.length && !matches(menu, label, description)) return null;
  const activate = (action: () => void) => () => {
    onDismiss?.();
    action();
  };
  const button = <Button className={menu ? 'tile-menu-item' : 'workbench-command-choice'} size="sm" variant="ghost" width="100%"
    label={label} aria-description={description} icon={icon} isDisabled={disabled} onClick={activate(run)} />;
  if (menu && !switchTo) return button;
  const title = `Switch to ${switchTo?.title}`;
  return <HStack vAlign="center" hAlign={menu ? undefined : 'between'} width={menu ? '100%' : undefined} gap={menu ? 1 : 2}>
    {button}
    {switchTo ? <button type="button" className="tile-icon" aria-label={title} title={title} onClick={activate(switchTo.run)}>
      <Icon icon={SwitchIcon} size="sm" aria-hidden="true" />
    </button> : description && <Text type="supporting" className="workbench-command-detail">{description}</Text>}
  </HStack>;
}

function usePickerSearch(title?: string, requireQuery = true) {
  const [query, setQuery] = useState('');
  const search = useRef<HTMLInputElement>(null);
  const {local} = useContext(PopupSettings);
  const menu = title === undefined;
  const normalized = query.trim().toLocaleLowerCase();
  const terms = normalized.split(/\s+/).filter(Boolean);
  const focus = useCallback(() => search.current?.focus({preventScroll: true}), []);

  function onKeyDown(event: KeyboardEvent<HTMLElement>) {
    if (event.defaultPrevented || event.nativeEvent.isComposing || event.ctrlKey || event.metaKey || event.altKey) return;
    if (menu && event.key === 'Escape' && query) {
      event.preventDefault();
      setQuery('');
      search.current?.focus();
      return;
    }
    if (!['ArrowDown', 'ArrowUp', 'Enter'].includes(event.key)) return;
    const fromSearch = event.target === search.current;
    if (event.key === 'Enter' && (!fromSearch || (requireQuery && !terms.length))) return;
    const selector = menu ? '.tile-menu-item:enabled' : '.workbench-command-results button';
    const buttons = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>(selector))
      .filter(button => !menu || button.getClientRects().length);
    const index = buttons.findIndex(button => button === event.target);
    if (!menu && ((!fromSearch && index < 0) || !buttons.length)) return;
    event.preventDefault();
    if (event.key === 'Enter') buttons[0]?.click();
    else {
      const next = event.key === 'ArrowDown' ? index + 1 : index < 0 ? buttons.length - 1 : index - 1;
      (buttons[next] ?? search.current)?.focus();
    }
  }

  const field = <TextInput ref={search} label={menu ? 'Search menu' : `Search ${title.toLocaleLowerCase()}`}
    hasAutoFocus={!menu && !local} size={menu ? 'sm' : undefined} isLabelHidden startIcon="search" hasClear
    placeholder={menu ? 'Search menu…' : title === 'Tile catalog' ? 'Search tiles…' : 'Search commands, settings and tiles…'}
    autoComplete="off" hasSpellCheck={false} width="100%" value={query} onChange={setQuery} />;
  return {field, terms, normalized, focus, onKeyDown};
}

export function MenuContents({filter, children}: {filter?: ReactNode; children: ReactNode}) {
  const {field, terms, focus, onKeyDown} = usePickerSearch();
  useLayoutEffect(focus, [focus]);
  return <VStack gap={0} className="tile-menu-content" onKeyDown={onKeyDown} data-filtering={terms.length || undefined}>
    <HStack className="tile-menu-search" vAlign="center" gap={2} padding={1} wrap="wrap">
      <VStack style={{flex: '1 1 15ch', minWidth: 0}}>{field}</VStack>
      {filter && <VStack style={{flexShrink: 0}}>{filter}</VStack>}
    </HStack>
    <MenuQuery.Provider value={terms}>{children}</MenuQuery.Provider>
    {terms.length > 0 && <Text className="tile-menu-empty" role="status" color="secondary">No matches</Text>}
  </VStack>;
}

export function CommandPicker({title, actions, filter, onDismiss}: {
  filter?: ReactNode;
  title: string;
  actions: readonly PickerAction[];
  onDismiss: () => void;
}) {
  const {field, terms, normalized, focus, onKeyDown} = usePickerSearch(title, !!filter);
  useEffect(focus, [focus]);
  const filtered = terms.length ? actions.filter(action => matches(terms, action.label, action.description))
    .sort((a, b) => rank(a) - rank(b)) : actions;

  function rank(action: PickerAction) {
    const label = action.label.toLocaleLowerCase();
    if (label === normalized) return 0;
    if (action.tileTitle?.toLocaleLowerCase() === normalized) return 1;
    if (label.startsWith(normalized)) return 2;
    return terms.every(term => label.includes(term)) ? 3 : 4;
  }

  const row = (action: PickerAction) => <PickerItem key={action.id} {...action} onDismiss={onDismiss} />;

  return <VStack gap={2} padding={3} onKeyDown={onKeyDown}>
    <HStack vAlign="center" hAlign="between" gap={2}>
      <Text as="h2">{title}</Text>
      <Button label="Close" size="sm" variant="ghost" onClick={onDismiss} />
    </HStack>
    {field}
    {filter}
    <VStack className="workbench-command-results" gap={0} data-filtering={terms.length || undefined}>
      <TileGroups items={filtered} flat={!filter || !!terms.length} category={action => action.category ?? 'Manage'} render={row} />
      {!filtered.length && <Text role="status" color="secondary">{terms.length ? 'No matches' : 'No actions available'}</Text>}
    </VStack>
  </VStack>;
}
