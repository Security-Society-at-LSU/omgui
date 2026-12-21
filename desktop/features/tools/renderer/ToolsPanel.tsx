import {TileTabs} from '../../../ui/TileTabs';
import {useDomainResource} from '../../../ui/useDomainResource';
import {client} from './client';
import {usePluginPreview} from './usePluginPreview';
import type {ToolsPanelProps} from './api';
import {Fragment, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode} from 'react';
import {Button, type ButtonProps} from '@astryxdesign/core/Button';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {SegmentedControl, SegmentedControlItem} from '@astryxdesign/core/SegmentedControl';
import {Stack} from '@astryxdesign/core/Stack';
import {Switch} from '@astryxdesign/core/Switch';
import {Heading, Text, type TextProps} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {
  PLUGIN_HARNESSES, type Capability, type FormResult, type HostForm, type HostLimits,
  type HostPrompt, type ImportResult, type ImportRow, type PluginActionKind,
  type PluginDetails, type PluginHarness, type PluginListing,
  type PluginRow, type ProviderStatus, type RemoteHostRow, type SandboxRunDetail, type SandboxSettings,
  type SandboxSnapshot, type ServerAction, type ServerForm, type ServerRow, type ToolId, type ToolRow,
  type ToolsSnapshot,
} from '../shared/api';
import {TOOLS_REFRESH_MS} from '../shared/tools';
import {
  CATALOG_PAGE, COLLAPSE_AT, COMPONENT_KINDS, NO_FILTERS, NO_OMP_MARKETPLACES, PREVIEW, addAllowedPath, actionFor,
  availabilityLabel, availabilityTone, choosesScope, detailKey, hit, hostSummary, hostTarget,
  installedLabel, narrowing, peerMatrix, pluginFacts, shownPlugins, sandboxEmptyText, sandboxRunSummary, serverStatus, serverToolState,
  shownGroups, shownServers, toolGroups, toolHarness, utc, type PluginFilters, type Tone, type ToolHarness, type ToolsSection,
} from './toolsModel';
import './tools.css';

const HARNESS_LABELS: Record<PluginHarness, string> = {codex: 'Codex', claude: 'Claude Code', omp: 'omp', antigravity: 'Antigravity', opencode: 'OpenCode'};
function toolHarnessLabel({id, label}: ToolHarness) {
  const plugin = PLUGIN_HARNESSES.find(name => name === (id === 'claude-code' ? 'claude' : id));
  return label ?? (plugin ? HARNESS_LABELS[plugin] : id === 'acp' ? 'ACP' : id);
}
const ACTION_LABELS: Record<PluginActionKind, string> = {
  addMarketplace: 'Add marketplace', install: 'Install', update: 'Update', remove: 'Remove', enable: 'Enable', disable: 'Disable',
};
const SECTIONS: [ToolsSection, string][] = [['builtin', 'Built in'], ['plugins', 'Plugins'], ['servers', 'MCP servers'], ['hosts', 'Remote hosts'], ['peers', 'Peers']];

const OMP_MARKETPLACE_NOTE = 'omp has no central plugin store. Add a marketplace you trust to browse its plugins.';
const PLUGIN_STATES: [PluginFilters['state'], string][] = [
  ['any', 'Any'], ['installed', 'Installed'], ['configured', 'Configured'], ['missing', 'Not installed'],
];

interface Load<T> {value?: T; error?: string}

function toneClass(tone: Tone): string { return `tools-tone-${tone}`; }

function ToolButton(props: ButtonProps) {
  return <Button size="sm" variant="ghost" {...props} />;
}

function Inline(props: TextProps) {
  return <Text as="span" type="inherit" color="inherit" {...props} />;
}

function Supporting({tone, className, children}: {tone?: Tone; className?: string; children: ReactNode}) {
  return <Text type="supporting" color={tone ? undefined : 'secondary'} className={tone ? toneClass(tone) : className}>
    {children}
  </Text>;
}

function Feedback({notice, error}: {notice?: string; error?: string}) {
  return <>
    {notice && <p role="status">{notice}</p>}
    <Alert>{error}</Alert>
  </>;
}

function Alert({children}: {children: string | null | undefined}) {
  if (!children) return null;
  return <p className="tools-error" role="alert">{children}</p>;
}

function Note({children}: {children: ReactNode}) {
  return <p className="tools-note">{children}</p>;
}

function Choice<T extends string | null>({label, value, options, onChange, ariaLabel}: {
  label: string; value: T; options: readonly (readonly [T, string])[]; onChange: (value: T) => void; ariaLabel?: string;
}) {
  return <label>{label}
    <select aria-label={ariaLabel} value={value ?? ''} onChange={event => {
      const selected = options[event.currentTarget.selectedIndex];
      if (selected) onChange(selected[0]);
    }}>
      {options.map(([id, name]) => <option key={id ?? ''} value={id ?? ''}>{name}</option>)}
    </select>
  </label>;
}

function Actions({children, wrap}: {children: ReactNode; wrap?: 'wrap'}) {
  return <Stack direction="horizontal" className="tools-actions" wrap={wrap}>{children}</Stack>;
}

function Toolbar({children}: {children: ReactNode}) {
  return <Stack direction="horizontal" className="tools-toolbar">{children}</Stack>;
}

function CardGrid({children}: {children: ReactNode}) {
  return <Stack className="tools-grid" style={{display: 'grid'}}>{children}</Stack>;
}

function Card({title, count, actions, children}: {title: string; count?: number; actions?: ReactNode; children: ReactNode}) {
  return <Stack as="section" className="tools-card" style={{display: 'grid'}}>
    <header className="tools-card-head">
      <Heading level={3}>{title}{count === undefined ? '' : ` · ${count}`}</Heading>
      {actions && <Actions>{actions}</Actions>}
    </header>
    {children}
  </Stack>;
}

function ProviderDetails({details}: {details: ProviderStatus[]}) {
  if (!details.length) return null;
  return <ul className="tools-details">{details.map(detail => <li key={`${detail.kind}:${detail.label}`}>
    <Inline className={toneClass(availabilityTone(detail.availability))}>{detail.label}</Inline>
    <Inline>{availabilityLabel(detail.availability)} · {detail.detail}</Inline>
  </li>)}</ul>;
}

type RefreshBatch = Map<string, Promise<[ToolsSnapshot, HostPrompt[]]>>;
const toolsViews = new Set<(batch: RefreshBatch) => Promise<void>>();

function watchTools(load: (quiet: boolean) => Promise<void>, initial = true) {
  let timer: number | undefined;
  let generation = 0;
  async function refresh(quiet: boolean) {
    const current = ++generation;
    window.clearTimeout(timer);
    if (document.hidden) return;
    await load(quiet);
    if (current === generation && !document.hidden) schedule();
  }
  const schedule = () => { timer = window.setTimeout(() => void refresh(true), TOOLS_REFRESH_MS); };
  const reload = () => void refresh(false);
  window.addEventListener('focus', reload);
  document.addEventListener('visibilitychange', reload);
  if (initial) reload();
  else schedule();
  return () => {
    generation++;
    window.clearTimeout(timer);
    window.removeEventListener('focus', reload);
    document.removeEventListener('visibilitychange', reload);
  };
}

