import {useRef} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {DropdownMenu, DropdownMenuItem, DropdownMenuRadioGroup, DropdownMenuRadioItem, DropdownMenuSubMenu} from '@astryxdesign/core/DropdownMenu';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {AtSign, BookOpen, Folder, Paperclip, Shield, SquareSlash} from 'lucide-react';
import {useComposer} from './composerContext';
import {InputIcon} from '../../../ui/InputIcons';
import type {ComposerControlAccess} from '../../session-controls/shared/api';

export function AttachFiles({isNonlocal, insert, mention, folder, slash, controls}: {
  isNonlocal: boolean;
  insert: (files: File[]) => Promise<void>;
  mention?: () => void;
  folder?: () => void;
  slash?: () => void;
  controls?: ComposerControlAccess;
}) {
  const {pluginMenu, openRules} = useComposer();
  const input = useRef<HTMLInputElement>(null);
  const permission = controls?.permissions;
  return <>
    <input hidden type="file" multiple ref={input} disabled={isNonlocal} aria-label="Files and photos"
      onChange={event => {
        const files = Array.from(event.target.files ?? []);
        event.target.value = '';
        void insert(files);
      }} />
    <DropdownMenu placement="above" alignment="start" menuWidth="min(17rem, 92vw)"
      renderTrigger={trigger => <Button {...trigger} label="Add" tooltip="Add" size="sm" variant="ghost" isIconOnly
        className="composer-add" aria-description={permission ? `Permissions: ${permission.label}` : undefined}
        icon={<InputIcon name="plus" />} />}>
      {!isNonlocal && <DropdownMenuItem label="Add files or photos" icon={Paperclip} onClick={() => input.current?.click()} />}
      {!isNonlocal && folder && <DropdownMenuItem label="Add folder" icon={Folder} onClick={folder} />}
      {mention && <DropdownMenuItem label="Mention file" icon={AtSign} onClick={mention} />}
      {slash && <DropdownMenuItem label="Slash commands" icon={SquareSlash} onClick={() => requestAnimationFrame(slash)} />}
      {!isNonlocal && pluginMenu}
      <DropdownMenuItem label="Rules" icon={BookOpen} onClick={openRules} />
      {permission && <DropdownMenuSubMenu icon={Shield} menuWidth="min(20rem, 92vw)"
        isDisabled={controls.disabled || Boolean(permission.locked)} description={permission.locked}
        label={<HStack gap={2} width="100%" hAlign="between" vAlign="center">
          <Text type="inherit">Permissions</Text>
          <Text type="inherit" color="secondary" maxLines={1}>{permission.label}</Text>
        </HStack>}>
        <DropdownMenuRadioGroup className="composer-permission-options" label="Permissions" value={permission.value}
          onChange={value => void controls.select('permission', value)}>
          {permission.options.map(item => <DropdownMenuRadioItem key={item.value}
            value={item.value} label={item.label} description={item.description}
            endContent={item.value === permission.value && <Icon icon="check" size="sm" color="blue" />} />)}
        </DropdownMenuRadioGroup>
      </DropdownMenuSubMenu>}
    </DropdownMenu>
  </>;
}
