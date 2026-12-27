import {client} from './client';
import {drawPicture} from './drawPicture';
import {errorMessage} from '../../../app/shared/errorMessage';
import {observeResizeAfterLayout} from '../../../ui/sharedResizeObserver';
import {useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState} from 'react';
import {
  Banner, Button, HStack, Heading, Icon, List, ListItem, SegmentedControl, SegmentedControlItem, Text, TextInput,
  VStack,
} from '@astryxdesign/core';
import {TileTabs} from '../../../ui/TileTabs';
import {SURFACE_FRAME_WAIT_MS, SURFACES_WAIT_MS} from '../shared/surfaces';
import type {SurfaceDocument, SurfaceEntry, SurfaceFrame, SurfacePage, SurfacesApi, SurfacesSnapshot} from '../shared/api';
import {
  activeSurface, browserNote, captureNote, followSurfaces, InputQueue, kindLabel, LAUNCHER, linkAt, modifiers,
  nextZoom, placement, tabLabel, toSurface, wheelDelta, ZOOM,
} from './surfacesModel';
import {useCompact} from '../../../ui/responsive';
import {bindTileZoom, stepTileScale} from '../../../ui/tileZoom';
import './surfaces.css';

const RERENDER_MS = 150;
const MOUSE_BUTTONS = ['left', 'middle', 'right', 'back', 'forward'] as const;

interface SurfacesTileProps {
  sessionId: string | null;
  isVisible: boolean;
  isDetached: boolean;
  api?: SurfacesApi;
  request?: {uri: string};
  instance?: string;
  onActive?: (instance: string, uri: string | null) => void;
}

export function SurfacesTile(props: SurfacesTileProps) {
  return <SurfacesPane key={props.sessionId ?? ''} {...props} />;
}

function SurfacesPane({sessionId, isVisible, isDetached, api, request, instance, onActive}: SurfacesTileProps) {
  const backend = api ?? client();
  const compactOverlay = useCompact() && !isDetached;
  const root = useRef<HTMLElement>(null);
  const [snapshot, setSnapshot] = useState<SurfacesSnapshot | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [choice, setChoice] = useState<string | null>(null);
  const [pending, setPending] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [refresh, setRefresh] = useState(0);

  const [handled, setHandled] = useState<typeof request>();
  const selecting = request && handled !== request;
  useEffect(() => {
    if (!isVisible) return;
    let pendingRequest = selecting ? request : undefined;
    return followSurfaces<SurfacesSnapshot, string>(
      revision => backend.surfacesSnapshot(sessionId, revision, revision === null ? 0 : SURFACES_WAIT_MS),
      next => {
        setLoadError(null);
        if (!next) return;
        setSnapshot(next);
        if (pendingRequest) {
          const {uri} = pendingRequest;
          const found = next.open.some(entry => entry.uri === uri);
          setChoice(found ? uri : LAUNCHER);
          setActionError(found ? null : 'That surface is no longer open.');
          setHandled(pendingRequest);
          pendingRequest = undefined;
        }
        return next.revision;
      },
      error => setLoadError(errorMessage(error)),
    );
  }, [backend, isVisible, isDetached, sessionId, refresh, request]);

  const open = snapshot?.open ?? [];
  const active = selecting ? null : activeSurface(open, choice);
  const documentMode = active?.mode === 'document';
  useLayoutEffect(() => {
    const node = root.current;
    if (node && isVisible && !documentMode) {
      return bindTileZoom(node, direction => stepTileScale(node, direction), true);
    }
  }, [documentMode, isVisible]);
  useEffect(() => {
    if (!isVisible || !instance || !onActive || !active) return;
    onActive(instance, active.uri);
    return () => onActive(instance, null);
  }, [active?.uri, instance, isVisible, onActive]);

  const run = useCallback(async (label: string, action: () => Promise<SurfaceEntry | null | void>) => {
    setPending(label);
    setActionError(null);
    try {
      const entry = await action();
      if (entry) setChoice(entry.uri);
      setRefresh(value => value + 1);
    } catch (error) {
      setActionError(errorMessage(error));
      setChoice(LAUNCHER);
    } finally {
      setPending(null);
    }
  }, []);

  const closeLabel = active ? `Close ${tabLabel(active.name)}` : '';
  const Surface = active?.mode === 'pixel' ? PixelSurface : DocumentSurface;
  return (
    <VStack as="section" ref={root} className="surfaces-tile" aria-label="Surfaces" width="100%" height="100%" minHeight={0}
      tabIndex={-1} data-document={documentMode || undefined}>
      {open.length > 0 && <HStack className="surfaces-strip" gap={2} align="center" paddingInline={2} paddingBlock={1}>
        <TileTabs label="Open surfaces" scroll value={active?.uri ?? LAUNCHER} onChange={setChoice}
          options={[...open.map(entry => ({value: entry.uri, label: tabLabel(entry.name)})), {value: LAUNCHER, label: 'Open…'}]} />
        {active && <Button label={closeLabel} size="sm" variant="ghost" isIconOnly
          icon={<Icon icon="close" size="sm" />} tooltip={closeLabel}
          onClick={() => void run('Closing', async () => {
            await backend.surfacesClose(sessionId, active.uri);
            setChoice(null);
          })} />}
      </HStack>}
      {loadError && <Banner status="error" container="section" role="alert" collapsible={false}
        title="Could not read the surfaces" description={loadError} />}
      {selecting ? <Text role="status">Opening surface…</Text> : active
        ? <Surface key={active.uri} api={backend} sessionId={sessionId} entry={active} isVisible={isVisible}
            skipResize={compactOverlay} />
        : <Launcher api={backend} sessionId={sessionId} snapshot={snapshot} pending={pending} error={actionError} run={run} />}
    </VStack>
  );
}

