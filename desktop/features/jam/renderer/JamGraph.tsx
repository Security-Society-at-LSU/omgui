import {observeResize} from '../../../ui/sharedResizeObserver';
import {TileTabs} from '../../../ui/TileTabs';
import {memo, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState,
  type Dispatch, type KeyboardEvent, type PointerEvent, type SetStateAction, type SyntheticEvent} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Text} from '@astryxdesign/core/Text';
import type {DetailedJamRun, JamAction, JamNode} from '../shared/api';
import {NodeDefinition, NodeIncidents, NodePreview, stateLabel} from './JamNodeInfo';
import {COLUMN_PITCH, layoutJamGraph, NODE_HEIGHT, NODE_WIDTH, positionJamGraph, ROW_PITCH, type GraphLayout} from './jamGraphLayout';
import './jamGraph.css';

type Route = GraphLayout['edges'][number];
type Mode = 'canvas' | 'outline';
type Size = {width: number; height: number};
type Camera = {x: number; y: number; scale: number};
type Select = (id: string | null) => void;
const PANEL_BREAKPOINT = 600;
const ZOOM = 1.25;
const clock = new Intl.DateTimeFormat(undefined, {hour: '2-digit', minute: '2-digit'});

function useSize(ref: {current: HTMLElement | null}) {
  const [size, setSize] = useState<Size>({width: 0, height: 0});
  useLayoutEffect(() => {
    const element = ref.current!;
    return observeResize(element, () => {
      const {clientWidth: width, clientHeight: height} = element;
      setSize(previous => previous.width === width && previous.height === height ? previous : {width, height});
    });
  }, [ref]);
  return size;
}

function frame(bounds: GraphLayout['bounds'], {width, height}: Size, scale?: number): Camera {
  const pad = 22;
  const availableX = Math.max(1, width - 2 * pad);
  const availableY = Math.max(1, height - 2 * pad - 32);
  const zoom = scale ?? Math.min(1, availableX / bounds.width, availableY / bounds.height);
  return {scale: zoom, x: pad - bounds.x * zoom,
    y: pad + Math.min(75, Math.max(0, (availableY - bounds.height * zoom) / 3)) - bounds.y * zoom};
}

function reveal(camera: Camera, node: GraphLayout['nodes'][number], size: Size) {
  if (!size.width || !size.height) return camera;
  const pad = 12;
  const left = camera.x + node.x * camera.scale;
  const top = camera.y + node.y * camera.scale;
  const right = left + NODE_WIDTH * camera.scale;
  const bottom = top + NODE_HEIGHT * camera.scale;
  const x = camera.x + (left < pad ? pad - left : Math.min(0, size.width - pad - right));
  const y = camera.y + (top < pad ? pad - top : Math.min(0, size.height - pad - bottom));
  return x === camera.x && y === camera.y ? camera : {...camera, x, y};
}

function edgeTone(edge: DetailedJamRun['edges'][number], back: boolean) {
  if (back || edge.maxVisits !== undefined) return 'loop';
  switch (edge.label.toLowerCase()) {
    case 'pass': case 'passed': case 'approved': case 'ok': case 'success': return 'success';
    case 'fail': case 'failed': case 'denied': case 'blocked': return 'failure';
    default: return undefined;
  }
}

function targetNode(event: SyntheticEvent) {
  const button = (event.target as Element).closest<HTMLButtonElement>('button[data-jam-index]');
  return button && {button, index: Number(button.dataset.jamIndex)};
}

