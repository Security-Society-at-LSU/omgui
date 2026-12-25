import {useCallback, useState} from 'react';

export function usePaneSlot(onAttachmentChange?: (attached: boolean) => void) {
  const [host] = useState(() => document.createElement('div'));
  const attach = useCallback((slot: HTMLElement | null) => {
    if (!slot) return;
    slot.appendChild(host);
    onAttachmentChange?.(true);
    return () => {
      if (host.parentNode !== slot) return;
      host.remove();
      onAttachmentChange?.(false);
    };
  }, [host, onAttachmentChange]);
  return {host, attach};
}
