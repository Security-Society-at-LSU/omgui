import {useLayoutEffect, useRef, useState, type KeyboardEvent, type RefObject} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';

export type PickerAction = {
  id: string;
  label: string;
  description?: string;
  tileTitle?: string;
  run: () => void;
};

export function CommandPicker({title, actions, dialog, onDismiss}: {
  title: string;
  actions: readonly PickerAction[];
  dialog: RefObject<HTMLElement | null>;
  onDismiss: () => void;
}) {
  const commands = title === 'Command palette';
  const [query, setQuery] = useState('');
  const search = useRef<HTMLInputElement>(null);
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

  useLayoutEffect(() => {
    const element = dialog.current!;
    if (commands) {
      const doc = element.ownerDocument;
      const trigger = doc.activeElement?.closest<HTMLElement>('.command-trigger') ??
        [...doc.querySelectorAll<HTMLElement>('.command-trigger')].find(node => node.getClientRects().length);
      element.toggleAttribute('data-anchored', Boolean(trigger));
      const show = element.showPopover as (options?: {source: HTMLElement}) => void;
      show.call(element, trigger ? {source: trigger} : undefined);
    } else (element as HTMLDialogElement).showModal();
    search.current?.focus({preventScroll: true});
    return () => {
      if (element.matches(':popover-open')) element.hidePopover();
      else if (element.hasAttribute('open')) (element as HTMLDialogElement).close();
    };
  }, [dialog, commands]);

  function dismiss() {
    if (commands) dialog.current?.hidePopover();
    else (dialog.current as HTMLDialogElement | null)?.close();
    onDismiss();
  }

  function activate(action: PickerAction) {
    dismiss();
    action.run();
  }

  function onKeyDown(event: KeyboardEvent<HTMLElement>) {
    if (event.defaultPrevented || event.nativeEvent.isComposing || event.ctrlKey || event.metaKey || event.altKey) return;
    const fromSearch = event.target === search.current;
    if (event.key === 'Enter' && fromSearch && filtered[0]) {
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

  const body = <VStack gap={commands ? 1 : 2}>
      {!commands && <HStack vAlign="center" hAlign="between" gap={2}>
        <Text as="h2">{title}</Text>
        <Button label="Close" size="sm" variant="ghost" onClick={dismiss} />
      </HStack>}
      <TextInput size={commands ? 'sm' : undefined} ref={search} label={`Search ${title.toLocaleLowerCase()}`} isLabelHidden startIcon="search" hasClear placeholder={title === 'Tile catalog' ? 'Search tiles…' : 'Search commands…'}
        autoComplete="off" hasSpellCheck={false} value={query} onChange={setQuery} width="100%" />
      <VStack className="workbench-command-results" gap={0} data-filtering={terms.length || undefined}>
        {filtered.map(action => <HStack key={action.id} vAlign="center" hAlign="between" gap={2}>
          <Button className="workbench-command-choice" size="sm" variant="ghost" width="100%"
            label={action.label} onClick={() => activate(action)} />
          {action.description && <Text type="supporting" color="secondary" className="workbench-command-detail">{action.description}</Text>}
        </HStack>)}
        {!filtered.length && <Text role="status" color="secondary">{query.trim() ? 'No matches' : 'No actions available'}</Text>}
      </VStack>
    </VStack>;
  if (commands) return <section ref={dialog} className="workbench-command-picker" popover="auto"
    aria-label={title} role="dialog" onKeyDown={onKeyDown}
    onToggle={event => { if (event.newState === 'closed') onDismiss(); }}>
    {body}
  </section>;
  return <dialog ref={element => { dialog.current = element; }} className="workbench-command-picker"
    aria-label={title} onKeyDown={onKeyDown} onCancel={event => { event.preventDefault(); dismiss(); }}>
    {body}
  </dialog>;
}