function Launcher({api, sessionId, snapshot, pending, error, run}: {
  api: SurfacesApi;
  sessionId: string | null;
  snapshot: SurfacesSnapshot | null;
  pending: string | null;
  error: string | null;
  run: (label: string, action: () => Promise<SurfaceEntry | null | void>) => Promise<void>;
}) {
  const [source, setSource] = useState('browser');
  const [url, setUrl] = useState('');
  const [address, setAddress] = useState('');
  const [password, setPassword] = useState('');
  if (!snapshot) {
    return <Text as="p" role="status" color="secondary">Starting surfaces…</Text>;
  }
  const offers = snapshot.available.filter(offer =>
    source === 'vnc' ? offer.server === 'vm' : offer.server !== 'vm');
  const busy = pending !== null;
  const desktop = client().host === 'desktop';
  const openInBrowser = () => {
    const page = url.trim();
    if (page && desktop && !busy) void run(`Opening ${page} in your browser`, () => api.surfacesOpenInBrowser(page));
  };
  const openUrl = () => {
    const page = url.trim();
    if (!snapshot.browser) openInBrowser();
    else if (page && !busy) void run(`Opening ${page}`, () => api.surfacesOpenUrl(sessionId, page));
  };
  const connect = () => {
    const target = address.trim();
    if (!target || busy) return;
    setPassword('');
    void run(`Connecting to ${target}`, () => api.surfacesConnect(sessionId, target, password));
  };
  const offerList = () => offers.length > 0 && (
    <List edge="flush" hasDividers>
      {offers.map(offer => (
        <ListItem key={offer.uri} label={offer.name} isDisabled={busy}
          description={`${offer.server}, ${offer.width > 0 ? `${offer.width}×${offer.height}` : offer.mode}`}
          onClick={() => {
            if (!busy) void run(`Opening ${offer.name}`, () => api.surfacesOpenAvailable(sessionId, offer.uri));
          }} />
      ))}
    </List>
  );

  return (
    <VStack className="surfaces-body surfaces-launcher" gap={2} padding={2} minHeight={0} isScrollable>
      <TileTabs label="Surface source" value={source} onChange={setSource} options={[
        {value: 'browser', label: 'Browser'}, ...(desktop ? [{value: 'file', label: 'File'}] : []),
        {value: 'vnc', label: 'VNC'}, {value: 'mcp', label: 'MCP'},
      ]} />
      {error && <Banner status="error" container="section" role="alert" collapsible={false} title="The surface didn’t open" description={error} />}
      {pending && <Text as="p" role="status" color="secondary">{pending}…</Text>}

      {source === 'browser' && <VStack as="section" aria-label="Browser" gap={2}>
        <HStack gap={2} align="end" wrap="wrap">
          <TextInput label="Page address" isLabelHidden placeholder="Search or enter a URL" controlClassName="surfaces-input" type="url" size="sm" width="100%"
            value={url} onChange={setUrl} onEnter={openUrl} isDisabled={!snapshot.browser && !desktop}
            containerClassName="surfaces-field" />
          <Button label="Open" size="sm" variant="primary" isDisabled={!snapshot.browser || !url.trim() || busy} onClick={openUrl} />
          {desktop && <Button label="Open in your browser" size="sm" isDisabled={!url.trim() || busy} onClick={openInBrowser} />}
        </HStack>
        <SegmentedControl label="Capture" size="sm" value={snapshot.capture} onChange={value => {
          if ((value === 'screencast' || value === 'virtualDisplay') && value !== snapshot.capture) {
            void run('Changing the browser capture', () => api.surfacesSetCapture(value));
          }
        }}>
          <SegmentedControlItem value="screencast" label="Headless" />
          <SegmentedControlItem value="virtualDisplay" label="Virtual display"
            isDisabled={snapshot.virtualDisplayUnavailable !== null} />
        </SegmentedControl>
        {[browserNote(snapshot), captureNote(snapshot)].map(note => note &&
          <Text key={note.text} type="supporting" className={note.warning ? 'surfaces-warning' : undefined}
            color={note.warning ? undefined : 'secondary'}>{note.text}</Text>)}
      </VStack>}

      {source === 'file' && <VStack as="section" aria-label="Document" gap={2}>
        <Heading level={3}>Document</Heading>
        <HStack gap={2} align="center" wrap="wrap">
          <Button label="Open a file…" size="sm" isDisabled={busy}
            onClick={() => void run('Opening the file', () => api.surfacesOpenFile(sessionId))} />
        </HStack>
        <Text type="supporting">
          PDF, XLSX, DOCX, PPTX, PNG, JPEG, GIF, WebP and BMP. Pages render here, so scrolling and zoom stay local.
          {snapshot.browser ? 'HTML files open in the browser here.' : 'HTML files open in your own browser.'} A file that changes on disk reloads.
        </Text>
      </VStack>}

      {source === 'vnc' && <VStack as="section" aria-label="VM or desktop (VNC)" gap={2}>
        <Heading level={3}>VM or desktop (VNC)</Heading>
        <TextInput label="VNC server" isLabelHidden placeholder="Host:port, e.g. localhost:5900" controlClassName="surfaces-input" size="sm" width="100%"
          value={address} onChange={setAddress} onEnter={connect} autoComplete="off" />
        <HStack gap={2} align="end" wrap="wrap">
          <TextInput label="VNC password" isLabelHidden placeholder="Password (optional)" controlClassName="surfaces-input" type="password" size="sm"
            value={password} onChange={setPassword} onEnter={connect} autoComplete="off" containerClassName="surfaces-field" />
          <Button label="Connect" size="sm" variant="primary" isDisabled={!address.trim() || busy} onClick={connect} />
        </HStack>
        {offerList()}
      </VStack>}

      {source === 'mcp' && <VStack as="section" aria-label="From MCP servers" gap={2}>
        <Heading level={3}>From MCP servers</Heading>
        {offerList()}
        {!offers.length && <Text type="supporting">No MCP server declares a surface.</Text>}
      </VStack>}
    </VStack>
  );
}

