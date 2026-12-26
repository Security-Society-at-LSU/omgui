import type {WebLinkProps} from './api';
import {type KeyboardEvent, useRef, useState} from 'react';
import {ContextMenu, ContextMenuItem, Link, Text, useAnnounce} from '@astryxdesign/core';
import {client} from './client';

function activateFocused(event: KeyboardEvent<HTMLElement>) {
  if (event.key !== 'Enter' && event.key !== ' ') return;
  event.preventDefault();
  event.stopPropagation();
  if (!event.repeat) event.currentTarget.click();
}

function copyText(owner: Document, text: string): boolean {
  const view = owner.defaultView;
  if (!view) return false;
  let written = false;
  const write = (event: ClipboardEvent) => {
    if (!event.clipboardData) return;
    event.clipboardData.setData('text/plain', text);
    event.preventDefault();
    event.stopImmediatePropagation();
    written = true;
  };
  view.addEventListener('copy', write, true);
  try {
    return owner.execCommand('copy') && written;
  } finally {
    view.removeEventListener('copy', write, true);
  }
}

export function WebLink({href, children}: WebLinkProps) {
  const anchor = useRef<HTMLAnchorElement>(null);
  const announce = useAnnounce();
  const [error, setError] = useState<string>();
  const desktop = client().host === 'desktop';

  const open = () => {
    setError(undefined);
    void client().surfacesOpenInBrowser(href).catch((failure: unknown) => {
      setError(failure instanceof Error ? failure.message : 'Could not open this link.');
    });
  };
  const copy = () => {
    const owner = anchor.current?.ownerDocument;
    const copied = owner !== undefined && copyText(owner, href);
    setError(copied ? undefined : 'Could not copy the link.');
    if (copied) announce('Link copied');
  };

  return <>
    <ContextMenu triggerAs="span" size="sm" label="Link actions"
      menuContent={<ContextMenuItem label="Copy link" onClick={copy} onKeyDown={activateFocused} />}>
      <Link ref={anchor} href={href} type="inherit" hasUnderline data-transcript-text="" tooltip={href}
        target={desktop ? undefined : '_blank'} rel={desktop ? undefined : 'noopener noreferrer'}
        onClick={desktop ? event => { event.preventDefault(); open(); } : undefined}
        onAuxClick={desktop ? event => {
          if (event.button !== 1) return;
          event.preventDefault();
          open();
        } : undefined}>{children}</Link>
    </ContextMenu>
    {error && <> <Text type="supporting" role="alert">{error}</Text></>}
  </>;
}
