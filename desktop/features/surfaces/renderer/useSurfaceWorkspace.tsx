import {useCallback, useEffect, useMemo, useState, type RefObject} from 'react';
import {Button, HStack, Text, VStack} from '@astryxdesign/core';
import {Dialog} from '../../../ui/TileDialog';
import {SurfacesTile} from './SurfacesTile';
import {SurfaceSelections, type SurfaceWorkbench} from './surfacesModel';

export function useSurfaceWorkspace<T extends string>(id: string | null, selection: RefObject<string | null>,
  workbench: RefObject<SurfaceWorkbench<T> | null>) {
  const [surfaceRequest, setSurfaceRequest] = useState<ReturnType<SurfaceSelections['reveal']>>();
  const selections = useMemo(() => new SurfaceSelections(), [id]);
  const [active, setActive] = useState<ReadonlySet<string>>(() => new Set());
  const onActive = useCallback((instance: string, uri: string | null) => {
    setActive(selections.update(instance, uri));
  }, [selections]);
  const request = surfaceRequest?.session === id ? surfaceRequest : undefined;
  useEffect(() => { setSurfaceRequest(undefined); }, [id]);
  const chatSurfaces = useMemo(() => ({
    session: id, active,
    reveal(session: string, uri: string) {
      if (selection.current !== session) return;
      setSurfaceRequest(selections.reveal(workbench.current, session, uri));
    },
  }), [id, active, selections, selection, workbench]);
  const tileRequest = request?.overlay ? undefined : request;
  const surfaces = useCallback(({instance, shown, detached}: {instance: string; shown: boolean; detached: boolean}) => (
    <SurfacesTile sessionId={id} isVisible={shown} isDetached={detached}
      instance={instance} request={tileRequest?.forTile(instance, shown)} onActive={onActive} />
  ), [id, tileRequest, onActive]);
  return {
    chatSurfaces,
    surfaces,
    overlay: request?.overlay && <Dialog aria-label="Surfaces" isOpen variant="fullscreen" padding={0}
    onOpenChange={open => { if (!open) setSurfaceRequest(undefined); }}>
    <VStack gap={0} height="100%" minHeight={0}>
      <HStack gap={2} align="center" padding={2}>
        <Button label="Back to chat" variant="ghost" onClick={() => setSurfaceRequest(undefined)} />
        <Text weight="semibold">Surfaces</Text>
      </HStack>
      <SurfacesTile sessionId={id} isVisible isDetached={false} request={request} />
    </VStack>
  </Dialog>,
  };
}