const Scene = memo(function Scene({run, layout, selected, focused}: {
  run: DetailedJamRun; layout: GraphLayout; selected: string | null; focused: string | null;
}) {
  const marker = useId();
  return <>
    <svg className="jam-graph-links" aria-hidden="true">
      <defs>
        <marker id={marker} viewBox="0 0 8 8" refX="8" refY="4" markerWidth="8" markerHeight="8" markerUnits="userSpaceOnUse" orient="auto">
          <path d="M0,0 L8,4 L0,8 Z" fill="context-stroke" />
        </marker>
      </defs>
      {layout.edges.map(route => {
        const edge = run.edges[route.index];
        return <g key={route.index} data-tone={edgeTone(edge, route.back)} data-dependency={edge.label === 'after' || edge.label === 'for each'}>
          <path className="jam-graph-link" d={route.path} markerEnd={`url(#${marker})`}>
            <title>{edge.from} → {edge.to}{route.text && `: ${route.text}`}</title>
          </path>
        </g>;
      })}
      {layout.edges.map(route => route.label && <g key={route.index} data-tone={edgeTone(run.edges[route.index], route.back)}>
        <rect className="jam-graph-link-label-bg" x={route.labelX - route.labelWidth / 2} y={route.labelY - 8} width={route.labelWidth} height={16} rx={4} />
        <text className="jam-graph-link-label" x={route.labelX} y={route.labelY} dominantBaseline="central" textAnchor="middle">{route.label}</text>
        <title>{run.edges[route.index].from} → {run.edges[route.index].to}: {route.text}</title>
      </g>)}
    </svg>
    {run.nodes.map((node, i) => {
      const {x, y} = layout.nodes[i];
      return <button key={node.id} className="jam-graph-node" type="button" aria-pressed={selected === node.id}
        data-state={node.state} data-jam-index={i} data-node-id={node.id}
        tabIndex={focused === node.id || (focused === null && i === 0) ? 0 : -1}
        title="Click for node details · Drag to move"
        style={{left: x, top: y, width: NODE_WIDTH, height: NODE_HEIGHT}}>
        <NodePreview node={node} />
      </button>;
    })}
  </>;
});

type Point = GraphLayout['nodes'][number];
type Placement = Point & {id: string};
type Grab = {
  id: number; x: number; y: number; dx: number; dy: number; moved: boolean; painted: boolean;
  camera: Camera; capture: HTMLElement; frame?: number;
} & ({kind: 'node'; node: string; origin: Point} | {kind: 'pan'; clears: boolean});
type WheelZoom = {bounds: DOMRect; camera: Camera; frame: number};

function zoomAround(camera: Camera, factor: number, min: number, x: number, y: number): Camera {
  const scale = Math.min(3, Math.max(min, factor * camera.scale));
  if (scale === camera.scale) return camera;
  const ratio = scale / camera.scale;
  return {scale, x: x - (x - camera.x) * ratio, y: y - (y - camera.y) * ratio};
}

function panFrom(camera: Camera, dx: number, dy: number): Camera {
  return {...camera, x: camera.x + dx, y: camera.y + dy};
}

function dragPosition({node, origin, dx, dy, camera}: Extract<Grab, {kind: 'node'}>): Placement {
  return {id: node, x: origin.x + dx / camera.scale, y: origin.y + dy / camera.scale};
}