type SurfaceProps = {
  api: SurfacesApi;
  sessionId: string | null;
  entry: SurfaceEntry;
  isVisible: boolean;
  skipResize: boolean;
};

function PixelSurface({api, sessionId, entry, isVisible, skipResize}: SurfaceProps) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [size, setSize] = useState<{width: number; height: number} | null>(null);
  const uri = entry.uri;
  const viewOnly = entry.server === 'peer-docker';

  const queue = useMemo(() => new InputQueue(
    input => api.surfacesInput(sessionId, uri, input),
    error => setProblem(errorMessage(error)),
  ), [api, isVisible, sessionId, uri]);

  useEffect(() => () => queue.close(), [queue]);

  useEffect(() => {
    if (!isVisible) return;
    const clear = () => {
      if (!viewOnly || !canvas.current) return;
      canvas.current.width = 0;
      setSize(null);
    };
    const stop = followSurfaces<SurfaceFrame, number>(
      generation => api.surfacesFrame(sessionId, uri, generation, SURFACE_FRAME_WAIT_MS),
      async (frame, signal) => {
        if (!frame) return;
        const {data, mime, width, height} = frame;
        setProblem(frame.problem);
        if (frame.problem && !data) clear();
        if (data && canvas.current) {
          const drawn = await drawPicture(canvas.current, data, mime, {signal});
          if (!drawn || signal.aborted) return frame.generation;
          setSize(current => current?.width === width && current.height === height ? current : {width, height});
        }
        return frame.generation;
      },
      error => {
        clear();
        setProblem(errorMessage(error));
      },
    );
    return () => {
      stop();
      void api.surfacesRelease(sessionId, uri).catch(() => {});
    };
  }, [api, isVisible, sessionId, uri, viewOnly]);

  useEffect(() => {
    const element = canvas.current;
    const view = element?.ownerDocument.defaultView;
    if (!element || !view || !isVisible || skipResize || viewOnly) return;
    let timer: number | undefined;
    let last = '';
    const stop = observeResizeAfterLayout(element, () => {
      view.clearTimeout(timer);
      timer = view.setTimeout(() => {
        const width = Math.round(element.clientWidth);
        const height = Math.round(element.clientHeight);
        if (width < 1 || height < 1 || `${width}x${height}` === last) return;
        last = `${width}x${height}`;
        queue.push({kind: 'resize', width: Math.min(width, 8_192), height: Math.min(height, 8_192)});
      }, RERENDER_MS);
    });
    return () => {
      stop?.();
      view.clearTimeout(timer);
    };
  }, [isVisible, queue, skipResize, viewOnly]);

  const surfacePoint = useCallback((event: {clientX: number; clientY: number}, clamp: boolean) => {
    const element = canvas.current;
    if (!element || !size) return null;
    const box = element.getBoundingClientRect();
    const place = placement(box, size);
    if (!place) return null;
    const point = toSurface({x: event.clientX - box.left, y: event.clientY - box.top}, place, size, clamp);
    return point && {point, place};
  }, [size]);

  useEffect(() => {
    const element = canvas.current;
    if (!element || viewOnly) return;
    const wheel = (event: WheelEvent) => {
      const at = surfacePoint(event, false);
      if (!at) return;
      event.preventDefault();
      const {dx, dy} = wheelDelta(event, at.place.scale, element.clientHeight);
      queue.push({kind: 'scroll', ...at.point, dx, dy, modifiers: modifiers(event)});
    };
    element.addEventListener('wheel', wheel, {passive: false});
    return () => element.removeEventListener('wheel', wheel);
  }, [queue, surfacePoint, viewOnly]);

  const onPointer = (event: React.PointerEvent<HTMLCanvasElement>, pressed: boolean | null) => {
    const at = surfacePoint(event, pressed === null ? queue.dragging : !pressed);
    if (!at) return;
    if (pressed === null) {
      queue.push({kind: 'mouseMove', ...at.point});
      return;
    }
    const button = MOUSE_BUTTONS[event.button] ?? null;
    if (!button) return;
    event.preventDefault();
    if (pressed) {
      event.currentTarget.focus();
      event.currentTarget.setPointerCapture(event.pointerId);
    }
    queue.push({kind: 'mouseButton', ...at.point, button, pressed, modifiers: modifiers(event)});
  };

  const onKey = (event: React.KeyboardEvent<HTMLCanvasElement>, pressed: boolean) => {
    if (queue.key(event, pressed)) event.preventDefault();
  };

  return (
    <VStack className="surfaces-body" gap={1} padding={2} minHeight={0}>
      {problem && <Banner status="warning" container="section" role="status" collapsible={false} title={problem} />}
      {entry.problem && <Banner status="warning" container="section" role="status" collapsible={false} title={entry.problem} />}
      <canvas ref={canvas} className="surfaces-pixels" width={0} height={0} tabIndex={viewOnly ? undefined : 0} role="img"
        aria-label={`${entry.name}, live ${kindLabel(entry.server, entry.mode)} surface.${viewOnly ? ' View only.' : ' Click to type into it.'}`}
        onPointerDown={viewOnly ? undefined : event => onPointer(event, true)}
        onPointerUp={viewOnly ? undefined : event => onPointer(event, false)}
        onPointerMove={viewOnly ? undefined : event => onPointer(event, null)}
        onPointerCancel={viewOnly ? undefined : () => queue.releaseHeld('mouseButton')}
        onLostPointerCapture={viewOnly ? undefined : () => queue.releaseHeld('mouseButton')}
        onContextMenu={viewOnly ? undefined : event => event.preventDefault()}
        onKeyDown={viewOnly ? undefined : event => onKey(event, true)}
        onKeyUp={viewOnly ? undefined : event => onKey(event, false)}
        onBlur={() => queue.releaseHeld()} />
      <Text type="supporting" hasTabularNumbers>
        {kindLabel(entry.server, entry.mode)}{size ? `, ${size.width}×${size.height}` : ': Waiting for the first frame…'}
        {entry.shared ? ', Shared with every session' : ''}
      </Text>
    </VStack>
  );
}

