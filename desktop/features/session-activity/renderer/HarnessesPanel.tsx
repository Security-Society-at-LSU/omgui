import {client} from './client';
import {useCallback, useEffect, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Card} from '@astryxdesign/core/Card';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Heading, Text} from '@astryxdesign/core/Text';
import type {HarnessesOverview} from '../shared/api';
import {errorMessage} from '../../../app/shared/errorMessage';
import {harnessStatusPresentation, toneClassName} from './sessionActivityModel';
import './sessionActivity.css';

export function HarnessesPanel({shown}: {shown: boolean}) {
  const [overview, setOverview] = useState<HarnessesOverview>();
  const [loading, setLoading] = useState(false);
  const [busyId, setBusyId] = useState<string>();
  const [error, setError] = useState<string>();

  const update = useCallback(async (request: () => Promise<HarnessesOverview>, id?: string) => {
    if (id === undefined) setLoading(true);
    else setBusyId(id);
    setError(undefined);
    try {
      setOverview(await request());
    } catch (cause) {
      setError(errorMessage(cause));
    } finally {
      if (id === undefined) setLoading(false);
      else setBusyId(undefined);
    }
  }, []);

  const recheck = useCallback(() => update(() => client().harnessesOverview()), [update]);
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
        <VStack gap={2} className="harness-list">
          {overview.harnesses.map(harness => {
            const {id, label, version, isDefault, detail, executable, recoveryHint} = harness;
            const status = harnessStatusPresentation(harness.status);
            const busy = busyId === id || loading;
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
                    <Button size="sm" label={busyId === id ? 'Updating…' : 'Use'}
                      isDisabled={busy} onClick={() => void update(() => client().harnessesSetDefault(id), id)} />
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
                    <Button size="sm" label="Choose program…" isDisabled={busy}
                      tooltip={`Pick the ${label} program instead of ${harness.program} on PATH`}
                      onClick={() => void update(() => client().harnessesChooseExecutable(id), id)} />
                    {harness.configured && (
                      <Button
                        size="sm"
                        variant="ghost"
                        label="Use default"
                        isDisabled={busy}
                        onClick={() => void update(() => client().harnessesResetExecutable(id), id)}
                      />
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