function useOperation(setError: (value?: string) => void, setNotice: (value?: string) => void) {
  const pending = useRef(false);
  const [busy, setBusy] = useState(false);

  async function run(operation: () => Promise<void>) {
    if (pending.current) return;
    pending.current = true;
    setBusy(true);
    setError(undefined);
    setNotice(undefined);
    try {
      await operation();
    } catch (cause) {
      setError(String(cause));
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }
  return {busy, run};
}

function useToolChange() {
  const [error, setError] = useState<string>();
  const [notice, setNotice] = useState<string>();
  const {busy, run} = useOperation(setError, setNotice);

  function change(commit: () => Promise<void | 'unchanged'>) {
    return run(async () => {
      if (await commit() === 'unchanged' || !toolsViews.size) return;
      const batch: RefreshBatch = new Map();
      await Promise.all(Array.from(toolsViews, refresh => refresh(batch)));
    });
  }
  return {busy, error, notice, setError, setNotice, run, change};
}

type ToolControls = {onToggle: (tools: ToolId[], enabled: boolean) => void; busy: boolean};

function ToolRows({tools, server, onToggle, busy}: ToolControls & {tools: ToolRow[]; server?: string}) {
  const [all, setAll] = useState(false);
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const shown = all || tools.length <= COLLAPSE_AT ? tools : tools.slice(0, PREVIEW);
  return <>
    {server !== undefined && !tools.length && <Note>This server declares no tools.</Note>}
    {shown.map(tool => <Stack className="tools-row" key={tool.name} style={{display: 'grid'}}>
      <CheckboxInput label={tool.name} size="sm" value={tool.enabled} isDisabled={busy}
        onChange={enabled => onToggle([{server: server ?? '', tool: tool.name}], enabled)} />
      <Supporting className="tools-row-copy">{tool.description}</Supporting>
      {server === undefined && tool.details.length > 0 && <ToolButton label={expanded[tool.name] ? 'Hide status' : 'Status'}
        onClick={() => setExpanded(current => ({...current, [tool.name]: !current[tool.name]}))} />}
      {server === undefined && expanded[tool.name] && <ProviderDetails details={tool.details} />}
    </Stack>)}
    {tools.length > COLLAPSE_AT && <ToolButton label={all ? 'Show fewer' : `Show all ${tools.length}`}
      onClick={() => setAll(!all)} />}
  </>;
}

let sandboxState: Load<SandboxSnapshot> = {};
let sandboxPending: Promise<void> | undefined;
const sandboxListeners = new Set<() => void>();
let stopSandbox: () => void;

function publishSandbox(next: Load<SandboxSnapshot>) {
  sandboxState = next;
  for (const notify of sandboxListeners) notify();
}

function subscribeSandbox(notify: () => void) {
  sandboxListeners.add(notify);
  if (sandboxListeners.size === 1) {
    stopSandbox = watchTools(() => fetchSandbox('poll').catch(() => {}), false);
  }
  return () => {
    sandboxListeners.delete(notify);
    if (!sandboxListeners.size) stopSandbox();
  };
}

function fetchSandbox(mode: 'poll' | 'reload' | 'recheck'): Promise<void> {
  if (sandboxPending) {
    if (mode === 'poll') return sandboxPending;
    return sandboxPending.catch(() => undefined).then(() => fetchSandbox(mode));
  }
  sandboxPending = client().sandboxSnapshot(mode === 'recheck').then(value => publishSandbox({value}), cause => {
    publishSandbox({...sandboxState, error: String(cause)});
    throw cause;
  }).finally(() => { sandboxPending = undefined; });
  return sandboxPending;
}

function useSandbox(detached: boolean): Load<SandboxSnapshot> {
  const snapshot = useSyncExternalStore(subscribeSandbox, () => sandboxState);
  const first = useRef(true);
  useEffect(() => {
    const initial = first.current;
    first.current = false;
    if (initial && (sandboxState.value || sandboxState.error)) return;
    void fetchSandbox('poll').catch(() => {});
  }, [detached]);
  return snapshot;
}

function RunDetailCard({detail, applying, onApply}: {detail: SandboxRunDetail; applying: boolean; onApply: () => void}) {
  return <>
    <strong>{detail.label} · {detail.state}{detail.isolated ? ' · isolated checkout' : ''}</strong>
    <Inline>{detail.task}</Inline>
    <Inline className="tools-mono">{detail.workspace}</Inline>
    <Alert>{detail.error}</Alert>
    {detail.finalMessage && <Supporting>{detail.finalMessage}</Supporting>}
    {detail.files.length > 0 && <ul className="tools-details">{detail.files.map(file => <li key={file.path}>
      <Inline className="tools-mono">{file.path}</Inline>
      <Inline>{file.binary ? 'binary' : `+${file.added} −${file.removed}`}</Inline>
    </li>)}</ul>}
    {detail.filesTotal > detail.files.length && <Note>…and {detail.filesTotal - detail.files.length} more files.</Note>}
    {detail.patch && <pre className="tools-code">{detail.patch}</pre>}
    {detail.patchTruncated && <Note>The patch shown is trimmed; applying uses the full retained patch.</Note>}
    {detail.pending
      ? <Actions><ToolButton variant="primary" label={applying ? 'Applying…' : 'Apply patch'}
          isDisabled={applying} onClick={onApply} /></Actions>
      : detail.applied ? <Note>This patch was applied to the workspace.</Note> : null}
  </>;
}

const GUEST_FIELDS = [
  ['firecrackerKernel', 'Firecracker kernel'],
  ['firecrackerRootfs', 'Firecracker root filesystem'],
  ['vmDisk', 'QEMU guest disk'],
  ['vmKernel', 'QEMU guest kernel (optional)'],
] as const;

export function SandboxPanel({detached = false}: {detached?: boolean}) {
  const snapshot = useSandbox(detached);
  const [edit, setEdit] = useState<Pick<SandboxSnapshot, 'settings' | 'revision'>>();
  const proposal = edit ?? snapshot.value;
  const draft = proposal?.settings;
  const [host, setHost] = useState('');
  const [pathError, setPathError] = useState<string>();
  const {busy, notice, error, setNotice, setError, run} = useToolChange();
  const [selected, setSelected] = useState<number>();
  const {busy: applying, run: apply} = useOperation(setError, setNotice);

  function update(fields: Partial<SandboxSettings>) {
    if (proposal) setEdit({revision: proposal.revision, settings: {...proposal.settings, ...fields}});
  }

  const detailRevision = useRef(0);
  const selectedRun = snapshot.value?.runs.find(item => item.run === selected);
  const readDetail = useCallback(() => selected === undefined ? undefined : client().sandboxRunDetail(selected),
    [selected, selectedRun?.state, selectedRun?.applied, selectedRun?.pending]);
  const detail = useDomainResource(readDetail);
  useEffect(() => {
    detailRevision.current++;
    if (selected !== undefined && snapshot.value && !selectedRun) setSelected(undefined);
  }, [readDetail, selected, !!snapshot.value, !!selectedRun]);

  function applySelected() {
    if (selected === undefined) return;
    const revision = detailRevision.current;
    void apply(async () => {
      const next = await client().sandboxRunApply(selected);
      if (next && revision === detailRevision.current) detail.setValue(next);
      setNotice(next ? 'Sandbox patch applied to the workspace.' : 'The sandbox patch was not applied.');
      await fetchSandbox('reload');
    });
  }

  function save() {
    if (!proposal) return;
    const {settings, revision} = proposal;
    void run(async () => {
      if (!await client().sandboxSave({...settings, dockerImage: settings.dockerImage.trim()}, revision)) {
        setNotice('Sandbox settings were not saved.');
        return;
      }
      setNotice('Sandbox settings saved.');
      await fetchSandbox('recheck');
      setEdit(undefined);
    });
  }

  function addHost() {
    if (!draft) return;
    const alias = host.trim();
    if (!alias || alias.length > 255 || /\s/u.test(alias) || alias.startsWith('-')) {
      return setPathError('The host must be one alias without spaces');
    }
    if (draft.sshHosts.includes(alias)) return setPathError('That host is already listed');
    setPathError(undefined);
    update({sshHosts: [...draft.sshHosts, alias]});
    setHost('');
  }

  if (!draft) return <Card title="Sandbox">{snapshot.error ? <Alert>{snapshot.error}</Alert> : <Note>Checking which sandboxes this machine can run…</Note>}</Card>;
  return <Card title="Sandbox" actions={
    <ToolButton variant="secondary" label="Check again" isDisabled={busy} onClick={() => void run(async () => {
      await fetchSandbox('recheck');
      setNotice('Sandbox status checked.');
    })} />
  }>
    <Alert>{snapshot.error}</Alert>
    <ul className="sandbox-providers" aria-label="Sandbox providers">{snapshot.value?.statuses.map(status => <li key={status.kind}>
      <Stack direction="horizontal" hAlign="between" vAlign="center" wrap="wrap" gap={1}>
        <strong>{status.label}</strong>
        <Text type="supporting" color="inherit" className={toneClass(availabilityTone(status.availability))}>{availabilityLabel(status.availability)}</Text>
      </Stack>
      <Supporting>{status.detail}</Supporting>
    </li>)}</ul>
    <Note>Provider checks do not boot guests or mount a checkout. Only local, top-level OMP sessions with Full access can use sandbox_task.</Note>
    <Note>
      Change isolation is a separate Git checkout, not OS containment.
      {snapshot.value?.isolationBackend === 'ovnfs'
        ? ' It tries ovnfs and stops without editing your original files if the mount fails. '
        : ' Install ovnfs on Linux or macOS to prefer a copy-on-write checkout. '}
      Direct workspace writes require isolation: false.
    </Note>
    <Inline className="tools-field-label">Runs</Inline>
    {snapshot.value?.runs.length
      ? <ul className="tools-list">{snapshot.value.runs.map(run => <li key={run.run}>
          <button type="button" className="tools-plugin-row" aria-pressed={selected === run.run}
            onClick={() => setSelected(run.run)}>
            <strong>{run.label}</strong>
            <Inline className="tools-tone-muted">{sandboxRunSummary(run)}</Inline>
            <Inline>{run.task}</Inline>
            <Inline className="tools-tone-muted">{run.isolated ? 'isolated checkout of' : 'direct writes in'} {run.workspace}</Inline>
          </button>
        </li>)}</ul>
      : <Note>{sandboxEmptyText(snapshot.value?.statuses ?? null)}</Note>}
    {selected !== undefined && <Stack className="tools-audit" style={{display: 'grid'}}>
      {detail.value
        ? <RunDetailCard detail={detail.value} applying={applying} onApply={applySelected} />
        : detail.error ? <Alert>{detail.error}</Alert> : <Note>Loading the run…</Note>}
    </Stack>}
    <ToolForm onSubmit={save}>
      <Heading level={4}>Provider settings</Heading>
      <Note>Changes apply across the app. Start or reconnect your session after saving.</Note>
      <FormField label="Docker image" value={draft.dockerImage} isDisabled={busy} placeholder={snapshot.value?.defaultImage ?? 'image'}
        onChange={dockerImage => update({dockerImage})} />
      <Switch label="Give the container network access" value={draft.dockerNetwork} isDisabled={busy}
        onChange={dockerNetwork => update({dockerNetwork})} />
      <Note>Docker needs a local Linux daemon, a compatible image already on the machine, and the sandbox stub.</Note>
      <Inline className="tools-field-label">Virtual machines</Inline>
      <Note>Use trusted guest files and absolute paths. The Linux guest must run the sandbox stub on its first serial port. Firecracker requires KVM; desktop virtual machines run without network access.</Note>
      {GUEST_FIELDS.map(([key, label]) => <TextInput key={key} htmlName={key} label={label} width="100%"
        value={draft[key]} isDisabled={busy} autoComplete="off"
        onChange={value => update({[key]: value})} />)}
      <Inline className="tools-field-label">Saved SSH hosts</Inline>
      <Note>These aliases are saved in your configuration. Desktop sessions cannot run sandbox workers over SSH.</Note>
      {draft.sshHosts.length === 0 ? <Note>No SSH hosts saved for sandbox runs.</Note> : <ul className="tools-chips">{draft.sshHosts.map(alias =>
        <li key={alias}><Inline>{alias}</Inline><ToolButton label="Remove" aria-label={`Remove ${alias}`} isDisabled={busy}
          onClick={() => update({sshHosts: draft.sshHosts.filter(item => item !== alias)})} /></li>)}</ul>}
      <Stack direction="horizontal" className="tools-inline" wrap="wrap" width="100%">
        <input aria-label="SSH host alias" value={host} maxLength={255} autoComplete="off" disabled={busy} placeholder="build"
          onChange={event => setHost(event.currentTarget.value)}
          onKeyDown={event => {
            if (event.key !== 'Enter') return;
            event.preventDefault();
            addHost();
          }} />
        <ToolButton type="button" variant="secondary" label="Add host" isDisabled={busy || !host.trim()} onClick={addHost} />
      </Stack>
      <Alert>{pathError}</Alert>
      <ActionPair label="Save sandbox settings" cancelLabel="Discard changes" size="sm" wrap="wrap" busy={busy}
        onCancel={() => void run(async () => {
          setEdit(undefined);
          await fetchSandbox('reload');
        })} />
      <Feedback notice={notice} error={error} />
    </ToolForm>
  </Card>;
}

function BuiltinSection({groups, query, detached, ...controls}: ToolControls & {
  groups: ToolsSnapshot['groups']; query: string; detached: boolean;
}) {
  const [closed, setClosed] = useState<Record<string, boolean>>({});
  const shown = shownGroups(groups, query);
  if (shown.length === 0) return <Note>No built in tool matches the filter.</Note>;
  return <CardGrid>
    {shown.map(group => <Card key={group.key} title={group.title} actions={group.tools.length > 0 &&
      <ToolButton label={closed[group.key] ? 'Show tools' : 'Hide tools'} aria-expanded={!closed[group.key]}
        onClick={() => setClosed(current => ({...current, [group.key]: !current[group.key]}))} />}>
      {group.note && <Note>{group.note}</Note>}
      {!closed[group.key] && <ToolRows tools={group.tools} {...controls} />}
    </Card>)}
    <SandboxPanel detached={detached} />
  </CardGrid>;
}

function useAddForm<T extends HostForm | ServerForm>(
  initial: T, add: (form: T) => Promise<FormResult | null>, success: (form: T) => string, onAdded?: () => void,
) {
  const [form, setForm] = useState(initial);
  const [errors, setErrors] = useState<Record<string, string>>({});
  const {busy, error, notice, setNotice, change} = useToolChange();

  function submit() {
    void change(async () => {
      setErrors({});
      const result = await add(form);
      if (!result || result.errors) {
        if (result?.errors) setErrors(result.errors);
        else setNotice('Server not added.');
        return 'unchanged';
      }
      setNotice(result.notice ?? success(form));
      onAdded?.();
    });
  }

  function field<K extends keyof T & string>(key: K) {
    return {
      value: form[key], error: errors[key], isDisabled: busy,
      onChange: (value: T[K]) => setForm(current => ({...current, [key]: value})),
    };
  }
  return {form, field, busy, error, notice, submit};
}

function ActionPair({label, cancelLabel = 'Cancel', busy, isDisabled, onAction, onCancel, size, wrap}: {
  label: string; cancelLabel?: string; busy?: boolean; isDisabled?: boolean; size?: 'sm'; wrap?: 'wrap';
  onAction?: () => void; onCancel: () => void;
}) {
  return <Actions wrap={wrap}>
    <Button type={onAction ? 'button' : 'submit'} size={size} variant="primary" label={label} isDisabled={busy || isDisabled} onClick={onAction} />
    <Button type="button" size={size} variant="ghost" label={cancelLabel} isDisabled={busy} onClick={onCancel} />
  </Actions>;
}

function ToolForm({onSubmit, children}: {onSubmit: () => void; children: ReactNode}) {
  return <form className="tools-form" onSubmit={event => {
    event.preventDefault();
    onSubmit();
  }}>{children}</form>;
}

function FormField({label, value, maxLength = 255, placeholder, isDisabled, onChange, error, autoFocus}: {
  label: string; value: string; maxLength?: number; placeholder: string;
  isDisabled?: boolean; onChange: (value: string) => void; error?: string; autoFocus?: boolean;
}) {
  return <label>{label}
    <input autoFocus={autoFocus} value={value} maxLength={maxLength} autoComplete="off" disabled={isDisabled} placeholder={placeholder}
      onChange={event => onChange(event.currentTarget.value)} />
    <Alert>{error}</Alert>
  </label>;
}

function AddForm({title, submitLabel, canSubmit, busy, submit, onClose, notice, error, children}: {
  title: string; submitLabel: string; canSubmit: boolean; busy: boolean; submit: () => void;
  onClose: () => void; notice?: string; error?: string; children: ReactNode;
}) {
  return <Card title={title} actions={<ToolButton label="Close" isDisabled={busy} onClick={onClose} />}>
    <ToolForm onSubmit={submit}>
      {children}
      <ActionPair label={submitLabel} busy={busy} isDisabled={!canSubmit} onCancel={onClose} />
      <Feedback notice={notice} error={error} />
    </ToolForm>
  </Card>;
}

function AddServer({onClose}: {onClose: () => void}) {
  const {form, field, ...state} = useAddForm<ServerForm>(
    {name: '', http: false, command: '', url: ''}, client().toolsAddServer, () => 'Server added.', onClose,
  );
  const http = field('http');
  return <AddForm {...state} title="Add MCP server" onClose={onClose} canSubmit={!!form.name.trim()}
    submitLabel={http.value ? 'Add server' : 'Add and start server'}>
    <FormField {...field('name')} label="Name" placeholder="my-server" />
    <SegmentedControl value={http.value ? 'http' : 'stdio'} onChange={value => http.onChange(value === 'http')}
      label="Server transport" size="sm" isDisabled={http.isDisabled}>
      <SegmentedControlItem value="stdio" label="stdio" />
      <SegmentedControlItem value="http" label="HTTP" />
    </SegmentedControl>
    {http.value
      ? <FormField {...field('url')} label="URL" maxLength={4096} placeholder="https://host/mcp" />
      : <FormField {...field('command')} label="Command" maxLength={16 * 1024} placeholder="npx -y @scope/server" />}
    <Supporting>Only add commands and URLs you trust. A stdio server runs a local program whenever it starts.</Supporting>
  </AddForm>;
}

function ImportPanel({project, onClose}: {project: string; onClose: () => void}) {
  const [picked, setPicked] = useState<Set<number>>(new Set());
  const [results, setResults] = useState<Record<number, ImportResult>>({});
  const {busy, error, change} = useToolChange();

  const scan = useDomainResource(useCallback(async (isCurrent: () => boolean) => {
    const next = await client().toolsImportScan(project);
    if (isCurrent()) setPicked(new Set(next.entries.filter(entry => !entry.exists).map(entry => entry.index)));
    return next;
  }, [project]));

  function submit() {
    const source = scan.value;
    if (!source || picked.size === 0) return;
    void change(async () => {
      const rows = await client().toolsImportSubmit(source.scan, [...picked]);
      setResults(Object.fromEntries(rows.map(row => [row.index, row])));
    });
  }

  function outcome(entry: ImportRow): ReactNode {
    const result = results[entry.index];
    if (result) {
      if (result.outcome === 'imported') return <Supporting tone="ok">{result.detail || 'imported'}</Supporting>;
      if (result.outcome === 'duplicate') return <Supporting tone="warn">skipped: already registered as {result.detail}</Supporting>;
      return <Supporting tone="danger">failed: {result.detail}</Supporting>;
    }
    return entry.exists ? <Supporting tone="warn">already registered</Supporting> : null;
  }

  return <Card title="Import from .claude, .cursor, .codex" actions={<ToolButton label="Close" onClick={onClose} />}>
    <Alert>{scan.error}</Alert>
    {!scan.value && !scan.error && <Note>Scanning…</Note>}
    {scan.value && <>
      {scan.value.entries.length === 0 && <Note>No server configs found</Note>}
      <ul className="tools-list">{scan.value.entries.map(entry => <li key={entry.index}>
        <CheckboxInput label={entry.name} size="sm" value={picked.has(entry.index)} isDisabled={busy}
          onChange={checked => setPicked(current => {
            const next = new Set(current);
            if (checked) next.add(entry.index); else next.delete(entry.index);
            return next;
          })} />
        <Supporting>{entry.app} · {entry.file}</Supporting>
        {outcome(entry)}
      </li>)}</ul>
      {scan.value.errors.map(note => <Supporting key={note} tone="warn">{note}</Supporting>)}
      <Supporting>Imported servers start disabled. Open MCP servers and press Start on one to confirm before its local program runs.</Supporting>
      <ActionPair label="Import selected" busy={busy} isDisabled={!picked.size} onAction={submit} onCancel={onClose} />
    </>}
    <Alert>{error}</Alert>
  </Card>;
}

const SERVER_ACTIONS: [ServerAction, string, ServerRow['status']?][] = [
  ['start', 'Start', 'running'],
  ['stop', 'Stop', 'stopped'],
  ['restart', 'Restart'],
  ['remove', 'Remove'],
];

type ServerControls = ToolControls & {onAction: (name: string, action: ServerAction) => void};

function ServerCard({server, busy, onToggle, onAction}: ServerControls & {server: ServerRow}) {
  const status = serverStatus(server);
  const state = serverToolState(server);
  const kind = server.hosted ? 'app' : server.surface ? 'surface' : '';
  return <Card title={server.name} count={server.tools.length}>
    <Stack direction="horizontal" className="tools-row-meta">
      <Supporting tone={status.tone}>{status.label}</Supporting>
      {server.transport && <Supporting className="tools-mono">{server.transport}</Supporting>}
      {kind && <Supporting tone="muted">{kind}</Supporting>}
      {server.tools.length > 0 && <ToolButton label={`Tools: ${state}`} isDisabled={busy}
        onClick={() => onToggle(server.tools.map(tool => ({server: server.name, tool: tool.name})), state !== 'on')} />}
      {!server.hosted && <Actions>
        {SERVER_ACTIONS.map(([action, label, disabledStatus]) => <ToolButton
          key={action} label={label} variant={action === 'remove' ? 'ghost' : 'secondary'}
          isDisabled={busy || server.status === disabledStatus} onClick={() => onAction(server.name, action)} />)}
      </Actions>}
    </Stack>
    {server.note && <Note>{server.note}</Note>}
    <Alert>{server.error}</Alert>
    <ToolRows server={server.name} tools={server.tools} onToggle={onToggle} busy={busy} />
  </Card>;
}

function ServersSection({servers, serversError, project, query, ...controls}: ServerControls & {
  servers: ServerRow[]; serversError: string | null; project: string; query: string;
}) {
  type Panel = {kind: 'add' | 'import'};
  const [panel, setPanel] = useState<Panel>();
  function open(kind: Panel['kind']) {
    setPanel(current => current?.kind === kind ? current : {kind});
  }
  function close() {
    setPanel(current => current === panel ? undefined : current);
  }
  const shown = shownServers(servers, query);
  return <>
    <Toolbar>
      <ToolButton variant="secondary" label="Add server" onClick={() => open('add')} />
      <ToolButton variant="secondary" label="Import" onClick={() => open('import')} />
    </Toolbar>
    <Alert>{serversError}</Alert>
    {panel?.kind === 'add' && <AddServer onClose={close} />}
    {panel?.kind === 'import' && <ImportPanel project={project} onClose={close} />}
    {shown.length === 0 && !serversError ? <Note>{query.trim() ? 'No server matches the filter' : 'No MCP servers'}</Note>
      : <CardGrid>{shown.map(({server}) => <ServerCard key={server.name} server={server} {...controls} />)}</CardGrid>}
  </>;
}

const LIMIT_SWITCHES = [
  ['readOnly', 'Read only'],
  ['commands', 'Commands allowed'],
  ['autoApprove', 'Run writes and commands without asking'],
] as const;

function HostCard({host, visible, busy}: {host: RemoteHostRow; visible: boolean; busy: boolean}) {
  const [limits, setLimits] = useState<HostLimits>();
  const [input, setInput] = useState('');
  const [auditRequest, setAuditRequest] = useState(0);
  const readAudit = useCallback(() => client().toolsAudit(host.alias), [host.alias, auditRequest]);
  const audit = useDomainResource(auditRequest ? readAudit : null);
  const {busy: working, error, notice, setError, setNotice, change} = useToolChange();

  if (!visible) return null;

  function save() {
    if (!limits) return;
    void change(async () => {
      const next = await client().toolsSaveLimits(host.alias, limits);
      if (next.status === 'canceled') {
        setNotice('Limits were not changed.');
        return 'unchanged';
      }
      setNotice(next.notice ? `Saved ${host.alias}. ${next.notice}` : `Saved ${host.alias}.`);
      setLimits(undefined);
    });
  }

  function editLimits(change: Partial<HostLimits>) {
    if (limits) setLimits({...limits, ...change});
  }

  return <Card title={host.alias} actions={<>
    <ToolButton variant="secondary" label="Limits" isDisabled={busy || working}
      onClick={() => {
        const {readOnly, commands, autoApprove, allowedPaths} = host;
        setLimits(limits ? undefined : {readOnly, commands, autoApprove, allowedPaths});
        setInput('');
      }} />
    <ToolButton label="Audit log" isDisabled={busy || working} onClick={() => setAuditRequest(n => n + 1)} />
    <ToolButton label="Remove" isDisabled={busy || working} onClick={() => void change(() => client().toolsRemoveHost(host.alias))} />
  </>}>
    <Supporting className="tools-mono">{hostTarget(host)}</Supporting>
    <Supporting>{hostSummary(host)}</Supporting>
    {limits && <ToolForm onSubmit={save}>
      {LIMIT_SWITCHES.map(([key, label]) => <Switch key={key} label={label} value={limits[key]} isDisabled={working}
        onChange={value => editLimits({[key]: value})} />)}
      <Inline className="tools-field-label">Allowed paths</Inline>
      {limits.allowedPaths.length === 0 ? <Note>No paths allowed.</Note> : <ul className="tools-chips">
        {limits.allowedPaths.map(path => <li key={path}><Inline className="tools-mono">{path}</Inline>
          <ToolButton label={`Remove ${path}`} isDisabled={working}
            onClick={() => editLimits({allowedPaths: limits.allowedPaths.filter(item => item !== path)})} />
        </li>)}
      </ul>}
      <Stack direction="horizontal" className="tools-inline">
        <input aria-label="Allowed path" value={input} maxLength={1024} autoComplete="off" disabled={working}
          placeholder="/srv/app"
          onChange={event => setInput(event.currentTarget.value)} />
        <ToolButton type="button" variant="secondary" label="Add path" isDisabled={working || !input.trim()}
          onClick={() => {
            const next = addAllowedPath(limits.allowedPaths, input);
            if ('error' in next) return setError(next.error);
            setError(undefined);
            editLimits({allowedPaths: next.paths});
            setInput('');
          }} />
      </Stack>
      <ActionPair label="Save limits" busy={working} onCancel={() => {setLimits(undefined); setError(undefined);}} />
    </ToolForm>}
    {auditRequest > 0 && <Stack className="tools-audit" style={{display: 'grid'}}>
      <Heading level={4}>Audit log</Heading>
      <Alert>{audit.error}</Alert>
      {!audit.value && !audit.error && <Note>Reading the audit log…</Note>}
      {audit.value?.length === 0 && <Note>No entries</Note>}
      {audit.value && audit.value.length > 0 && <ul className="tools-list">{audit.value.map(row => <li key={row.id}>
        <Supporting>{utc(row.atMs)} · {row.action} · {row.target}</Supporting>
        <Supporting tone={row.outcome === 'ok' ? 'ok' : 'danger'}>{row.outcome}{row.detail ? `: ${row.detail}` : ''}</Supporting>
        <Supporting>{row.sessionId}</Supporting>
      </li>)}</ul>}
      <ToolButton label="Close" onClick={() => setAuditRequest(0)} />
    </Stack>}
    <Feedback notice={notice} error={error} />
  </Card>;
}

function AddHost({onClose}: {onClose: () => void}) {
  const {form, field, ...state} = useAddForm<HostForm>(
    {alias: '', hostname: '', user: '', port: ''}, client().toolsAddHost, form => `Added ${form.alias.trim()}.`,
  );
  return <AddForm {...state} title="Add remote host" onClose={onClose} submitLabel="Add host"
    canSubmit={!!form.alias.trim() && !!form.hostname.trim()}>
    <FormField {...field('alias')} label="Alias" placeholder="build" />
    <FormField {...field('hostname')} label="Hostname" placeholder="build.internal" />
    <FormField {...field('user')} label="User" placeholder="optional" />
    <FormField {...field('port')} label="Port" maxLength={16} placeholder="optional" />
    <Supporting>New hosts start read only and keep their paths empty until you open their limits.</Supporting>
  </AddForm>;
}

function HostsSection({hosts, query, busy}: {hosts: RemoteHostRow[]; query: string; busy: boolean}) {
  const [adding, setAdding] = useState(false);
  const {busy: working, error, notice, setNotice, change} = useToolChange();

  const matches = hosts.map(host => hit(query, host.alias, host.host, host.user));
  return <>
    <Toolbar>
      <ToolButton variant="secondary" label="Import from ssh config" isDisabled={working} onClick={() => void change(async () => {
        setNotice(await client().toolsImportSshHosts() ?? 'No new hosts in ~/.ssh/config.');
      })} />
      <ToolButton variant="secondary" label="Add host" onClick={() => setAdding(!adding)} />
    </Toolbar>
    {adding && <AddHost onClose={() => setAdding(false)} />}
    <Feedback notice={notice} error={error} />
    {!matches.includes(true) ? <Note>{query.trim() ? 'No remote host matches the filter' : 'No remote hosts'}</Note>
      : <CardGrid>{hosts.map((host, index) => <HostCard key={host.alias} host={host} visible={matches[index]}
        busy={busy || working} />)}</CardGrid>}
  </>;
}

function HostPrompts({prompts, busy}: {prompts: HostPrompt[]; busy: boolean}) {
  const {busy: working, error, change} = useToolChange();

  function answer(prompt: HostPrompt, value: 'Trust' | 'Reject') {
    void change(() => client().toolsAnswerHostPrompt(prompt.id, value));
  }

  return <>
    <Card title="SSH host keys">
      <Note>These connections are waiting for you. A tool approval still appears in its own session.</Note>
      <Alert>{error}</Alert>
    </Card>
    <CardGrid>{prompts.map(prompt => <Card key={prompt.id} title={prompt.title}>
      <Supporting className="tools-code">{prompt.body}</Supporting>
      <ActionPair label="Trust key" cancelLabel="Reject" size="sm" busy={busy || working}
        onAction={() => answer(prompt, 'Trust')} onCancel={() => answer(prompt, 'Reject')} />
    </Card>)}</CardGrid>
  </>;
}

function PeersSection({snapshot, query}: {snapshot: ToolsSnapshot; query: string}) {
  const [filter, setFilter] = useState<string | null>(null);
  const builtin = useMemo(() => [...new Set(snapshot.groups.flatMap(group => group.tools.map(tool => tool.name)))], [snapshot.groups]);
  const servers = shownServers(snapshot.servers, query);
  const matrix = peerMatrix(snapshot.peers, builtin, servers, filter);
  return <Card title="Tools each peer's grant allows">
    <Alert>{snapshot.peersError}</Alert>
    <Stack direction="horizontal" className="tools-inline">
      <Choice label="Peer" value={filter} onChange={setFilter}
        options={[[null, 'All peers'], ...snapshot.peers.map((peer): [string, string] => [peer.key, peer.name])]} />
    </Stack>
    {matrix.peers.length === 0 ? <Note>No peers</Note> : <Stack className="tools-table-wrap">
      <table className="tools-table">
        <thead><tr><th scope="col">Tool</th>{matrix.peers.map(peer => <th key={peer.key} scope="col">{peer.name}</th>)}</tr></thead>
        <tbody>{matrix.rows.map(row => <tr key={row.label}>
          <th scope="row" className="tools-mono">{row.label}</th>
          {row.allowed.map((allowed, index) => <td key={matrix.peers[index].key}
            className={toneClass(allowed ? 'ok' : 'muted')}>{allowed ? 'allowed' : 'no'}</td>)}
        </tr>)}</tbody>
      </table>
    </Stack>}
  </Card>;
}

function usePluginReads<T>() {
  const [entries, setEntries] = useState<Record<string, Load<T> & {pending?: Promise<T>}>>({});
  async function read(key: string, pending: Promise<T>) {
    setEntries(current => ({...current, [key]: {value: current[key]?.value, pending}}));
    const result = await pending.then(value => ({value}), cause => ({error: String(cause)}));
    setEntries(current => current[key]?.pending === pending
      ? {...current, [key]: {value: current[key].value, ...result}}
      : current);
  }
  return {entries, read, clear: () => setEntries({})};
}

function capabilityNote(id: PluginHarness, {kind, mode, label, text}: Capability) {
  return <Text key={kind} type="supporting" className={toneClass(mode === 'handoff' ? 'warn' : 'muted')}>
    {mode === 'native' ? label : mode === 'unavailable' ? `${label} unavailable: ${text}`
      : `${label} in ${HARNESS_LABELS[id]} (outside OMGUI): ${text}`}
  </Text>;
}

function PluginDetailsView({harness, row, details, onAction, busy}: {
  harness: PluginHarness; row: PluginRow; details: Load<PluginDetails> | undefined;
  onAction: (harness: PluginHarness, row: PluginRow, capability: Capability) => void; busy: boolean;
}) {
  const found = details?.value ?? row.details;
  return <Stack className="tools-plugin-details" style={{display: 'grid'}}>
    <dl>
      <dt>Plugin</dt><dd>{row.name}{harness !== 'opencode' && ` · ${row.id}`}</dd>
      <dt>Publisher</dt><dd>{row.publisher ?? 'unknown'}</dd>
      <dt>Description</dt><dd>{row.description ?? 'no description'}</dd>
      <dt>Catalog</dt><dd>{row.catalog ?? 'none'}</dd>
      <dt>Source</dt><dd>{row.source ?? 'unknown'}</dd>
      <dt>Version</dt><dd>{row.version ?? 'unknown'}</dd>
      <dt>Scope</dt><dd>{row.scope ?? 'default'}</dd>
      <dt>State</dt><dd>{installedLabel(row)}</dd>
      <dt>Homepage</dt><dd>{row.homepage ?? 'none'}</dd>
      {found?.facts.map(([key, value]) => <Fragment key={key}><dt>{key}</dt><dd>{value}</dd></Fragment>)}
    </dl>
    <Alert>{details?.error}</Alert>
    {!found && !details?.error && <Note>Reading details…</Note>}
    <Alert>{found?.componentsError}</Alert>
    {found?.components?.length === 0 && <Note>No components found</Note>}
    {found?.components && found.components.length > 0 && <ul className="tools-details">
      {COMPONENT_KINDS.map(([kind, label]) => {
        const names = found.components?.filter(component => component.kind === kind).map(component => component.name) ?? [];
        return names.length === 0 ? null : <li key={kind}><Inline>{label}</Inline><Inline>{names.join(', ')}</Inline></li>;
      })}
    </ul>}
    {found?.warnings.map(warning => <Supporting key={warning} tone="warn">{warning}</Supporting>)}
    <Actions>{row.capabilities.map(capability => capability.mode === 'native'
      ? <ToolButton key={capability.kind} variant="secondary" label={capability.label} isDisabled={busy}
        onClick={() => onAction(harness, row, capability)} />
      : capabilityNote(harness, capability))}</Actions>
  </Stack>;
}

function PluginActionCard({actions, harnessLabel, hasProject}: {
  actions: ReturnType<typeof usePluginPreview>;
  harnessLabel: (id: PluginHarness) => string;
  hasProject: boolean;
}) {
  const {state, onConfirm, onCancel, onPending, onPreview} = actions;
  if (state.outcome) {
    const outcome = state.outcome;
    return <Card title={outcome.ok ? 'Plugin action finished' : 'Plugin action failed'}>
      <Text className={toneClass(outcome.ok ? 'ok' : 'danger')}>{outcome.summary}</Text>
      {outcome.code !== null && <Supporting>Exit {outcome.code}</Supporting>}
      {outcome.stderr && <pre className="tools-code">{outcome.stderr}</pre>}
      {outcome.ok && outcome.reload && <Supporting tone="ok">Next step: {outcome.reload}</Supporting>}
      <Actions><ToolButton variant="secondary" label="Done" onClick={onCancel} /></Actions>
    </Card>;
  }
  if (state.running) return <Card title="Running plugin action"><Supporting>Applying the confirmed change…</Supporting></Card>;
  if (state.planning) return <Card title="Planning plugin action"><Supporting>Reading the current plugin configuration…</Supporting></Card>;
  if (state.pending) {
    const action = state.pending;
    const openCode = action.harness === 'opencode';
    const update = action.kind === 'update';
    return <Card title={openCode ? `${ACTION_LABELS[action.kind]} OpenCode plugin` : `Install ${action.target}`}>
      {openCode && <TextInput label={update ? 'Replacement source' : 'Exact plugin source'} size="sm"
        description={update ? 'Enter a new version of the same npm package or an updated local plugin source.' : 'Use an npm package name, an exact version like name@1.2.3, or an absolute path to a trusted local plugin.'}
        value={action.target} autoComplete="off" hasAutoFocus onChange={source => onPending({...action, target: source.slice(0, 1024)})} />}
      {update ? <Note>Update at {action.scope === 'project' ? 'project' : 'user'} scope.</Note> : <>
        <Supporting>{harnessLabel(action.harness)} · pick where Install goes</Supporting>
        <Actions>
          <ToolButton variant={action.scope === 'project' ? 'primary' : 'secondary'} label="Project (this workspace)"
            isDisabled={!hasProject} onClick={() => onPending({...action, scope: 'project'})} />
          <ToolButton variant={action.scope === 'user' ? 'primary' : 'secondary'} label="User (every project)" onClick={() => onPending({...action, scope: 'user'})} />
        </Actions>
        {!hasProject && <Note>Choose a project above to use project scope.</Note>}
      </>}
      {action.harness === 'claude' && action.scope === 'project'
        && <Note>Claude Code records project plugins in .claude/settings.json, which is usually committed.</Note>}
      <ActionPair label="Preview" size="sm" isDisabled={action.scope === null || !action.target.trim()}
        onAction={() => onPreview(action)} onCancel={onCancel} />
    </Card>;
  }
  if (state.preview) {
    const preview = state.preview;
    return <Card title={`Preview · ${harnessLabel(preview.harness)}`}>
      <Supporting>{ACTION_LABELS[preview.kind]}</Supporting>
      <dl className="tools-preview">
        <dt>{preview.operation === 'config' ? 'Config change' : 'Command'}</dt><dd className="tools-mono">{preview.command}</dd>
        <dt>Workspace</dt><dd className="tools-mono">{preview.cwd}</dd>
      </dl>
      {preview.effects.map(effect => <Supporting key={effect}>{effect}</Supporting>)}
      {preview.warnings.map(warning => <Supporting key={warning} tone="warn">{warning}</Supporting>)}
      {preview.reload && <Note>After the change: {preview.reload}</Note>}
      <ActionPair label="Confirm" size="sm" onAction={() => onConfirm(preview)} onCancel={onCancel} />
    </Card>;
  }
  if (state.error) return <Card title="Plugin action">
    <Alert>{state.error}</Alert>
    <Actions><ToolButton label="Dismiss" onClick={onCancel} /></Actions>
  </Card>;
  if (state.notice) return <Card title="Plugin action"><p role="status">{state.notice}</p></Card>;
  return null;
}

function PluginsSection({project, query}: {project: string; query: string}) {
  const installed = usePluginReads<PluginListing>();
  const catalogs = usePluginReads<PluginListing>();
  const details = usePluginReads<PluginDetails>();
  const requested = useRef(new Set<PluginHarness>());
  const [filters, setFilters] = useState<PluginFilters>(NO_FILTERS);
  const [shownCatalogs, setShownCatalogs] = useState<Record<string, number>>({});
  const [openDetail, setOpenDetail] = useState<string | null>(null);
  const actions = usePluginPreview(project, outcome => refreshPlugins([outcome.harness]));
  const [marketplace, setMarketplace] = useState<{harness: PluginHarness; source: string} | null>(null);

  const actionBusy = Boolean(marketplace || actions.busy);

  function loadCatalogs(id: PluginHarness) {
    requested.current.add(id);
    void catalogs.read(id, client().toolsPlugins(id, project, true));
  }

  function refreshPlugins(harnesses: readonly PluginHarness[]) {
    details.clear();
    setOpenDetail(null);
    for (const id of harnesses) {
      void installed.read(id, client().toolsPlugins(id, project, false));
      if (requested.current.has(id)) loadCatalogs(id);
    }
  }

  useEffect(() => {
    requested.current.clear();
    catalogs.clear();
    refreshPlugins(PLUGIN_HARNESSES);
  }, [project]);

  function label(id: PluginHarness) {
    return installed.entries[id]?.value?.label ?? catalogs.entries[id]?.value?.label ?? HARNESS_LABELS[id] ?? id;
  }

  function pluginRow(harness: PluginHarness, row: PluginRow, loading: boolean) {
    const key = detailKey(harness, row);
    const expanded = openDetail === key;
    const found = details.entries[key];
    function toggle() {
      setOpenDetail(expanded ? null : key);
      if (!expanded && !row.details && !found) {
        void details.read(key, client().toolsPluginDetails(harness, project, row.id, row.scope));
      }
    }
    return <li key={key} className="tools-plugin">
      <button type="button" className="tools-plugin-row" aria-expanded={expanded} onClick={toggle}>
        <strong>{row.name}</strong>
        {harness !== 'opencode' && <code>{row.id}</code>}
        <Inline className="tools-row-copy">{pluginFacts(row)}</Inline>
        <Inline aria-hidden="true">{expanded ? '▴' : '▾'}</Inline>
      </button>
      {expanded && <PluginDetailsView harness={harness} row={row} details={found} onAction={act} busy={actionBusy || loading} />}
    </li>;
  }

  function act(harness: PluginHarness, row: PluginRow, capability: Capability) {
    const planned = actionFor(harness, row, capability.kind);
    if (harness === 'opencode' && capability.kind === 'update') {
      actions.onPending({...planned, previous: row.id, target: ''});
    } else if (choosesScope(capability, planned)) actions.onPending(planned);
    else void actions.onPreview(planned);
  }

  const catalogNames = useMemo(() => {
    const names = new Set<string>();
    for (const id of PLUGIN_HARNESSES) {
      for (const listing of [installed.entries[id], catalogs.entries[id]]) {
        for (const row of listing?.value?.rows ?? []) if (row.catalog) names.add(row.catalog);
      }
    }
    return [...names].sort();
  }, [installed.entries, catalogs.entries]);

  const filterNarrowing = narrowing(filters, query);
  const results = useMemo(() => PLUGIN_HARNESSES
    .filter(id => !filters.harness || filters.harness === id)
    .map(id => ({
      id,
      ...shownPlugins(id, installed.entries[id]?.value?.rows ?? [], catalogs.entries[id]?.value?.rows ?? [], filters, query, details.entries),
    })), [installed.entries, catalogs.entries, details.entries, filters, query]);
  const uninspected = results.reduce((sum, result) => sum + result.uninspected, 0);
  const catalogsMissing = filterNarrowing ? results
    .filter(({id}) => id !== 'antigravity' && id !== 'opencode' && !catalogs.entries[id]?.value && !catalogs.entries[id]?.pending)
    .map(({id}) => HARNESS_LABELS[id]) : [];

  function capabilityRow(id: PluginHarness, capability: Capability) {
    const {kind, mode} = capability;
    if (mode === 'native' && kind === 'addMarketplace' && id === 'omp') {
      return <ToolButton key={kind} variant="secondary" label="Add marketplace"
        isDisabled={actionBusy} onClick={() => setMarketplace({harness: id, source: ''})} />;
    }
    if (mode === 'native' && kind === 'install' && id === 'opencode') {
      return <ToolButton key={kind} variant="secondary" label="Install by exact source"
        isDisabled={actionBusy || Boolean(installed.entries[id]?.pending)}
        onClick={() => actions.onPending({harness: id, kind, scope: null, target: ''})} />;
    }
    return capabilityNote(id, capability);
  }

  const cards = results.map(({id, rows, groups}) => {
    const local = installed.entries[id];
    const available = catalogs.entries[id];
    const listing = local?.value;
    const catalog = available?.value;
    return <Card key={id} title={label(id)} count={listing?.rows.length}>
      {listing?.cwd && <Supporting className="tools-mono">{listing.cwd}</Supporting>}
      {local?.pending && !listing && <Note>Reading plugins…</Note>}
      <Alert>{local?.error}</Alert>
      {listing && <>
        <Heading level={4}>{id === 'opencode' ? 'Configured' : 'Installed'}</Heading>
        {!local.pending && listing.rows.length === 0 && listing.notices.length === 0
          && <Note>{id === 'opencode' ? 'No plugins configured' : 'No plugins installed'}</Note>}
        <ul className="tools-list">{rows.map(row => pluginRow(id, row, Boolean(local.pending)))}</ul>
        {listing.notices.map(note => <Note key={note}>{note}</Note>)}
      </>}
      <Heading level={4}>Available</Heading>
      {id === 'antigravity' ? <>
        <Note>Browse Google&apos;s and partners&apos; catalogs on the official Marketplace.</Note>
        <Actions>
          <ToolButton variant="secondary" label="Open official Marketplace" onClick={() => void client().toolsOpenAgyMarketplace()} />
          <ToolButton variant="secondary" label="Install by catalog ID" isDisabled={actionBusy}
            onClick={() => setMarketplace({harness: id, source: ''})} />
        </Actions>
      </> : id === 'opencode' ? (
        <Note>OpenCode does not provide a browsable catalog here. Use an exact source you trust.</Note>
      ) : <>
        {available?.pending && <Note>Reading catalogs…</Note>}
        <Alert>{available?.error}</Alert>
        {!catalog && !available?.pending && <>
          <Note>Catalogs load on request.</Note>
          <ToolButton variant="secondary" label="Show catalogs" onClick={() => loadCatalogs(id)} />
        </>}
        {groups.map(group => {
          const key = `${id}:${group.name}`;
          const matched = group.rows.length;
          const open = filterNarrowing || shownCatalogs[key] !== undefined;
          const limit = shownCatalogs[key] ?? CATALOG_PAGE;
          return <Stack key={group.name} className="tools-catalog" style={{display: 'grid'}}>
            <ToolButton label={`${open ? '▾' : '▸'} ${group.name} · ${matched} ${matched === 1 ? 'plugin' : 'plugins'}`}
              onClick={() => setShownCatalogs(current => {
                const next = {...current};
                if (open) delete next[key]; else next[key] = CATALOG_PAGE;
                return next;
              })} />
            {open && <>
              <ul className="tools-list">
                {(matched > limit ? group.rows.slice(0, limit) : group.rows).map(row => pluginRow(id, row, Boolean(available?.pending)))}
              </ul>
              {matched > limit && <ToolButton label={`Show ${Math.min(CATALOG_PAGE, matched - limit)} more (${matched - limit} left)`}
                onClick={() => setShownCatalogs(current => ({...current, [key]: limit + CATALOG_PAGE}))} />}
            </>}
          </Stack>;
        })}
        {catalog && catalog.rows.length === 0 && catalog.notices.length === 0 && <Note>No plugins available</Note>}
        {catalog?.notices.map(note => <Note key={note}>{note}</Note>)}
      </>}
      <Actions>
        {(listing?.capabilities ?? catalog?.capabilities)?.map(capability => capabilityRow(id, capability))}
      </Actions>
      {marketplace?.harness === id && <ToolForm onSubmit={() => {
        const source = marketplace.source.trim();
        if (!source) return;
        void actions.onPreview({harness: id, kind: id === 'antigravity' ? 'install' : 'addMarketplace', target: source, scope: id === 'antigravity' ? 'user' : null});
        setMarketplace(null);
      }}>
        <FormField autoFocus label={id === 'antigravity' ? 'Install by catalog ID' : 'Add marketplace'}
          value={marketplace.source} maxLength={1024} onChange={source => setMarketplace({harness: id, source})}
          placeholder={id === 'antigravity' ? 'name@antigravity-plugins-official' : 'owner/repo, git URL, .json URL or local path'} />
        {id === 'antigravity' && <Note>Use the exact ID from Copy CLI, without the command.</Note>}
        {id === 'omp' && <Note>{OMP_MARKETPLACE_NOTE}</Note>}
        <ActionPair label="Preview" size="sm" isDisabled={!marketplace.source.trim()} onCancel={() => setMarketplace(null)} />
      </ToolForm>}
      {catalog?.notices.includes(NO_OMP_MARKETPLACES) && id === 'omp'
        && <Note>{OMP_MARKETPLACE_NOTE}</Note>}
    </Card>;
  });

  function filter<K extends keyof PluginFilters>(key: K) {
    return {value: filters[key], onChange: (value: PluginFilters[K]) => setFilters(current => ({...current, [key]: value}))};
  }

  return <>
    <Toolbar>
      <ToolButton variant="secondary" label="Refresh plugins" isDisabled={actionBusy} onClick={() => refreshPlugins(PLUGIN_HARNESSES)} />
      <Choice label="Harness" {...filter('harness')}
        options={[[null, 'All harnesses'], ...PLUGIN_HARNESSES.map((id): [PluginHarness, string] => [id, HARNESS_LABELS[id]])]} />
      <Choice label="State" {...filter('state')} options={PLUGIN_STATES} />
      <Choice label="Catalog" {...filter('catalog')}
        options={[[null, 'All catalogs'], ...catalogNames.map((name): [string, string] => [name, name])]} />
      <Choice label="Component" {...filter('component')} options={[[null, 'Any component'], ...COMPONENT_KINDS]} />
    </Toolbar>
    {catalogsMissing.length > 0 && <Note>Catalogs not loaded: {catalogsMissing.join(', ')}</Note>}
    {uninspected > 0 && <Note>{uninspected} plugins not inspected</Note>}
    <PluginActionCard actions={actions} harnessLabel={label} hasProject={Boolean(project)} />
    <CardGrid>{cards}</CardGrid>
  </>;
}

export function ToolsPanel({detached = false, pluginsRequest, embedded = false, harness: active = null, harnesses}: ToolsPanelProps) {
  const [project, setProject] = useState('');
  const [override, setOverride] = useState('');
  const choices = harnesses ?? [];
  const target = toolHarness(choices, active, override);
  const follow = toolHarness(choices, active);
  const harness = target && !target.unavailableReason ? target.id : null;
  const [section, setSection] = useState<ToolsSection>('builtin');
  const [query, setQuery] = useState('');
  useEffect(() => {
    if (!pluginsRequest) return;
    setSection('plugins');
    setProject(pluginsRequest.project);
    setQuery('');
  }, [pluginsRequest]);
  const [snapshot, setSnapshot] = useState<Load<ToolsSnapshot> & {harness?: string | null}>({});
  const [prompts, setPrompts] = useState<HostPrompt[]>([]);
  const {busy, error, change} = useToolChange();
  const request = useRef(0);

  const load = useCallback(async (quiet: boolean, batch?: RefreshBatch) => {
    const current = ++request.current;
    try {
      const key = `${harness}:${project}`;
      let read = batch?.get(key);
      if (!read) {
        read = Promise.all([client().toolsSnapshot(project, harness), client().toolsHostPrompts()]);
        batch?.set(key, read);
      }
      const [next, waiting] = await read;
      if (current === request.current) {
        setSnapshot({value: next, harness});
        setPrompts(waiting);
      }
    } catch (cause) {
      if (current !== request.current) return;
      setSnapshot(previous => quiet && previous.value?.project === project && previous.harness === harness
        ? previous : {...previous, error: String(cause)});
    }
  }, [project, harness]);

  useEffect(() => {
    setSnapshot({});
  }, [project]);

  useEffect(() => {
    const refresh = (batch: RefreshBatch) => load(true, batch);
    toolsViews.add(refresh);
    const stop = watchTools(load);
    return () => {
      stop();
      toolsViews.delete(refresh);
      request.current++;
    };
  }, [detached, load]);

  function toggle(tools: ToolId[], enabled: boolean) {
    void change(() => client().toolsSetEnabled(project, tools, enabled));
  }

  const hostPrompts = prompts.length > 0 && <HostPrompts prompts={prompts} busy={busy} />;
  if (!snapshot.value || snapshot.value.project !== project) return <>
    <Heading level={2}>Tools &amp; MCP</Heading>
    <Text type="supporting">Built in tools, MCP servers and remote hosts the harness may call. Credentials and command arguments aren&apos;t shown here.</Text>
    {snapshot.error ? <Alert>{snapshot.error}</Alert> : <p role="status">Loading…</p>}
    {snapshot.error && <ToolButton variant="secondary" label="Retry" onClick={() => void load(false)} />}
    {hostPrompts}
  </>;

  const value = {...snapshot.value, groups: toolGroups(snapshot.value.groups, snapshot.harness === harness, target)};
  const projectChoices = [...new Set(value.projects)];
  return <Stack className="tools-panel" data-tool-harness={target?.id ?? ''} style={{display: 'grid'}}>
    <header className="tools-card-head">
      <Heading level={2}>Tools &amp; MCP</Heading>
      {section !== 'plugins' && <ToolButton label="Refresh" isDisabled={busy} onClick={() => void load(false)} />}
    </header>
    <TileTabs label="Tools sections" value={section} onChange={setSection}
      options={SECTIONS.map(([value, label]) => ({value, label}))} />
    <Text type="supporting">{section === 'builtin'
      ? 'The harness sets the tool list. Switches are saved per project.'
      : section === 'plugins' ? 'Plugins have their own harness filter. Review the harness and install location before confirming.'
      : section === 'servers' ? 'MCP servers are shared across the app. Tool switches apply to the selected project.'
      : section === 'hosts' ? 'Remote hosts are shared across the app.'
      : 'Peer grants apply across the app.'}</Text>
    <Toolbar>
      <input aria-label="Filter tools, plugins, servers and hosts" className="tools-search" value={query} maxLength={256}
        placeholder={section === 'builtin' ? 'Filter tools' : section === 'servers' ? 'Filter MCP servers' : 'Filter ' + section} onChange={event => setQuery(event.currentTarget.value)} />
      {(section === 'builtin' || section === 'servers' || section === 'plugins') &&
        <Choice label="Project" value={project} onChange={setProject}
          options={[['', 'No project'], ...projectChoices.map((name): [string, string] => [name, name])]} />}
      {section === 'builtin' && !embedded && <Choice label="Harness" ariaLabel="Built-in tool harness" value={override} onChange={setOverride}
        options={[
          ['', follow ? `Follow chat · ${toolHarnessLabel(follow)}` : 'Follow chat · No harness'],
          ...(override && !target ? [[override, `${override} (unavailable)`] as const] : []),
          ...choices.map((row): [string, string] => [row.id, toolHarnessLabel(row)]),
        ]} />}
    </Toolbar>
    <Alert>{snapshot.error}</Alert>
    <Alert>{error}</Alert>
    {hostPrompts}
    {section === 'builtin' && <BuiltinSection groups={value.groups} query={query} detached={detached}
      onToggle={toggle} busy={busy || !!snapshot.error} />}
    {section === 'servers' && <ServersSection servers={value.servers} serversError={value.serversError} project={project} query={query}
      busy={busy || !!snapshot.error} onToggle={toggle} onAction={(name, action) => void change(() => client().toolsServerAction(name, action))} />}
    {section === 'plugins' && <PluginsSection key={project} project={project} query={query} />}
    {section === 'hosts' && <HostsSection hosts={value.hosts} query={query} busy={busy} />}
    {section === 'peers' && <PeersSection snapshot={value} query={query} />}
  </Stack>;
}
