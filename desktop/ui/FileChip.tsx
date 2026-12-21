import {FileIcon} from 'lucide-react';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {Token} from '@astryxdesign/core/Token';
import type {SentFile} from '../app/shared/api';

function formatFileSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(bytes < 10 * 1024 ? 1 : 0)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}

export function FileChip({name, kind, bytes, onRemove}: SentFile & {onRemove?: () => void}) {
  return <Token size="sm" label={name} icon={<Icon icon={FileIcon} size="sm" />}
    endContent={<Text type="supporting">{kind} · {formatFileSize(bytes)}</Text>}
    onRemove={onRemove} />;
}

export function AttachmentChips({attachments}: {attachments?: readonly SentFile[]}) {
  if (!attachments?.length) return null;
  return <HStack gap={1} wrap="wrap" className="sent-attachments" role="group" aria-label="Attachments">
    {attachments.map((file, index) => <FileChip key={`${file.name}:${index}`} {...file} />)}
  </HStack>;
}
