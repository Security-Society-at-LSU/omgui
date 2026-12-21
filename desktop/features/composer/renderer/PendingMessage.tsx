import {Button} from '@astryxdesign/core/Button';
import {ChatMessage, ChatMessageBubble} from '@astryxdesign/core/Chat';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import type {Transcript} from '../../transcript/shared/api';
import {useSlots} from './slots';
import {AttachmentChips} from '../../../ui/FileChip';
import {activeImages} from './promptDraft';
import {useComposer, useQueuedSubmission} from './composerContext';

export function PendingMessage({id, role, text, files}: Transcript['messages'][number]) {
  const {id: session, operations} = useComposer();
  const item = useQueuedSubmission(session, operations, id);
  const withdrawing = item?.withdrawal !== undefined;
  const draft = item?.draft;
  const {MessageContent, ChatImage} = useSlots();
  const images = draft && activeImages(draft);
  return (
    <ChatMessage sender="user">
      <ChatMessageBubble className="user-bubble queued-bubble">
        <VStack gap={1}>
          <Text type="supporting" weight="semibold">{role === 'sending' ? 'Sending…' : 'Queued · Not sent yet'}</Text>
          {text && <MessageContent role={role} text={text} />}
          {images && images.length > 0 && <HStack gap={2} wrap="wrap" className="sent-images">
            {images.map(({file, number}) => <ChatImage key={number} name={`Image #${number}`} file={file} />)}
          </HStack>}
          <AttachmentChips attachments={files} />
          {session && item && <HStack gap={1} wrap="wrap">
            <Button label="Edit" aria-label="Edit queued message" size="sm" variant="ghost"
              isDisabled={withdrawing} onClick={() => void operations.withdrawQueued(session, id, 'edit')} />
            <Button label="Cancel" aria-label="Cancel queued message" size="sm" variant="ghost"
              isDisabled={withdrawing} onClick={() => void operations.withdrawQueued(session, id, 'cancel')} />
          </HStack>}
        </VStack>
      </ChatMessageBubble>
    </ChatMessage>
  );
}