function DocumentSurface({api, sessionId, entry, isVisible}: SurfaceProps) {
  const [doc, setDoc] = useState<SurfaceDocument | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [manualZoom, setZoom] = useState<number>();
  const [space, setSpace] = useState(0);
  const viewport = useRef<HTMLDivElement>(null);
  const width = useMemo(() => doc?.pages.reduce((max, page) => Math.max(max, page.width), 0) ?? 0, [doc]);
  const fit = width && space ? Math.min(1, space / width) : 1;
  const zoom = manualZoom ?? fit;
  const adjustZoom = useCallback((larger: boolean) => setZoom(previous => {
    const current = previous ?? fit;
    return (larger ? current >= ZOOM.max : current <= ZOOM.min) ? previous : nextZoom(current, larger);
  }), [fit]);
  useLayoutEffect(() => {
    const tile = viewport.current?.closest<HTMLElement>('.surfaces-tile');
    if (isVisible && tile) {
      return bindTileZoom(tile, direction => adjustZoom(direction > 0), true);
    }
  }, [adjustZoom, isVisible]);
  useEffect(() => {
    const node = viewport.current;
    if (node) return observeResizeAfterLayout(node, () => setSpace(node.clientWidth)) ?? undefined;
  }, []);
  const pages = useRef(new Map<number, HTMLCanvasElement>());

  useEffect(() => {
    if (!isVisible) return;
    let disposed = false;
    api.surfacesDocument(sessionId, entry.uri).then(next => {
      if (!disposed) { setDoc(next); setError(null); }
    }, failure => {
      if (!disposed) setError(errorMessage(failure));
    });
    return () => { disposed = true; };
  }, [api, entry.uri, entry.version, isVisible, sessionId]);

  const goTo = (page: number) => pages.current.get(page)?.scrollIntoView({block: 'start'});

  return (
    <VStack className="surfaces-body" gap={2} padding={2} minHeight={0}>
      <HStack className="surfaces-zoom" gap={1} align="center">
        <Button label="Zoom out" tooltip="Zoom out" size="sm" variant="ghost" isDisabled={zoom <= ZOOM.min} onClick={() => adjustZoom(false)}>−</Button>
        <Text type="supporting" hasTabularNumbers>{Math.round(zoom * 100)}%</Text>
        <Button label="Zoom in" tooltip="Zoom in" size="sm" variant="ghost" isDisabled={zoom >= ZOOM.max} onClick={() => adjustZoom(true)}>+</Button>
        <Button label="Actual size" size="sm" variant="ghost" isDisabled={zoom === 1} onClick={() => setZoom(1)} />
        {width > space && <Button label="Fit width" size="sm" variant="ghost" isDisabled={manualZoom === undefined} onClick={() => setZoom(undefined)} />}
        {doc && <Text type="supporting">
          {doc.format.toUpperCase()}, {doc.pages.length} {doc.pages.length === 1 ? 'page' : 'pages'}
        </Text>}
      </HStack>
      {error && <Banner status="error" container="section" role="alert" collapsible={false} title="Could not show the document" description={error} />}
      {entry.problem && <Banner status="warning" container="section" role="status" collapsible={false} title={entry.problem} />}
      <VStack ref={viewport} className="surfaces-pages" gap={3} minHeight={0} isScrollable
        tabIndex={0} role="region" aria-label="Document pages">
        {doc?.pages.map((page, index) => (
          <DocumentPage key={`${doc.version}:${index}`} api={api} sessionId={sessionId} uri={entry.uri}
            version={doc.version} index={index} page={page} zoom={zoom} name={entry.name}
            register={element => { if (element) pages.current.set(index, element); else pages.current.delete(index); }}
            goTo={goTo} onError={setError} />
        ))}
      </VStack>
    </VStack>
  );
}

