import {Activity, useId, useState, type ReactNode} from 'react';
import {VStack} from '@astryxdesign/core/Layout';
import {TileTabs} from '../../ui/TileTabs';
import {Text} from '@astryxdesign/core/Text';

export function TerminalTile({shown, detached, local, remote}: {shown: boolean; detached: boolean; local: ReactNode; remote: ReactNode}) {
  const [mode, setMode] = useState('local');
  const id = useId();

  return <VStack className="terminal-tile" width="100%" height="100%" minHeight={0} gap={0}>
    <VStack as="header" isScrollable>
      <TileTabs label="Terminal connection" value={mode} onChange={setMode} options={[
        {label: 'Local', value: 'local', panelId: id + '-local'}, {label: 'Remote', value: 'remote', panelId: id + '-remote'},
      ]} />
    </VStack>
    <VStack role="tabpanel" aria-label="Local" id={id + '-local'} minHeight={0}
      style={{flex: 1, display: mode === 'local' ? undefined : 'none'}}>
      {shown && (detached
        ? <Text role="status" color="secondary">Reattach Terminal to use a local project shell.</Text>
        : local)}
    </VStack>
    <Activity mode={shown && mode === 'remote' ? 'visible' : 'hidden'}>
      <VStack role="tabpanel" aria-label="Remote" id={id + '-remote'} minHeight={0} style={{flex: 1}}>
        {remote}
      </VStack>
    </Activity>
  </VStack>;
}
