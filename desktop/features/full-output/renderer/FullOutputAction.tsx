import {client} from './client';
import {useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import type {FullOutputActionProps} from './api';

const messages = {
  copying: 'Copying full output…',
  copied: 'Full output copied.',
  unavailable: 'Full output is unavailable. If you rerun the command, redirect its output to a file.',
  failed: 'Could not copy full output. Try again.',
};

function CopyFullOutput({sessionId, callId}: {sessionId: string; callId: string}) {
  const [status, setStatus] = useState<keyof typeof messages>();
  const copy = async () => {
    setStatus('copying');
    try {
      const result = await client().copyFullOutput(sessionId, callId);
      setStatus(result.status);
    } catch {
      setStatus('failed');
    }
  };
  return <HStack gap={2} wrap="wrap" vAlign="center">
    <Button size="sm" label="Copy full output" isDisabled={status === 'copying'} onClick={copy} />
    <Text type="supporting" role="status">{status && messages[status]}</Text>
  </HStack>;
}

export function FullOutputAction({sessionId, output}: FullOutputActionProps) {
  if (!sessionId || !output) return null;
  return 'callId' in output
    ? <CopyFullOutput key={JSON.stringify([sessionId, output.callId])} sessionId={sessionId} callId={output.callId} />
    : <Text type="supporting">{messages.unavailable}</Text>;
}
