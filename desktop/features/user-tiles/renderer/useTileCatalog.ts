import {useCallback, useEffect, useRef, useState} from 'react';
import type {UserTileCatalog} from '../shared/api';
import {client} from './client';

type TileCatalog = Pick<UserTileCatalog, 'definitions' | 'unavailable' | 'notices'> & {status: 'loading' | 'ready' | 'error'};
const tileRefreshMs = 1_000;

export function useTileCatalog() {
  const [tileCatalog, setTileCatalog] = useState<TileCatalog>({status: 'loading', definitions: [], unavailable: [], notices: []});
  const tileRequest = useRef(0);
  const tileRevision = useRef<string | null>(null);

  const reloadTiles = useCallback(async () => {
    const request = ++tileRequest.current;
    try {
      const catalog = await client().userTiles(tileRevision.current);
      if (catalog && request === tileRequest.current) {
        tileRevision.current = catalog.revision;
        const {definitions, unavailable, notices} = catalog;
        setTileCatalog({status: 'ready', definitions, unavailable, notices});
      }
    } catch (error) {
      if (request === tileRequest.current) {
        tileRevision.current = null;
        setTileCatalog(current => current.status === 'error' ? current : {status: 'error', definitions: [], unavailable: [], notices: []});
      }
      throw error;
    }
  }, []);
  const retryTiles = useCallback(() => reloadTiles().catch(() => {}), [reloadTiles]);

  useEffect(() => {
    const browser = client().host === 'browser';
    const controller = new AbortController();
    const {signal} = controller;
    let timer: number | undefined;

    async function refresh() {
      if (browser && document.visibilityState !== 'visible') return;
      await retryTiles();
      if (!browser && !signal.aborted) timer = window.setTimeout(refresh, tileRefreshMs);
    }

    if (browser) {
      window.addEventListener('omgui-workspace-changed', refresh, {signal});
      window.addEventListener('focus', refresh, {signal});
      document.addEventListener('visibilitychange', refresh, {signal});
    }
    void refresh();
    return () => {
      controller.abort();
      window.clearTimeout(timer);
      tileRequest.current++;
    };
  }, [retryTiles]);
  return {tileCatalog, retryTiles, reloadTiles};
}