function DocumentPage({api, sessionId, uri, version, index, page, zoom, name, register, goTo, onError}: {
  api: SurfacesApi;
  sessionId: string | null;
  uri: string;
  version: number;
  index: number;
  page: SurfacePage;
  zoom: number;
  name: string;
  register: (element: HTMLCanvasElement | null) => void;
  goTo: (page: number) => void;
  onError: (message: string) => void;
}) {
  const canvas = useRef<HTMLCanvasElement | null>(null);
  const [shown, setShown] = useState(false);

  useEffect(() => {
    const element = canvas.current;
    const view = element?.ownerDocument.defaultView;
    if (!element || !view) return;
    const observer = new view.IntersectionObserver(([entry]) => setShown(entry?.isIntersecting ?? false), {rootMargin: '50%'});
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    const element = canvas.current;
    const view = element?.ownerDocument.defaultView;
    if (!shown || !element || !view) return;
    const controller = new AbortController();
    const scale = Math.min(8, Math.max(0.05, zoom * view.devicePixelRatio));
    const timer = view.setTimeout(() => {
      api.surfacesPage(sessionId, uri, version, index, scale)
        .then(png => controller.signal.aborted ? undefined : drawPicture(element, png, 'image/png', {signal: controller.signal}))
        .catch(error => { if (!controller.signal.aborted) onError(errorMessage(error)); });
    }, RERENDER_MS);
    return () => {
      controller.abort();
      view.clearTimeout(timer);
    };
  }, [api, index, onError, sessionId, shown, uri, version, zoom]);

  const pagePoint = (event: React.MouseEvent<HTMLCanvasElement>) => {
    const box = event.currentTarget.getBoundingClientRect();
    if (box.width <= 0 || box.height <= 0) return null;
    return linkAt(page.links, (event.clientX - box.left) / box.width * page.width, (event.clientY - box.top) / box.height * page.height);
  };

  return (
    <canvas ref={element => { canvas.current = element; register(element); }} className="surfaces-page" width={0} height={0}
      role="img" aria-label={`${name}, page ${index + 1}`}
      style={{width: page.width * zoom, height: page.height * zoom, marginInline: 'auto'}}
      onPointerMove={event => { event.currentTarget.dataset.link = pagePoint(event) ? 'true' : 'false'; }}
      onClick={event => {
        const hit = pagePoint(event);
        if (!hit) return;
        if (hit.link.page !== null) goTo(hit.link.page);
        else void api.surfacesOpenLink(sessionId, uri, version, index, hit.index).catch(error => onError(errorMessage(error)));
      }} />
  );
}
