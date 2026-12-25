import {useCallback, useRef, useState} from 'react';
import {useDomainResource} from '../../../ui/useDomainResource';
import {DropdownMenuCheckboxItem, DropdownMenuDivider, DropdownMenuItem, DropdownMenuSubMenu} from '@astryxdesign/core/DropdownMenu';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {ArrowUpRight, Plug, Puzzle, UserRoundPlus} from 'lucide-react';
import {PLUGIN_HARNESSES, type PluginRow} from '../shared/api';
import {client} from './client';
import {detailKey, hit} from './toolsModel';
import {usePluginPreview} from './usePluginPreview';

export function PluginMenu({harness, project, onAccounts, onManage}: {
  harness?: string | null;
  project: string;
  onAccounts: () => void;
  onManage: () => void;
}) {
  const source = PLUGIN_HARNESSES.find(id => id === (harness === 'claude-code' ? 'claude' : harness));
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [busy, setBusy] = useState(false);
  const results = useRef<HTMLElement>(null);
  const read = useCallback(() => open && source ? client().toolsPlugins(source, project, false) : undefined, [open, source, project]);
  const listing = useDomainResource(read);
  const actions = usePluginPreview(project, listing.reload);
  const {outcome, error} = actions.state;
  const notice = outcome?.ok ? outcome.reload : outcome?.summary;
  const rows = listing.error ? [] : listing.value?.rows.filter(row => row.installed !== 'no');
  const warning = listing.error ? 'Could not load plugins.'
    : listing.value?.notices.length && !busy ? 'Some plugins could not be loaded.' : undefined;
  const message = [error ?? notice, warning].filter(Boolean).join(' ');

  async function toggle(row: PluginRow, kind: 'enable' | 'disable') {
    if (!source || busy) return;
    setBusy(true);
    await actions.toggle(source, row, kind);
    setBusy(false);
  }

  const filter = query.trim();
  const matches = rows?.filter(row => hit(filter, row.name, row.id, row.publisher));
  const empty = !source ? 'Plugins unavailable' : !rows ? 'Loading…' : filter ? 'No matches' : 'No plugins installed';
  return <DropdownMenuSubMenu label="Plugins" icon={Plug} menuWidth="min(20rem, 92vw)" onOpenChange={next => {
    setOpen(next);
    if (!next) {
      actions.onCancel();
      setQuery('');
    }
  }} header={<TextInput size="sm" label="Search plugins" isLabelHidden placeholder="Search plugins" startIcon="search"
    value={query} onChange={setQuery} autoComplete="off" hasSpellCheck={false} onKeyDown={event => {
      if (event.nativeEvent.isComposing || !['ArrowDown', 'ArrowUp'].includes(event.key)) return;
      const options = results.current?.querySelectorAll<HTMLElement>('[role="menuitemcheckbox"]');
      if (!options?.length) return;
      event.preventDefault();
      event.stopPropagation();
      options[event.key === 'ArrowDown' ? 0 : options.length - 1].focus();
    }} />}>
    <VStack gap={0} ref={results} className="composer-plugin-list">
      {source && matches?.map(row => {
        const key = detailKey(source, row);
        const action = row.capabilities.find(item => item.mode === 'native' && ['enable', 'disable'].includes(item.kind))?.kind;
        const label = <Text type="inherit" maxLines={1}>{row.name}
          {row.scope && rows?.some(other => other !== row && other.name === row.name) && ' · ' + row.scope}
        </Text>;
        if (action !== 'enable' && action !== 'disable') return <DropdownMenuItem key={key} label={label} icon={Puzzle}
          isDisabled endContent={<Text type="supporting">{row.installed}</Text>} />;
        return <DropdownMenuCheckboxItem key={key} label={label} icon={Puzzle} isDisabled={busy}
          value={action === 'disable'} onChange={() => void toggle(row, action)}
          endContent={<HStack aria-hidden className="plugin-switch" />} />;
      })}
      {!matches?.length && !message && <DropdownMenuItem label={empty} isDisabled />}
      {message && <Text type="supporting" role="status">{message}</Text>}
    </VStack>
    <DropdownMenuDivider />
    <DropdownMenuItem icon={UserRoundPlus} label="Accounts" onClick={onAccounts} />
    <DropdownMenuItem icon={ArrowUpRight} label="Manage plugins" onClick={onManage} />
  </DropdownMenuSubMenu>;
}
