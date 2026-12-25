import './surfacePreview.css';
import {
  useEffect,
  useRef,
  useState,
  type CSSProperties,
} from 'react';
import {Button, HStack, Icon, Text, VStack} from '@astryxdesign/core';
import {FileText, Globe, Image, LayoutPanelLeft, Monitor} from 'lucide-react';
import type {SurfacePreview} from '../shared/api';
import {drawPicture} from './drawPicture';

const KIND_ICONS = {
  image: Image,
  document: FileText,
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

  const unavailable = state === 'unavailable';
  const spacing = unavailable ? 3 : 2;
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
      {!unavailable && (
        <Text type="inherit" display="block" className="surface-preview-frame"
          style={{'--surface-preview-ratio': String(ratio)} as CSSProperties}>
          {ready && <canvas ref={canvasRef} className="surface-preview-canvas" aria-hidden="true" />}
          {badge && (
            <HStack as="span" align="center" gap={1} paddingBlock={0.5} paddingInline={2}
              className="surface-preview-badge" data-badge={live ? 'live' : 'pages'}>
              {live && <span className="surface-preview-live-dot" aria-hidden="true" />}
              {badge}
            </HStack>
          )}
        </Text>
      )}
      <HStack as="span" className="surface-preview-caption" align="center"
        gap={spacing} paddingBlock={spacing} paddingInline={3}>
        <Icon icon={KIND_ICONS[kind]} size={unavailable ? 'lg' : 'sm'} color="secondary" style={{strokeWidth: 1.75}} />
        <VStack as="span" className="surface-preview-text">
          <HStack as="span" className="surface-preview-headline" gap={2}>
            <Text type="supporting" color="primary" weight="semibold" maxLines={1} className="surface-preview-name">
              {name}
            </Text>
            {metaText && <Text type="supporting" className="surface-preview-meta">{metaText}</Text>}
          </HStack>
          {showDescription && (
            <Text type="supporting" maxLines={1} hasTruncateTooltip={false}>
              <span title={description}>{description}</span>
            </Text>
          )}
        </VStack>
        <HStack as="span" className="surface-preview-open" align="center" gap={1}>
          <Text type="supporting" className="surface-preview-open-label">Open in Surfaces</Text>
          <Icon icon="externalLink" size="xsm" color="secondary" />
        </HStack>
      </HStack>
    </Button>
  );
}
