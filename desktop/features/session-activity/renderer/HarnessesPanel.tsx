import {client} from './client';
import {useCallback, useEffect, useState} from 'react';
import {Button, Card, HStack, Heading, Spinner, Text, VStack} from '@astryxdesign/core';
import type {ActivityTone, HarnessAvailabilityStatus, HarnessesOverview} from '../shared/api';
import {toneClassName, usePanelActions} from './sessionActivityModel';
import './sessionActivity.css';

const harnessStatuses: Record<HarnessAvailabilityStatus, {readonly label: string; readonly tone: ActivityTone}> = {
  ready: {label: 'Ready', tone: 'ok'},
  notInstalled: {label: 'Not installed', tone: 'danger'},
  unreachable: {label: 'Unreachable', tone: 'warn'},
  incompatible: {label: 'Incompatible', tone: 'warn'},
  failed: {label: 'Check failed', tone: 'danger'},
  unknown: {label: 'Unchecked', tone: 'muted'},
};

export function HarnessesPanel({shown}: {shown: boolean}) {
  const [overview, setOverview] = useState<HarnessesOverview>();
  const {pending: {loading, busyId}, error, run} = usePanelActions<{loading: boolean; busyId: string}>();

  const recheck = useCallback(() => run('loading', true, async () => {
    setOverview(await client().harnessesOverview());
  }), [run]);

  useEffect(() => {
    if (shown) void recheck();
  }, [shown, recheck]);

  return (
    <section className="activity-tile" aria-label="Harnesses">
      <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
        <Heading level={2}>Harnesses</Heading>
        <Button
          size="sm"
          label={loading ? 'Rechecking…' : 'Recheck'}
          isDisabled={loading || Boolean(busyId)}
          onClick={() => void recheck()}
        />
      </HStack>
      {error && <Text type="supporting" role="alert" className="activity-error">
        {error}
      </Text>}
      {!overview && loading ? (
        <Spinner label="Checking installed harnesses…" />
      ) : !overview ? (
        <Text color="secondary">Harness diagnostics unavailable.</Text>
      ) : (
        <VStack gap={2} className="activity-list">
          {overview.harnesses.map(harness => {
            const {id, label, version, isDefault, detail, executable, recoveryHint} = harness;
            const status = harnessStatuses[harness.status];
            function action(request: () => Promise<HarnessesOverview>) {
              return {
                size: 'sm',
                isDisabled: busyId === id || Boolean(loading),
                onClick: () => void run('busyId', id, async () => {
                  setOverview(await request());
                }),
              } as const;
            }
            return (
              <Card
                key={id}
                className="harness-card"
                data-default={isDefault ? 'true' : undefined}>
                <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
                  <HStack gap={2} wrap="wrap" vAlign="center">
                    <Text weight="semibold">{label}</Text>
                    <Text type="code" color="secondary">{id}</Text>
                    <Text type="supporting" className={toneClassName(status.tone)}>
                      {status.label}
                    </Text>
                    {version && <Text type="supporting">{version}</Text>}
                  </HStack>
                  {isDefault ? (
                    <Text type="supporting" className="activity-tone-accent">
                      New sessions
                    </Text>
                  ) : (
                    <Button {...action(() => client().harnessesSetDefault(id))} label={busyId === id ? 'Updating…' : 'Use'} />
                  )}
                </HStack>

                {detail && <Text type="supporting" className="harness-diagnostic">{detail}</Text>}
                {executable && (
                  <Text type="code" color="secondary" className="harness-diagnostic">Path: {executable}</Text>
                )}
                {recoveryHint && (
                  <Text type="supporting" className="activity-tone-warn harness-diagnostic">{recoveryHint}</Text>
                )}

                {!harness.serverUrl && (
                  <HStack gap={2} wrap="wrap" vAlign="center">
                    <Button {...action(() => client().harnessesChooseExecutable(id))} label="Choose program…"
                      tooltip={`Pick the ${label} program instead of ${harness.program} on PATH`} />
                    {harness.configured && (
                      <Button {...action(() => client().harnessesResetExecutable(id))} variant="ghost" label="Use default" />
                    )}
                  </HStack>
                )}
              </Card>
            );
          })}
        </VStack>
      )}
    </section>
  );
}
