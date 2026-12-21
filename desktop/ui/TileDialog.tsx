import {createContext, useContext, useId, useImperativeHandle, useLayoutEffect, useRef, useState, type ReactNode} from 'react';
import {createPortal} from 'react-dom';
import {Dialog as WorkspaceDialog, type DialogProps} from '@astryxdesign/core/Dialog';
import {VStack} from '@astryxdesign/core/Layout';

export {DialogHeader} from '@astryxdesign/core/Dialog';

export const TileDialogHost = createContext<HTMLElement | null>(null);

export const PopupSettings = createContext<{
  local: boolean | undefined;
  save: (local: boolean) => Promise<void>;
}>({local: undefined, save: async () => {}});

export function PopupPlacementProvider({children}: {children: ReactNode}) {
  const [local, setLocal] = useState(() => {
    try { return localStorage.getItem('omgui.popup-placement') === 'tile'; }
    catch { return false; }
  });
  async function save(next: boolean) {
    localStorage.setItem('omgui.popup-placement', next ? 'tile' : 'window');
    setLocal(next);
  }
  return <PopupSettings.Provider value={{local, save}}>{children}</PopupSettings.Provider>;
}

export function tileDialogHost(target: EventTarget | null): HTMLElement | null {
  return (target as Element | null)?.closest?.<HTMLElement>('.tile-mount') ?? null;
}

type Props = Pick<DialogProps, 'isOpen' | 'onOpenChange' | 'purpose' | 'width' | 'maxHeight' | 'className'
  | 'variant' | 'children' | 'ref' | 'aria-label' | 'aria-labelledby' | 'aria-describedby'> & {padding?: 0 | 4};

type PlacementProps = Props & {host?: HTMLElement | null};

export function Dialog(props: PlacementProps) {
  return props.isOpen ? <OpenedDialog {...props} /> : null;
}

function OpenedDialog({host, ...props}: PlacementProps) {
  const inherited = useContext(TileDialogHost);
  const preference = useContext(PopupSettings);
  const [local] = useState(preference.local ?? false);
  const mount = host === undefined ? tileDialogHost(inherited) : host;
  if (!mount) return <WorkspaceDialog {...props} />;
  if (!local) return createPortal(<TileDialogHost.Provider value={null}>
    <WorkspaceDialog {...props} />
  </TileDialogHost.Provider>, mount.ownerDocument.body);
  return createPortal(<TileDialogHost.Provider value={mount}>
    <LocalDialog {...props} />
  </TileDialogHost.Provider>, mount);
}

function LocalDialog({children, ref, width = '25rem', maxHeight, padding = 4, purpose = 'info',
  className = '', isOpen, onOpenChange, ...labels}: Props) {
  const dialog = useRef<HTMLDialogElement>(null);
  const titleId = useId();
  const pressedBackdrop = useRef(false);
  useImperativeHandle(ref, () => dialog.current!, []);
  useLayoutEffect(() => {
    const element = dialog.current!;
    const opener = element.ownerDocument.activeElement as HTMLElement | null;
    const title = element.querySelector<HTMLElement>('[data-autofocus="dialog-title"]');
    if (title && !element.hasAttribute('aria-label') && !element.hasAttribute('aria-labelledby')) {
      title.id ||= titleId;
      element.setAttribute('aria-labelledby', title.id);
    }
    if (!element.contains(opener)) (title ?? element).focus({preventScroll: true});
    return () => {
      if (!element.contains(element.ownerDocument.activeElement) || !opener?.isConnected) return;
      queueMicrotask(() => {
        if (opener.ownerDocument.activeElement === opener.ownerDocument.body) opener.focus({preventScroll: true});
      });
    };
  }, [titleId]);

  return <section className="tile-dialog-layer"
    onPointerDown={event => { pressedBackdrop.current = event.target === event.currentTarget; }}
    onClick={event => {
      event.stopPropagation();
      if (purpose === 'info' && pressedBackdrop.current && event.target === event.currentTarget) onOpenChange(false);
      pressedBackdrop.current = false;
    }}>
    <dialog ref={dialog} open={isOpen} data-tile-dialog="" className={`astryx-dialog ${className}`}
      {...labels} role={purpose === 'required' ? 'alertdialog' : undefined}
      style={{width, maxHeight: typeof maxHeight === 'string' ? `min(100%, ${maxHeight})` : maxHeight}} onKeyDown={event => {
        if (event.key !== 'Escape' || event.defaultPrevented || event.nativeEvent.isComposing ||
            event.currentTarget.querySelector(':popover-open')) return;
        event.preventDefault();
        event.stopPropagation();
        if (purpose !== 'required') onOpenChange(false);
      }}>
      <VStack className="tile-dialog-content" padding={padding} gap={0} minHeight={0}>
        {children}
      </VStack>
    </dialog>
  </section>;
}
