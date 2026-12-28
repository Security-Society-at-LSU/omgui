import {dialog, type BrowserWindow} from 'electron';
import type {DesktopHandle} from '../../../app/host/api';
import {registerTerminalActions} from './terminalActions';

export {registerBrowserTerminals} from './terminalActions';

export function registerTerminal(handle: DesktopHandle, root: (session: string, project: string) => Promise<string>) {
  return registerTerminalActions<BrowserWindow>(handle, root, async (window, folder, signal) => {
    if (signal.aborted || window.isDestroyed()) return false;
    const {response} = await dialog.showMessageBox(window, {
      type: 'warning', title: 'Start a local shell?', message: 'Start a local shell in this project?',
      detail: `${folder}\n\nCommands you submit run with your user permissions, outside the chat harness.`,
      buttons: ['Cancel', 'Start shell'], defaultId: 0, cancelId: 0, noLink: true, signal,
    });
    return response === 1 && !signal.aborted && !window.isDestroyed();
  });
}
