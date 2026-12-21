import './surfacePreview.css';
import {useEffect, useRef, useState, type CSSProperties, type SVGProps} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {Text} from '@astryxdesign/core/Text';
import {Globe, Image, LayoutPanelLeft, Monitor} from 'lucide-react';
import type {SurfacePreview} from '../shared/api';
import {drawPicture} from './drawPicture';

function DocumentKindIcon(props: SVGProps<SVGSVGElement>) {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeLinecap="round" strokeLinejoin="round" {...props}>
      <path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z" />
      <path d="M14 2v4a2 2 0 0 0 2 2h4" />
      <path d="M10 9H8 M16 13H8 M16 17H8" />
    </svg>
  );
}

const KIND_ICONS = {
  image: Image,
  document: DocumentKindIcon,
  browser: Globe,
  desktop: Monitor,
  surface: LayoutPanelLeft,
};

const DEFAULT_RATIO = 16 / 10;
const MIN_RATIO = 0.75;
const MAX_RATIO = 2.4;

function formatMeta({width, height, pages}: SurfacePreview, kind: keyof typeof KIND_ICONS) {
  if (kind !== 'image' && pages > 0) return `${pages} ${pages === 1 ? 'page' : 'pages'}`;
  return kind === 'image' || (width > 0 && height > 0) ? `${width} × ${height}` : null;
}

export function SurfacePreviewCard({name, description, kind, preview, active, busy, onOpen}: {
  name: string;
  description?: string;
  kind: keyof typeof KIND_ICONS;
  preview: SurfacePreview | null | undefined;
  active: boolean;
  busy: boolean;
  onOpen: () => void;
}) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const [failedPreview, setFailedPreview] = useState<SurfacePreview | null>(null);
  const ready = preview === failedPreview ? null : preview;
  const state = ready === undefined ? 'loading' : ready ? 'ready' : 'unavailable';

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!ready || !canvas) return;
    const controller = new AbortController();
    const {signal} = controller;
    void drawPicture(canvas, ready.data, 'image/png', {signal, clear: true}).catch(() => false).then(drawn => {
      if (!drawn && !signal.aborted) setFailedPreview(ready);
    });
    return () => controller.abort();
  }, [ready]);

  const showDescription = description && description !== name;
  const accessibleLabel = showDescription ? `Open ${name} — ${description}` : `Open ${name}`;
  const metaText = ready && formatMeta(ready, kind);
  const live = ready && (kind === 'browser' || kind === 'desktop') && ready.uri !== null;
  const badge = live ? 'Live' : ready && ready.pages > 1 ? `${ready.pages} pages` : null;
  const ratio = ready && ready.width > 0 && ready.height > 0
    ? Math.min(MAX_RATIO, Math.max(MIN_RATIO, ready.width / ready.height)) : DEFAULT_RATIO;

  return (
    <Button
      variant="ghost"
      className="surface-preview-card"
      label={accessibleLabel}
      onClick={onOpen}
      aria-disabled={busy || undefined}
      data-kind={kind}
      data-active={active}
      data-busy={busy}
      data-state={state}
    >
      <span className="surface-preview-body" style={{'--surface-preview-ratio': String(ratio)} as CSSProperties}>
        {state !== 'unavailable' && (
          <span className="surface-preview-frame">
            {ready && <canvas ref={canvasRef} className="surface-preview-canvas" aria-hidden="true" />}
            {badge && <span className="surface-preview-badge" data-badge={live ? 'live' : 'pages'}>
              {live && <span className="surface-preview-live-dot" aria-hidden="true" />}
              {badge}
            </span>}
          </span>
        )}
        <span className="surface-preview-caption">
          <span className="surface-preview-icon" aria-hidden="true">
            <Icon icon={KIND_ICONS[kind]} color="secondary" style={{strokeWidth: 1.75}} />
          </span>
          <span className="surface-preview-text">
            <span className="surface-preview-headline">
              <span className="surface-preview-name">{name}</span>
              {metaText && (
                <span className="surface-preview-meta">
                  <Text type="supporting" color="secondary">{metaText}</Text>
                </span>
              )}
            </span>
            {showDescription && (
              <span className="surface-preview-description" title={description}>
                <Text type="supporting" color="secondary">{description}</Text>
              </span>
            )}
          </span>
          <span className="surface-preview-open">
            <span className="surface-preview-open-label">
              <Text type="supporting" color="secondary">Open in Surfaces</Text>
            </span>
            <Icon icon="externalLink" size="xsm" color="secondary" />
          </span>
        </span>
      </span>
    </Button>
  );
}
