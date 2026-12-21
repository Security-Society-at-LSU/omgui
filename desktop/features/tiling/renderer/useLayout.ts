import {client} from './client';
import {useCallback, useEffect, useLayoutEffect, useRef, useState} from 'react';
import type {LayoutState} from '../shared/api';
import {updateLayout, type LayoutAction, type LayoutSnapshot} from './model';
import {restoreLayoutSnapshot, storedLayout} from './profileLayout';

export function useLayout(profileSlug?: string) {
  const [snapshot, setSnapshot] = useState<LayoutSnapshot>();
  const sent = useRef<LayoutSnapshot>(undefined);

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      let raw: unknown;
      try {
        raw = await client().loadLayout();
      } catch {
        raw = null;
      }
      const loaded = restoreLayoutSnapshot(raw);
      if (cancelled || sent.current) return;
      sent.current = loaded;
      setSnapshot(current => current ?? loaded);
    })();
    return () => { cancelled = true; };
  }, []);

  useLayoutEffect(() => {
    if (!snapshot) return;
    if (!snapshot.profileSlug && profileSlug) {
      const bound = {...snapshot, profileSlug};
      if (snapshot === sent.current && !snapshot.dirty) sent.current = bound;
      setSnapshot(current => current === snapshot ? bound : current);
      return;
    }
    if (snapshot === sent.current) return;
    sent.current = snapshot;
    void client().saveLayout(storedLayout(snapshot)).catch(error => {
      if (sent.current === snapshot) console.warn('Could not save the pane layout.', error);
    });
  }, [snapshot, profileSlug]);

  const dispatch = useCallback((action: LayoutAction) => {
    setSnapshot(current => current && updateLayout(current, action));
  }, []);
  const replaceLayout = useCallback((layout: LayoutState, profileSlug: string) => {
    setSnapshot({layout, profileSlug, dirty: false});
  }, []);
  const markSaved = useCallback((saved: LayoutSnapshot) => {
    setSnapshot(current => current === saved && current.dirty ? {...current, dirty: false} : current);
  }, []);
  return {snapshot, dispatch, replaceLayout, markSaved};
}