function Canvas({run, savedLayout, position, place, selectedIndex, choose, camera, setCamera}: {
  run: DetailedJamRun; savedLayout: GraphLayout; position: (draft?: Placement) => GraphLayout;
  place: (placement: Placement) => void; selectedIndex: number; choose: Select;
  camera: Camera | null; setCamera: Dispatch<SetStateAction<Camera | null>>;
}) {
  const surface = useRef<HTMLElement>(null);
  const grab = useRef<Grab>(null);
  const wheel = useRef<WheelZoom>(null);
  const suppressClick = useRef(false);
  const [draft, setDraft] = useState<{placement: Placement; camera: Camera}>();
  const layout = useMemo(() => draft ? position(draft.placement) : savedLayout, [draft, position, savedLayout]);
  const [dragging, setDragging] = useState(false);
  const [focus, setFocus] = useState<string | null>(null);
  const instructions = useId();
  const size = useSize(surface);
  const fit = useMemo(() => frame(savedLayout.bounds, size), [savedLayout.bounds, size]);
  const current = draft?.camera ?? camera ?? fit;
  const focused = useMemo(() => focus && run.nodes.some(node => node.id === focus) ? focus : null, [focus, run.nodes]);

  const committed = useRef(current);
  useLayoutEffect(() => { committed.current = current; }, [current]);
  const minZoom = Math.min(.05, fit.scale);
  const flushWheel = useCallback(() => {
    const pending = wheel.current;
    if (!pending) return;
    wheel.current = null;
    cancelAnimationFrame(pending.frame);
    committed.current = pending.camera;
    setCamera(pending.camera);
  }, [setCamera]);

  const changeCamera = useCallback((transform: (base: Camera) => Camera | null) => {
    flushWheel();
    setCamera(value => {
      const base = value ?? fit;
      const next = transform(base);
      return next === base ? value : next;
    });
  }, [fit, flushWheel, setCamera]);

  function zoomAt(factor: number) {
    changeCamera(base => zoomAround(base, factor, minZoom, size.width / 2, size.height / 2));
  }

  useEffect(() => {
    const element = surface.current!;
    const scroll = (event: WheelEvent) => {
      if (!event.deltaY || grab.current || event.defaultPrevented || !event.cancelable) return;
      const pending = wheel.current;
      const bounds = pending?.bounds ?? element.getBoundingClientRect();
      const delta = event.deltaY * (event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? bounds.height : 1);
      const base = pending?.camera ?? committed.current;
      const next = zoomAround(base, Math.exp(Math.max(-1, Math.min(1, -delta / 480))),
        minZoom, event.clientX - bounds.left, event.clientY - bounds.top);
      if (event.ctrlKey || next !== base) event.preventDefault();
      if (next === base) return;
      if (pending) pending.camera = next;
      else wheel.current = {bounds, camera: next, frame: requestAnimationFrame(flushWheel)};
    };
    element.addEventListener('wheel', scroll, {passive: false});
    return () => element.removeEventListener('wheel', scroll);
  }, [flushWheel, minZoom]);

  useLayoutEffect(() => () => {
    if (wheel.current) cancelAnimationFrame(wheel.current.frame);
    wheel.current = null;
    if (grab.current) cancelGrab(grab.current);
  }, []);

  const revealNode = useCallback((index: number) => {
    changeCamera(base => reveal(base, layout.nodes[index], size));
  }, [layout.nodes, size, changeCamera]);

  const selected = run.nodes[selectedIndex]?.id ?? null;
  const selection = useRef<string | null>(null);
  useLayoutEffect(() => {
    if (selection.current === selected || !size.width || !size.height) return;
    selection.current = selected;
    if (selectedIndex >= 0) revealNode(selectedIndex);
  }, [selected, selectedIndex, size, revealNode]);

  const cameraControls = [
    {keys: ['f', 'F'], label: 'Fit', tooltip: 'Fit graph (F)', run: () => changeCamera(() => null)},
    {keys: ['0'], label: '100%', tooltip: 'Actual size (0)', run: () => changeCamera(() => frame(layout.bounds, size, 1))},
    {keys: ['-', '−'], label: 'Zoom out', tooltip: 'Zoom out (−)', icon: '−', run: () => zoomAt(1 / ZOOM)},
    {keys: ['+', '='], label: 'Zoom in', tooltip: 'Zoom in (+)', icon: '+', run: () => zoomAt(ZOOM)},
  ];

  function onKeyDown(event: KeyboardEvent<HTMLElement>) {
    if (event.altKey || event.ctrlKey || event.metaKey) return;
    const active = grab.current;
    if (active && event.key !== 'Escape') return;
    const at = targetNode(event)?.index;
    const key = event.key;
    const control = cameraControls.find(item => item.keys.includes(key));
    const x = key === 'ArrowLeft' ? 1 : key === 'ArrowRight' ? -1 : 0;
    const y = key === 'ArrowUp' ? 1 : key === 'ArrowDown' ? -1 : 0;
    if (active) cancelGrab(active);
    else if (control) control.run();
    else if ((x || y) && (at === undefined || event.shiftKey)) {
      changeCamera(base => panFrom(base, x * 48, y * 48));
    } else if (key === 'Home' || key === 'End' || (at !== undefined && (x || y))) {
      let next: number;
      if (key === 'Home') next = 0;
      else if (key === 'End') next = run.nodes.length - 1;
      else {
        const backwards = x > 0 || y > 0;
        const link = (backwards ? layout.incoming[at!] : layout.outgoing[at!])
          .find(route => route.from !== route.to);
        next = link ? (backwards ? link.from : link.to) : at! + (backwards ? -1 : 1);
      }
      surface.current?.querySelector<HTMLButtonElement>(`[data-jam-index="${next}"]`)?.focus({preventScroll: true});
    } else return;
    event.preventDefault();
    event.stopPropagation();
  }

  function startGrab(event: PointerEvent<HTMLElement>) {
    if (grab.current || !event.isPrimary || (event.button !== 0 && event.button !== 1)) return;
    suppressClick.current = false;
    const node = event.button === 0 ? targetNode(event) : null;
    flushWheel();
    const pointer = {id: event.pointerId, x: event.clientX, y: event.clientY, dx: 0, dy: 0,
      camera: committed.current, moved: false, painted: false};
    const capture = node?.button ?? event.currentTarget;
    if (event.button === 1) event.preventDefault();
    if (!node) capture.focus({preventScroll: true});
    capture.setPointerCapture(event.pointerId);
    grab.current = !node
      ? {...pointer, capture, kind: 'pan', clears: event.button === 0}
      : {...pointer, capture, kind: 'node', node: run.nodes[node.index].id, origin: layout.nodes[node.index]};
  }

  function updateGrab(event: PointerEvent<HTMLElement>) {
    const drag = grab.current;
    if (!drag || event.pointerId !== drag.id) return;
    if (event.type !== 'pointermove' && event.type !== 'pointerup') return cancelGrab(drag);
    drag.dx = event.clientX - drag.x;
    drag.dy = event.clientY - drag.y;
    drag.moved ||= Math.hypot(drag.dx, drag.dy) >= 4;
    if (event.type === 'pointerup') return finishGrab(drag, event);
    if (!drag.moved) return;
    drag.frame ??= requestAnimationFrame(() => {
      drag.frame = undefined;
      if (!drag.painted) setDragging(true);
      drag.painted = true;
      if (drag.kind === 'node') setDraft({placement: dragPosition(drag), camera: drag.camera});
      else setCamera(panFrom(drag.camera, drag.dx, drag.dy));
    });
  }

  function finishGrab(drag: Grab, event: PointerEvent<HTMLElement>) {
    clearGrab(drag);
    const {dx, dy, moved} = drag;
    if (drag.kind === 'pan') {
      if (moved) setCamera(panFrom(drag.camera, dx, dy));
      else if (drag.clears) choose(null);
      return;
    }
    if (moved) {
      suppressClick.current = true;
      if (dx || dy) {
        setCamera(drag.camera);
        place(dragPosition(drag));
      }
    } else {
      const hit = drag.capture.ownerDocument.elementFromPoint(event.clientX, event.clientY);
      suppressClick.current = !drag.capture.contains(hit);
    }
  }

  function clearGrab(drag: Grab) {
    grab.current = null;
    if (drag.frame !== undefined) cancelAnimationFrame(drag.frame);
    if (drag.painted) {
      setDragging(false);
      if (drag.kind === 'node') setDraft(undefined);
    }
  }

  function cancelGrab(drag: Grab) {
    clearGrab(drag);
    suppressClick.current = true;
    if (drag.capture.hasPointerCapture(drag.id)) drag.capture.releasePointerCapture(drag.id);
  }

  return <>
    <p className="jam-graph-sr-only" id={instructions}>Drag a node to move it or drag the background to pan. On a node, arrow keys follow dependencies and Enter opens details. Press F to fit, plus or minus to zoom, or 0 for actual size.</p>
    <section className="jam-graph-viewport" ref={surface} tabIndex={0} aria-label="Dependency canvas" aria-describedby={instructions}
      data-dragging={dragging} onKeyDown={onKeyDown} onPointerDown={startGrab} onPointerMove={updateGrab}
      onPointerUp={updateGrab} onPointerCancel={updateGrab} onLostPointerCapture={updateGrab}
      onFocus={event => {
        const index = targetNode(event)?.index;
        if (index === undefined) return;
        setFocus(run.nodes[index].id);
        if (!grab.current && (event.target as Element).matches(':focus-visible')) revealNode(index);
      }} onClick={event => {
        if (suppressClick.current && event.detail !== 0) return;
        const index = targetNode(event)?.index;
        if (index !== undefined) choose(run.nodes[index].id);
      }}>
      <figure className="jam-graph-scene" aria-label="Graph nodes and edges" style={{transform: `translate(${current.x}px,${current.y}px) scale(${current.scale})`}}>
        <Scene run={run} layout={layout} selected={selected} focused={focused} />
      </figure>
    </section>
    <fieldset className="jam-graph-camera" aria-label="Canvas zoom">
      {cameraControls.map(({label, tooltip, icon, run}) =>
        <Button key={label} label={label} tooltip={tooltip} size="sm" variant="ghost" onClick={run}>{icon}</Button>)}
      <output aria-label="Zoom level">{Math.round(current.scale * 100)}%</output>
    </fieldset>
  </>;
}

