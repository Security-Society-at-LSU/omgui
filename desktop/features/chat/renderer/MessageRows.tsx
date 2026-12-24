import {memo, useLayoutEffect, useState, type ComponentType, type ReactElement, type ReactNode} from 'react';
import {
  Button, ChatMessage, ChatMessageBubble, ChatSystemMessage, HStack, Icon, Text, VStack, useClipboard,
} from '@astryxdesign/core';
import {AttachmentChips} from '../../../ui/FileChip';
import {activityHistory, currentTurnStart, isLatestNotice, latestToolIndex, type Transcript} from '../../transcript/shared/api';
import type {VoiceTurn} from '../../voice/shared/api';
import type {VoiceBlock} from '../../voice/renderer/api';
import type {SurfaceReferenceItem} from '../../surfaces/renderer/api';
import type {ThoughtStreamPolicy} from '../../theme/renderer/api';
import {useSlots} from './slots';

function CopyMessageButton({text}: {text: string}) {
  const {copy, isCopied} = useClipboard({announce: 'Message copied'});
  return <Button label="Copy message" size="sm" variant="ghost"
    icon={<Icon icon={isCopied ? 'check' : 'copy'} size="sm" />}
    onClick={() => void copy(text)} />;
}

type SourceMessageProps = Transcript['messages'][number] & {
  thoughtStream: ThoughtStreamPolicy;
  sessionId: string; autoExpandPreview: boolean; working: boolean; streaming?: boolean; surfaces?: readonly SurfaceReferenceItem[];
};

function ChatSource({anchor, children}: {anchor: string; children: ReactNode}) {
  return <VStack as="section" gap={0} tabIndex={-1} aria-label="Session Activity source"
    data-activity-chat-anchor={anchor} className="transcript-activity-source">{children}</VStack>;
}

export const Message = memo(function Message({id, sessionId, role, text, images, files, activity, thoughtStream, autoExpandPreview, working, streaming, surfaces}: SourceMessageProps) {
  const {MessageContent, ChatImage, PreviewScope, SurfaceGallery, imageColor, imageTokens} = useSlots();
  if (role === 'user') {
    let parts: ReactNode[] | undefined;
    let numberByIndex: number[] | undefined;
    let end = 0;
    if (images?.length) {
      const numbers = new Set<number>();
      for (const {number, digits, token, start} of imageTokens(text)) {
        if (digits !== String(number)) continue;
        numbers.add(number);
        (parts ??= []).push(text.slice(end, start), <mark key={start} className="composer-image-token"
          data-image-color={imageColor(number)} data-image-number={number}>{token}</mark>);
        end = start + token.length;
      }
      if (numbers.size === images.length && images.every(image => image.key)) numberByIndex = [...numbers];
    }
    return (
      <ChatMessage sender="user">
        <ChatMessageBubble className="user-bubble">
          {parts ? <Text as="p" display="block" className="sent-image-text" data-transcript-message="">{parts}{text.slice(end)}</Text>
            : text && <MessageContent role={role} text={text} />}
          <AttachmentChips attachments={files} />
          {images && images.length > 0 && <HStack gap={2} wrap="wrap" vAlign="center" className="sent-images">
            {images.map(({key, label}, index) => {
              if (!key) return <Text key={index}>{label} unavailable</Text>;
              const number = numberByIndex?.[index];
              const name = number === undefined ? label : `Image #${number}`;
              const inspector = <ChatImage key={key} name={name} session={sessionId} imageKey={key} />;
              return number === undefined ? inspector : <VStack key={key} gap={0} className="sent-image-border"
                data-image-color={imageColor(number)} data-image-number={number}>{inspector}</VStack>;
            })}
          </HStack>}
        </ChatMessageBubble>
      </ChatMessage>
    );
  }
  if (role === 'assistant') {
    return <ChatMessage sender="assistant" metadata={text ? <CopyMessageButton text={text} /> : undefined}>
      <PreviewScope.Provider value={id}>
        <MessageContent sessionId={sessionId} role={role} text={text} streaming={streaming} />
        {surfaces && sessionId && <SurfaceGallery session={sessionId} references={surfaces} />}
      </PreviewScope.Provider>
    </ChatMessage>;
  }
  const shown = thoughtStream.show(role, activity);
  if (shown === null) return null;
  const full = thoughtStream.expandAll && !!shown;
  return <MessageContent key={shown && thoughtStream.key} sessionId={sessionId} role={role} text={text} activity={shown}
    autoExpandPreview={shown && !thoughtStream.expandLatest ? full : autoExpandPreview} fullActivity={full} working={working} />;
});

