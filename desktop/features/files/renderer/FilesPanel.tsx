import {client} from './client';
import {memo, useCallback, useReducer, useState, type CSSProperties, type ReactNode} from 'react';
import {Button, Text, VStack} from '@astryxdesign/core';
import {useDomainResource} from '../../../ui/useDomainResource';

const rootPath: string[] = [];
const unavailable = 'Project folder is unavailable.';
const helperMissing = 'Oh My GUI is missing its Files helper. Reinstall the app.';
const listStyle: CSSProperties = {margin: 0, listStyle: 'none'};
const nestedListStyle: CSSProperties = {
  ...listStyle, borderInlineStart: 'thin solid var(--color-border)',
};
const nameButtonStyle: CSSProperties = {minInlineSize: 0, maxInlineSize: '100%', justifyContent: 'start'};
const previewStyle: CSSProperties = {
  whiteSpace: 'pre-wrap', overflowWrap: 'anywhere', overflow: 'auto', maxBlockSize: 'var(--file-preview-limit, 40vh)', margin: 0,
  padding: 'var(--spacing-2)', border: 'thin solid var(--color-border)', borderRadius: 'var(--radius-element)',
};

type Browse = {
  session: string;
  project: string;
  onOpen: (segments: string[]) => void;
};

function FileMessage({children, error = false}: {children: ReactNode; error?: boolean}) {
  return <Text as="p" type="supporting" color={error ? 'inherit' : 'secondary'} role={error ? 'alert' : 'status'}
    style={error ? {color: 'var(--color-text-error)'} : undefined}>{children}</Text>;
}

function FileRow({name, directory, parent, ...browse}: Browse & {name: string; directory: boolean; parent: string[]}) {
  const [path, setPath] = useState<string[]>();
  function open() {
    if (directory) setPath(current => current ? undefined : [...parent, name]);
    else browse.onOpen([...parent, name]);
  }

  return <li>
    <Button label={name} aria-label={name} width="100%" size="sm" variant="ghost" style={nameButtonStyle}
      aria-expanded={directory ? !!path : undefined} onClick={open}
      icon={directory ? <Text aria-hidden="true" color="inherit">{path ? '▾' : '▸'}</Text> : undefined}>
      <Text dir="auto" color="inherit" maxLines={1}>{name}</Text>
    </Button>
    {directory && path && <Directory {...browse} path={path} />}
  </li>;
}

const Directory = memo(function Directory({session, project, path, onOpen}: Browse & {path: string[]}) {
  const load = useCallback(() => client().listProjectFiles(session, path, project), [session, path, project]);
  const {value: listing, error, retry} = useDomainResource(load);
  if (!listing && error === undefined) return <FileMessage>Loading files…</FileMessage>;
  if (error !== undefined || listing?.status !== 'directory') {
    const missing = error !== undefined ? !path.length : listing?.status === 'unavailable';
    return <>
      <FileMessage error>{listing?.status === 'helperMissing' ? helperMissing : missing ? unavailable : 'Could not list this folder.'}</FileMessage>
      <Button label="Retry listing files" size="sm" variant="ghost" onClick={retry} />
    </>;
  }

  return <>
    {listing.entries.length > 0 ? <VStack as="ul" role="list" aria-label={path.at(-1) ?? 'Project folder'}
      paddingInlineStart={path.length ? 2 : 0} style={path.length ? nestedListStyle : listStyle}>
      {listing.entries.map(({name, kind}) => <FileRow key={kind + ':' + name} name={name} directory={kind === 'directory'}
        parent={path} session={session} project={project} onOpen={onOpen} />)}
    </VStack> : !listing.truncated && <FileMessage>No browsable entries.</FileMessage>}
    {listing.truncated && <FileMessage>This folder has more entries than can be shown.</FileMessage>}
  </>;
});

export function ProjectFilePreview({session, path, project}: {session: string; path: string[]; project?: string}) {
  const load = useCallback(() => client().readProjectFile(session, path, project), [session, path, project]);
  const {value: result, error} = useDomainResource(load);
  const status = result?.status;
  return <VStack as="section" aria-label="File preview" gap={1} paddingBlockStart={1}
    style={{minInlineSize: 0, overflowWrap: 'anywhere', borderBlockStart: 'thin solid var(--color-border)'}}>
    <Text as="p" type="supporting">{path.join('/')}</Text>
    {error !== undefined || status === 'inaccessible' ? <FileMessage error>Could not read this file.</FileMessage>
      : result?.status === 'text' ? <pre tabIndex={0} style={previewStyle}>{result.text}</pre>
      : status === 'unavailable' ? <FileMessage error>{unavailable}</FileMessage>
      : status === 'helperMissing' ? <FileMessage error>{helperMissing}</FileMessage>
      : status === 'binary' ? <FileMessage>This file is not UTF-8 text.</FileMessage>
      : status === 'tooLarge' ? <FileMessage>This file is too large to preview.</FileMessage>
      : <FileMessage>Loading file…</FileMessage>}
  </VStack>;
}

export function FilesPanel({session, project}: {session: string; project: string}) {
  const [selection, onOpen] = useReducer<{path: string[]; version: number} | null, [string[]]>((previous, path) => ({
    path, version: (previous?.version ?? 0) + 1,
  }), null);
  return <VStack as="section" aria-label="Project files" className="files-browser" data-preview={!!selection}
    width="100%" height="100%" minHeight={0} isScrollable padding={3} gap={2}>
    <Text as="p" type="supporting" maxLines={1}>Files for {project}</Text>
    <VStack isScrollable className="files-tree">
      <Directory session={session} project={project} path={rootPath} onOpen={onOpen} />
    </VStack>
    {selection ? <ProjectFilePreview key={selection.version} session={session} project={project} path={selection.path} />
      : <Text as="p" type="supporting">Select a file to preview its text.</Text>}
  </VStack>;
}
