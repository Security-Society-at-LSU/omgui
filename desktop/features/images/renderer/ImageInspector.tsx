import {client} from './client';
import type {ChatImageProps, ImageInspectorProps, LoadImage, ImageRequest} from './api';
import {useCallback, useEffect, useRef, useState} from 'react';
import {createPortal} from 'react-dom';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '../../../ui/TileDialog';
import {VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import type {InspectedImage} from '../shared/api';
import {pngSize} from '../shared/png';
import {MAX_PROMPT_IMAGE_BYTES} from '../../../app/shared/attachments';
const mediaTypes = {PNG: 'image/png', JPEG: 'image/jpeg', WebP: 'image/webp'} as const;

function imageBlob({bytes, format}: InspectedImage) {
  if (bytes.byteLength > MAX_PROMPT_IMAGE_BYTES || !(bytes.buffer instanceof ArrayBuffer)) {
    throw new Error('Unavailable');
  }
  return new Blob([new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength)], {type: mediaTypes[format]});
}

export function ChatImage({name, file, session, imageKey}: ChatImageProps) {
  const load = useCallback<LoadImage>(async () => {
    const bytes = file ? new Uint8Array(await file.arrayBuffer()) : await client().sentImage(session, imageKey);
    const size = bytes && pngSize(bytes);
    return bytes && size ? {bytes, ...size, format: 'PNG'} : null;
  }, [file, session, imageKey]);
  return <ImageInspector label={`Open ${name.toLowerCase()}`} alt={name} load={load} preview />;
}

async function drawImage(surface: HTMLCanvasElement, load: LoadImage, active: () => boolean, thumbnail = false) {
  const image = await load();
  if (!active()) return;
  if (!image) throw new Error('Unavailable');
  const {format, width, height} = image;
  const scale = Math.min(1, 640 / width, 400 / height);
  const bitmap = await createImageBitmap(imageBlob(image), thumbnail ? {
    resizeWidth: Math.max(1, Math.round(width * scale)),
    resizeHeight: Math.max(1, Math.round(height * scale)),
  } : undefined);
  try {
    if (!active()) return;
    if (!thumbnail) {
      const straight = bitmap.width === width && bitmap.height === height;
      const rotated = format !== 'PNG' && bitmap.width === height && bitmap.height === width;
      if (!straight && !rotated) throw new Error('Invalid dimensions');
    }
    surface.width = bitmap.width;
    surface.height = bitmap.height;
    const context = surface.getContext('2d');
    if (!context) throw new Error('No canvas context');
    context.drawImage(bitmap, 0, 0);
    return `${bitmap.width} × ${bitmap.height} · ${format}`;
  } finally {
    bitmap.close();
  }
}

function Thumbnail({load, alt}: {load: LoadImage; alt: string}) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    const surface = canvas.current!;
    let generation = 0;
    const observer = new IntersectionObserver(entries => {
      const current = ++generation;
      if (!entries[entries.length - 1].isIntersecting) {
        surface.width = surface.height = 0;
        return;
      }
      const active = () => generation === current;
      void drawImage(surface, load, active, true).then(
        () => { if (active()) setFailed(false); },
        () => { if (active()) setFailed(true); },
      );
    });
    observer.observe(surface);
    return () => {
      generation++;
      observer.disconnect();
    };
  }, [load]);
  return <>
    <canvas ref={canvas} width={0} height={0} role="img" aria-label={alt} className="sent-image-preview" />
    <Text type="supporting" color="inherit">{failed ? `Image unavailable · Retry ${alt}` : alt}</Text>
  </>;
}

function Pixels({alt, request, retry, setUnavailable}: {
  alt: string; request: ImageRequest; retry: () => void; setUnavailable: (failed: boolean) => void;
}) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const [status, setStatus] = useState('Loading image…');
  useEffect(() => {
    let active = true;
    void drawImage(canvas.current!, () => request, () => active).then(description => {
      if (!active || !description) return;
      setUnavailable(false);
      setStatus(description);
    }, () => {
      if (active) {
        setStatus(`Image unavailable: ${alt}`);
        setUnavailable(true);
      }
    });
    return () => { active = false; };
  }, [alt, request, setUnavailable]);
  return <VStack gap={2} hAlign="center">
    <canvas ref={canvas} width={0} height={0} role="img" aria-label={alt}
      style={{maxWidth: '100%', maxHeight: '60dvh', objectFit: 'contain'}} />
    <Text type="supporting" role="status">{status}</Text>
    {status.startsWith('Image unavailable:') && <Button label={`Retry ${alt}`} size="sm"
      onClick={() => { setStatus('Loading image…'); retry(); }} />}
  </VStack>;
}

export function ImageInspector({label, alt, load, preview = false}: ImageInspectorProps) {
  const [request, setRequest] = useState<ImageRequest | null>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const [unavailable, setUnavailable] = useState(false);
  const open = () => setRequest(load().catch(() => null));
  const close = (open: boolean) => { if (!open) setRequest(null); };
  return <>
    <Button ref={trigger} size="sm" className={preview ? 'sent-image-trigger' : undefined}
      label={unavailable ? `Image unavailable · Retry ${alt}` : label} onClick={open}>
      {preview ? <Thumbnail load={load} alt={alt} /> : undefined}
    </Button>
    {request && trigger.current && createPortal(<Dialog aria-label={alt} isOpen onOpenChange={close} width="fit-content" maxHeight="85dvh">
      <VStack gap={3}>
        <DialogHeader title={alt} onOpenChange={close} />
        <Pixels alt={alt} request={request} retry={open} setUnavailable={setUnavailable} />
      </VStack>
    </Dialog>, trigger.current.ownerDocument.body)}
  </>;
}
