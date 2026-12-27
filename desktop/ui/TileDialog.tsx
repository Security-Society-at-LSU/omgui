import {createContext, useContext, useId, useImperativeHandle, useLayoutEffect, useRef, useState, type ReactNode} from 'react';
import {createPortal} from 'react-dom';
import {Dialog as WorkspaceDialog, DialogHeader, type DialogProps} from '@astryxdesign/core/Dialog';
import {Button, type ButtonProps} from '@astryxdesign/core/Button';
import {HStack, VStack} from '@astryxdesign/core/Layout';

export {DialogHeader};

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

type ActionDialogProps = Pick<Props, 'width' | 'purpose' | 'children' | 'aria-label'> & {
  title: string;
  onCancel: () => void;
  cancel?: Partial<Pick<ButtonProps, 'label' | 'variant' | 'ref'>>;
  confirm: ButtonProps;
  showClose?: boolean;
  busy?: boolean;
  extraAction?: ReactNode;
};

export function ActionDialog({title, onCancel, cancel, confirm, showClose, busy = confirm.isLoading,
  extraAction, children, ...dialog}: ActionDialogProps) {
  function onOpenChange(open: boolean) {
    if (!open && !busy) onCancel();
  }

  return <Dialog aria-label={title} isOpen onOpenChange={onOpenChange} {...dialog}>
    <VStack gap={3}>
      <DialogHeader title={title} onOpenChange={showClose ? onOpenChange : undefined} />
      {children}
      <HStack gap={2} hAlign="end" wrap="wrap">
        <Button label="Cancel" variant="ghost" size={confirm.size} {...cancel} isDisabled={busy} onClick={onCancel} />
        {extraAction}
        <Button {...confirm} />
      </HStack>
    </VStack>
  </Dialog>;
}

function OpenedDialog({host, ...props}: PlacementProps) {
  const inherited = useContext(TileDialogHost);
  const preference = useContext(PopupSettings);
  const [local] = useState(preference.local ?? false);
  const mount = host === undefined ? tileDialogHost(inherited) : host;
  if (!mount) return <WorkspaceDialog {...props} />;
  return createPortal(
    <TileDialogHost.Provider value={local ? mount : null}>
      {local ? <LocalDialog {...props} /> : <WorkspaceDialog {...props} />}
    </TileDialogHost.Provider>,
    local ? mount : mount.ownerDocument.body,
  );
}

const openDialogs = new WeakMap<Element, number>();

function LocalDialog({children, ref, width = '25rem', maxHeight, padding = 4, purpose = 'info',
  className = '', isOpen, onOpenChange, ...labels}: Props) {
  const dialog = useRef<HTMLDialogElement>(null);
  const layer = useRef<HTMLElement>(null);
  const titleId = useId();
  const pressedBackdrop = useRef(false);
  useImperativeHandle(ref, () => dialog.current!, []);
  useLayoutEffect(() => {
    const mount = layer.current!.parentElement!;
    openDialogs.set(mount, (openDialogs.get(mount) ?? 0) + 1);
    mount.toggleAttribute('data-dialog-open', true);
    return () => {
      const open = openDialogs.get(mount)! - 1;
      openDialogs.set(mount, open);
      mount.toggleAttribute('data-dialog-open', open > 0);
    };
  }, []);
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

  return <section ref={layer} className="tile-dialog-layer"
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