const VoiceMessage = memo(function VoiceMessage({turn}: {turn: VoiceTurn}) {
  const label = <HStack gap={1} vAlign="center">
    <Icon icon="microphone" size="xsm" />
    <Text type="supporting">{turn.role === 'user' ? 'You · Voice' : 'Assistant · Voice'}</Text>
  </HStack>;
  const text = <Text as="p" display="block" className="voice-message-text" color={turn.isFinal ? 'primary' : 'secondary'}
    data-transcript-message="">{turn.text}</Text>;

  return turn.role === 'user'
    ? <ChatMessage sender="user"><ChatMessageBubble className="user-bubble">
        <VStack gap={0}>{label}{text}</VStack>
      </ChatMessageBubble></ChatMessage>
    : <ChatMessage sender="assistant" name={label}
        metadata={turn.isFinal ? <CopyMessageButton text={turn.text} /> : undefined}>{text}</ChatMessage>;
});

const VoiceHistoryBlock = memo(function VoiceHistoryBlock({block}: {block: VoiceBlock}) {
  return <>
    <ChatSystemMessage variant="divider">Live voice started</ChatSystemMessage>
    {block.turns.map(turn => <VoiceMessage key={`${turn.turn}:${turn.role}`} turn={turn} />)}
    {block.ended && <ChatSystemMessage variant="divider">Live voice ended</ChatSystemMessage>}
  </>;
});

function ActivityHistory({messages, start, end, label, sessionId, thoughtStream, working, target}: {
  messages: Transcript['messages']; start: number; end: number; label: string; sessionId: string; working: boolean;
  thoughtStream: ThoughtStreamPolicy;
  target?: ActivityChatJump;
}) {
  const [open, setOpen] = useState(false);
  useLayoutEffect(() => { if (target) setOpen(true); }, [target]);
  const rows = [];
  if (open) for (let i = start; i < end; i++) {
    const message = messages[i];
    const row = <Message key={message.id} sessionId={sessionId} {...message} thoughtStream={thoughtStream} autoExpandPreview={false}
      working={working && message.role === 'tool'} />;
    rows.push(target?.anchor === message.id ? <ChatSource key={message.id} anchor={message.id}>{row}</ChatSource> : row);
  }
  return <VStack gap={1} className="transcript-activity">
    <Button label={label} variant="ghost" size="sm" className="transcript-activity-trigger"
      icon={<Icon icon={open ? 'chevronDown' : 'chevronRight'} size="xsm" color="secondary" />}
      aria-expanded={open} onClick={() => setOpen(!open)} />
    {open && <VStack gap={4} paddingInlineStart={2}>{rows}</VStack>}
  </VStack>;
}

export interface ActivityChatJump {
  sessionId: string;
  anchor: string;
}

type Messages = Transcript['messages'];

export function prepareMessageRows(layout: Messages, {
  id, first, streamingId, working, PendingMessage, anchors, jump, jumpIndex, galleries, thoughtStream,
}: {
  id: string | null; first: number; streamingId?: string; working: boolean;
  PendingMessage: ComponentType<Messages[number]>;
  anchors?: Map<number, VoiceBlock[]>;
  jump?: ActivityChatJump; jumpIndex: number;
  galleries: ReadonlyMap<string, readonly SurfaceReferenceItem[]>;
  thoughtStream: ThoughtStreamPolicy;
}) {
  const latest = thoughtStream.expandLatest ? latestToolIndex(layout) : -1;
  const turn = currentTurnStart(layout, first);
  function appendVoice(rows: ReactElement[], start: number, end = start) {
    if (!anchors) return;
    for (let index = start; index <= end; index++) {
      const blocks = anchors.get(index);
      if (blocks) for (const block of blocks) rows.push(<VoiceHistoryBlock key={block.token} block={block} />);
    }
  }
  function appendRows(rows: ReactElement[], messages: Messages, start: number, end: number) {
    for (let index = start; index < end; index++) {
      const message = messages[index];
      if (message.role === 'sending' || message.role === 'queued') {
        rows.push(<PendingMessage key={message.id} {...message} />);
        continue;
      }
      if (!id) continue;
      const history = thoughtStream.groupHistory && activityHistory(messages, index, latest);
      if (history) {
        rows.push(<ActivityHistory key={`history:${thoughtStream.key}:${message.id}`} messages={messages} sessionId={id} thoughtStream={thoughtStream}
          start={index} {...history} working={working} target={index <= jumpIndex && jumpIndex < history.end ? jump : undefined} />);
        appendVoice(rows, index, history.end - 1);
        index = history.end - 1;
        continue;
      }
      const key = `${index === latest ? 'latest' : 'row'}:${message.id}`;
      const row = <Message key={key} sessionId={id} {...message}
        thoughtStream={index === jumpIndex ? thoughtStream.anchorPolicy : thoughtStream}
        streaming={message.id === streamingId}
        surfaces={galleries.get(message.id)}
        autoExpandPreview={index === latest || isLatestNotice(messages, index)} working={working && message.role === 'tool'} />;
      rows.push(index === jumpIndex ? <ChatSource key={key} anchor={message.id}>{row}</ChatSource> : row);
      appendVoice(rows, index);
    }
  }
  const prefix: ReactElement[] = [];
  appendVoice(prefix, first - 1);
  appendRows(prefix, layout, first, turn);
  return (messages: Messages) => {
    const rows = prefix.slice();
    appendRows(rows, messages, turn, messages.length);
    return rows;
  };
}
