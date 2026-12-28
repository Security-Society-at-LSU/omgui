import type {BrowserWindow, MessageBoxOptions, MessageBoxReturnValue} from 'electron';
import type {Request} from '../shared/request';

export interface Confirmation {title: string; message: string; detail: string; button: string}
export type ShowConfirmation = (window: BrowserWindow, options: MessageBoxOptions) => Promise<MessageBoxReturnValue>;

export function windowDialogs(busy: string, show: ShowConfirmation) {
  const prompting = new WeakSet<BrowserWindow>();
  async function run<T, R>(window: BrowserWindow, open: () => Promise<T>, select: (answer: T) => R, canceled: R): Promise<R> {
    if (prompting.has(window)) throw new Error(busy);
    prompting.add(window);
    try {
      const frame = window.webContents.mainFrame;
      const result = select(await open());
      if (!result || window.isDestroyed() || window.webContents.isDestroyed() || window.webContents.mainFrame !== frame) return canceled;
      return result;
    } finally {
      prompting.delete(window);
    }
  }
  return {
    prompt<T extends object>(window: BrowserWindow, open: () => Promise<T>) {
      return run<T, T | null>(window, open, answer => answer, null);
    },
    confirm(window: BrowserWindow, {title, message, detail, button}: Confirmation) {
      return run(window, () => show(window, {
        type: 'warning', title, message, detail,
        buttons: ['Cancel', button], defaultId: 0, cancelId: 0, noLink: true,
      }), answer => answer.response === 1, false);
    },
  };
}

export type ClientHandle<Owner extends object = object> = <Args extends unknown[], Result extends Promise<unknown>>(
  request: Request<Args, Result>,
  run: (owner: Owner, ...args: Args) => NoInfer<Result>,
) => void;

type ActionEffect = 'workspace' | 'harnesses' | 'switchProfile' | 'snapshotProfile' | 'deleteProfile';

export type ActionPolicy<Args extends unknown[]> = {effect: 'network'; web?: never} | {
  web: (client: object, ...args: Args) => Promise<unknown>;
  effect?: never;
} | {
  web?: true | {desktopOnly: (...args: Args) => boolean};
  effect?: ActionEffect | ((...args: Args) => 'harnesses' | undefined);
};

export type DesktopHandle = <Args extends unknown[], Result extends Promise<unknown>>(
  request: Request<Args, Result>,
  run: (window: BrowserWindow, ...args: Args) => NoInfer<Result>,
  policy?: ActionPolicy<NoInfer<Args>>,
) => void;

export function browserActions(window: () => BrowserWindow, prepareSwitch: () => void,
  complete: (change: ActionEffect | undefined, result: unknown, key: unknown) => void) {
  const handlers = new Map<string, (client: object, args: unknown[]) => Promise<unknown>>();
  function register<A extends unknown[]>(request: Request<A>, run: (client: object, ...args: A) => Promise<unknown>) {
    if (handlers.has(request.channel)) throw new Error('Duplicate browser operation: ' + request.channel);
    handlers.set(request.channel, (client, args) => run(client, ...request.parse(args)));
  }
  return {
    register,
    share<A extends unknown[]>(request: Request<A>, run: (window: BrowserWindow, ...args: A) => Promise<unknown>, policy?: ActionPolicy<A>) {
      const web = policy?.web;
      const effect = policy?.effect;
      if (typeof web === 'function') {
        if (effect !== undefined) throw new Error('An alternate browser handler cannot bypass operation effects.');
        register(request, web);
        return run;
      }
      const execute = !effect || effect === 'network' ? run : async (owner: BrowserWindow, ...args: A) => {
        if (effect === 'switchProfile') prepareSwitch();
        const result = await run(owner, ...args);
        const change = typeof effect === 'function' ? effect(...args) : effect;
        complete(change, result, args[0]);
        return result;
      };
      if (web) register(request, (_client, ...args) => {
        if (web !== true && web.desktopOnly(...args)) throw new Error('Make this change on the desktop computer to confirm it.');
        return execute(window(), ...args);
      });
      return execute;
    },
    async invoke(client: object, channel: string, args: unknown[]) {
      const handler = handlers.get(channel);
      if (!handler) throw new Error('This action requires the desktop app.');
      return handler(client, args);
    },
  };
}

export function watchMainRenderer(window: BrowserWindow, release: {
  accounts(window: BrowserWindow): void;
  profiles(id: number): void;
  terminal(window: BrowserWindow): void;
  voice(window: BrowserWindow): void;
  notes(): void;
}) {
  const contents = window.webContents;
  const id = contents.id;
  const destroyed = () => {
    release.terminal(window);
    release.voice(window);
    release.accounts(window);
  };
  const closed = () => {
    release.profiles(id);
    release.notes();
  };
  const reset = () => { closed(); destroyed(); };
  window.once('closed', closed);
  contents.once('destroyed', destroyed);
  contents.on('render-process-gone', reset);
  contents.on('did-start-navigation', event => {
    if (!event.isMainFrame) return;
    if (!event.isSameDocument) return reset();
    release.profiles(id);
    release.accounts(window);
  });
}