const Outline = memo(function Outline({nodes, selected, choose}: {nodes: JamNode[]; selected: string | null; choose: Select}) {
  return <ol className="jam-graph-outline" aria-label="Graph outline">
    {nodes.map((node, i) => <li key={node.id}>
      <button type="button" aria-pressed={selected === node.id} data-state={node.state} data-jam-index={i} onClick={() => choose(node.id)}>
        <NodePreview node={node} />
      </button>
    </li>)}
  </ol>;
});

function Connections({run, routes, direction, choose}: {run: DetailedJamRun; routes: Route[]; direction: 'from' | 'to'; choose: Select}) {
  if (!routes.length) return null;
  return <section className="jam-graph-connections">
    <h4>{direction === 'from' ? 'From' : 'To'}</h4>
    <ul>{routes.map(route => {
      const other = run.nodes[route[direction]];
      return <li key={route.index}>
        <button type="button" onClick={() => choose(other.id)}>{other.label || other.id}</button>
        {route.text && <Text type="inherit" color="secondary">{route.text}</Text>}
      </li>;
    })}</ul>
  </section>;
}

const Inspector = memo(function Inspector({run, layout, selectedIndex: at, choose, inspector, close}: {
  run: DetailedJamRun; layout: GraphLayout; selectedIndex: number; choose: Select; inspector: {current: HTMLElement | null}; close: () => void;
}) {
  const node = at < 0 ? undefined : run.nodes[at];
  const attention = !node && run.nodes.filter(({state}) => state === 'held' || state === 'asked' || state === 'faulted');
  return <aside className="jam-graph-inspector" ref={inspector} aria-label="Run activity and node details">
    {node && <section className="jam-graph-details" data-state={node.state} aria-label="Selected node">
      <header className="jam-graph-detail-heading">
        <h3 className="jam-graph-node-name" aria-live="polite">{node.label || node.id}</h3>
        <Button label="Close node details" size="sm" variant="ghost" onClick={close}>×</Button>
      </header>
      {node.label && node.label !== node.id && <code className="jam-graph-node-id">{node.id}</code>}
      <NodeDefinition node={node} />
      <h4 className="jam-node-run-label">Run status</h4>
      <p className="jam-graph-state">{stateLabel(node.state)}</p>
      {node.detail && <p className="jam-graph-detail-text">{node.detail}</p>}
      <NodeIncidents path={node.id} incidents={run.incidents} />
      <Connections run={run} routes={layout.incoming[at]} direction="from" choose={choose} />
      <Connections run={run} routes={layout.outgoing[at]} direction="to" choose={choose} />
    </section>}
    {attention && attention.length > 0 && <section className="jam-graph-attention" aria-label="Needs you">
      <h3>Needs you</h3>
      {attention.map(item => <button type="button" key={item.id} data-state={item.state} onClick={() => choose(item.id)}>
        <NodePreview node={item} brief />
      </button>)}
    </section>}
    <section className="jam-graph-activity" aria-label="Activity">
      <h3>Activity</h3>
      {run.activity.length === 0 ? <p className="jam-graph-muted">No activity yet.</p> : <ol>
        {run.activity.map((_, offset) => {
          const index = run.activity.length - offset - 1;
          const entry = run.activity[index];
          const date = entry.at > 0 ? new Date(entry.at) : null;
          return <li key={`${entry.at}-${index}`}>
            {date && <time dateTime={date.toISOString()} title={date.toLocaleString()}>{clock.format(date)}</time>}
            <Text type="inherit" color="inherit">{entry.text}</Text>
          </li>;
        })}
      </ol>}
    </section>
  </aside>;
});

