import {useEffect, useRef, useState} from 'react';
import {DropdownMenuCheckboxItem, DropdownMenuDivider, DropdownMenuItem, DropdownMenuSubMenu} from '@astryxdesign/core/DropdownMenu';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {ArrowUpRight, Plug, Puzzle, UserRoundPlus} from 'lucide-react';
import {PLUGIN_HARNESSES, type PluginRow} from '../shared/api';
import {client} from './client';
import {actionFor, detailKey} from './toolsModel';

export function PluginMenu({harness, project, onAccounts, onManage}: {
  harness?: string | null;
  project: string;
  onAccounts: () => void;
  onManage: () => void;
}) {
  const source = PLUGIN_HARNESSES.find(id => id === (harness === 'claude-code' ? 'claude' : harness));
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [rows, setRows] = useState<PluginRow[]>();
  const [notice, setNotice] = useState<string>();
  const [revision, setRevision] = useState(0);
  const [busy, setBusy] = useState(false);
  const results = useRef<HTMLElement>(null);
  const generation = useRef(0);

  useEffect(() => {
    if (!open || !source) return;
    let stale = false;
    void client().toolsPlugins(source, project, false).then(listing => {
      if (stale) return;
      setRows(listing.rows.filter(row => row.installed !== 'no'));
      if (listing.notices.length) setNotice('Some plugins could not be loaded.');
    }, () => {
      if (stale) return;
      setRows([]);
      setNotice('Could not load plugins.');
    });
    return () => { stale = true; };
  }, [open, source, project, revision]);

  useEffect(() => () => { generation.current++; }, []);

  async function toggle(row: PluginRow, kind: 'enable' | 'disable') {
    if (!source || busy) return;
    const current = generation.current;
    setBusy(true);
    setNotice(undefined);
    let pending: number | undefined;
    try {
      const preview = await client().toolsPluginPreview(project, actionFor(source, row, kind));
      pending = preview.id;
      if (current !== generation.current) return;
      const outcome = await client().toolsPluginRun(pending);
      pending = undefined;
      if (outcome && current === generation.current) {
        setNotice(outcome.ok ? outcome.reload ?? undefined : outcome.summary);
        setRevision(value => value + 1);
      }
    } catch {
      if (current === generation.current) setNotice('Could not update ' + row.name + '.');
    } finally {
      if (pending !== undefined) void client().toolsPluginCancel(pending).catch(() => {});
      setBusy(false);
    }
  }

  const filter = query.trim().toLowerCase();
  const matches = rows?.filter(row => [row.name, row.id, row.publisher].some(value => value?.toLowerCase().includes(filter)));
  const empty = !source ? 'Plugins unavailable' : !rows ? 'Loading…' : filter ? 'No matches' : 'No plugins installed';
  return <DropdownMenuSubMenu label="Plugins" icon={Plug} menuWidth="min(20rem, 92vw)" onOpenChange={next => {
    setOpen(next);
    if (!next) {
      generation.current++;
      setQuery('');
      setRows(undefined);
      setNotice(undefined);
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
          isDisabled endContent={<Text type="supporting" color="secondary">{row.installed}</Text>} />;
        return <DropdownMenuCheckboxItem key={key} label={label} icon={Puzzle} isDisabled={busy}
          value={action === 'disable'} onChange={() => void toggle(row, action)}
          endContent={<HStack aria-hidden className="plugin-switch" />} />;
      })}
      {!matches?.length && !notice && <DropdownMenuItem label={empty} isDisabled />}
      {notice && <Text type="supporting" role="status">{notice}</Text>}
    </VStack>
    <DropdownMenuDivider />
    <DropdownMenuItem icon={UserRoundPlus} label="Accounts" onClick={onAccounts} />
    <DropdownMenuItem icon={ArrowUpRight} label="Manage plugins" onClick={onManage} />
  </DropdownMenuSubMenu>;
}
