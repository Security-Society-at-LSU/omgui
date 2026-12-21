import {useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {DropdownMenu, DropdownMenuDivider, DropdownMenuItem, DropdownMenuSubMenu} from '@astryxdesign/core/DropdownMenu';
import {useClipboard} from '@astryxdesign/core/hooks';
import {Icon} from '@astryxdesign/core/Icon';
import {Heading} from '@astryxdesign/core/Text';
import {CornerUpRight, GitFork, Pencil, Pin, PinOff, Trash2} from 'lucide-react';
import type {SessionRow} from '../../../app/shared/api';
import {sessionTitle} from '../shared/api';
import type {SessionAction, SessionActionDialogProps} from './api';
import {SessionActionDialog} from './SessionActionDialog';

interface Props {
  row: SessionRow;
  cwd?: string;
  branch?: string;
  pinned?: boolean;
  onPin: (id: string, pinned: boolean) => Promise<void>;
  onChanged: SessionActionDialogProps['onChanged'];
  onOpen: (tile: 'session' | 'files' | 'terminal' | 'diff' | 'session-activity') => void;
}

export function SessionTitleMenu({row, cwd, branch, pinned, onPin, onChanged, onOpen}: Props) {
  const [action, setAction] = useState<SessionAction>();
  const {copy} = useClipboard({announce: 'Copied'});
  const title = sessionTitle(row);
  return <>
    <Heading level={1} className="chat-title" maxLines={1}>{title}</Heading>
    <DropdownMenu placement="below" alignment="start" menuWidth="min(16rem, 90vw)"
      renderTrigger={trigger => (
        <Button {...trigger} variant="ghost" label="Session actions" size="sm" isIconOnly
          tooltip="Session actions" icon={<Icon icon="moreHorizontal" />} />
      )}>
      <DropdownMenuItem label="Rename" icon={Pencil} onClick={() => setAction({kind: 'rename', row})} />
      <DropdownMenuItem label={pinned ? 'Unpin' : 'Pin'} icon={pinned ? PinOff : Pin} isDisabled={pinned === undefined}
        onClick={() => void onPin(row.id, !pinned)} />
      <DropdownMenuItem label="Fork…" icon={GitFork} onClick={() => onOpen('session')} />
      <DropdownMenuSubMenu label="Copy" icon="copy">
        <DropdownMenuItem label="Title" onClick={() => void copy(title)} />
        {cwd && <DropdownMenuItem label="Folder path" onClick={() => void copy(cwd)} />}
        {branch && <DropdownMenuItem label="Branch" onClick={() => void copy(branch)} />}
        <DropdownMenuItem label="Session ID" onClick={() => void copy(row.id)} />
      </DropdownMenuSubMenu>
      <DropdownMenuItem label="Delete" variant="destructive" icon={Trash2} onClick={() => setAction({kind: 'delete', row})} />
      <DropdownMenuDivider />
      <DropdownMenuSubMenu label="Open in" icon={CornerUpRight}>
        <DropdownMenuItem label="Session activity" onClick={() => onOpen('session-activity')} />
        {row.project && <DropdownMenuItem label="Files" onClick={() => onOpen('files')} />}
        {row.project && <DropdownMenuItem label="Terminal" onClick={() => onOpen('terminal')} />}
        {row.project && <DropdownMenuItem label="Diff" onClick={() => onOpen('diff')} />}
      </DropdownMenuSubMenu>
    </DropdownMenu>
    {action && <SessionActionDialog action={action} onChanged={onChanged} onClose={() => setAction(undefined)} />}
  </>;
}