type LayoutAction = Extract<JamAction, {kind: 'place' | 'resetLayout'}>;

export function JamGraph({run: snapshot, act}: {run: DetailedJamRun; act: (action: JamAction) => Promise<void>}) {
  const root = useRef<HTMLElement>(null);
  const inspector = useRef<HTMLElement>(null);
  const {width} = useSize(root);
  const narrow = width > 0 && width < PANEL_BREAKPOINT;
  const [mode, setMode] = useState<Mode>();
  const [showHistory, setShowHistory] = useState(false);
  const compact = useMemo(() => snapshot.nodes.filter(node =>
    node.state !== 'done' || (node.definition !== null && !/@\d+$/.test(node.id))
  ), [snapshot.nodes]);
  const hidden = compact.length ? snapshot.nodes.length - compact.length : 0;
  const run = useMemo(() => !hidden || showHistory ? snapshot : {...snapshot, nodes: compact},
    [hidden, showHistory, snapshot, compact]);
  const [selection, choose] = useState<string | null>(null);
  const [camera, setCamera] = useState<Camera | null>(null);
  const [pending, setPending] = useState<LayoutAction[]>([]);
  const [layoutError, setLayoutError] = useState<string>();
  const writes = useRef(Promise.resolve());
  const automatic = useMemo(() => layoutJamGraph(run.nodes, run.edges), [run.nodes, run.edges]);
  const positions = useMemo(() => {
    const placed = new Map<string, Point>();
    const add = (id: string, [x, y]: [number, number]) => placed.set(id, {x: x * COLUMN_PITCH, y: y * ROW_PITCH});
    for (const [id, point] of Object.entries(run.positions)) add(id, point);
    for (const change of pending) {
      if (change.kind === 'place') add(change.node, change.position);
      else placed.clear();
    }
    return placed;
  }, [run.positions, pending]);
  const position = useCallback((draft?: Placement) => draft || positions.size
    ? positionJamGraph(automatic, i => {
      const {id} = run.nodes[i];
      return draft?.id === id ? draft : positions.get(id);
    })
    : automatic, [automatic, run.nodes, positions]);
  const layout = useMemo(() => position(), [position]);

  function saveLayout(change: LayoutAction) {
    setLayoutError(undefined);
    setPending(queue => [...queue, change]);
    writes.current = writes.current.then(async () => {
      try {
        await act(change);
      } catch (reason) {
        setLayoutError(reason instanceof Error ? reason.message : String(reason));
      } finally {
        setPending(queue => queue.filter(item => item !== change));
      }
    });
  }

  function place({id, x, y}: Placement) {
    saveLayout({kind: 'place', run: run.id, node: id, position: [x / COLUMN_PITCH, y / ROW_PITCH]});
  }
  const view = mode ?? (narrow ? 'outline' : 'canvas');
  const selectedIndex = useMemo(() => selection === null ? -1 : run.nodes.findIndex(node => node.id === selection),
    [selection, run.nodes]);
  const selected = selectedIndex < 0 ? null : selection;
  const close = useCallback(() => {
    if (inspector.current?.contains(document.activeElement)) {
      const button = root.current?.querySelector<HTMLButtonElement>(`.jam-graph-stage [data-jam-index="${selectedIndex}"]`);
      button?.focus();
    }
    choose(null);
  }, [selectedIndex]);

  useLayoutEffect(() => {
    if (narrow && selected !== null) inspector.current?.scrollIntoView({block: 'nearest'});
  }, [narrow, selected]);

  return <section className="jam-graph" ref={root} data-narrow={narrow} aria-label="Jam run graph" onKeyDown={event => {
    if (event.key === 'Escape' && selected !== null) {
      event.stopPropagation();
      close();
    }
  }}>
    <header className="jam-graph-views" role="group" aria-label="Graph view">
      <TileTabs label="Graph view" value={view} onChange={setMode}
        options={[{value: 'canvas', label: 'Canvas'}, {value: 'outline', label: 'Outline'}]} />
      {hidden > 0 && <Button label={showHistory ? 'Hide completed visits' : `Show ${hidden} completed ${hidden === 1 ? 'visit' : 'visits'}`}
        size="sm" variant="ghost" onClick={() => {
          setShowHistory(!showHistory);
          setCamera(null);
          if (showHistory && !compact.some(node => node.id === selection)) choose(null);
        }} />}
      <Button label="Reset layout" size="sm" variant="ghost" isDisabled={!positions.size} onClick={() => {
        setCamera(null);
        saveLayout({kind: 'resetLayout', run: run.id});
      }} />
      {layoutError && <span className="jam-graph-layout-error" role="alert">Couldn’t save layout: {layoutError}</span>}
    </header>
    <section className="jam-graph-stage" aria-label="Graph visualization">
      {run.nodes.length === 0 ? <p className="jam-graph-empty">This run has no nodes.</p>
        : view === 'canvas' ? <Canvas run={run} savedLayout={layout} position={position} place={place} selectedIndex={selectedIndex} choose={choose} camera={camera} setCamera={setCamera} />
        : <Outline nodes={run.nodes} selected={selected} choose={choose} />}
    </section>
    <Inspector run={run} layout={layout} selectedIndex={selectedIndex} choose={choose} inspector={inspector} close={close} />
  </section>;
}
