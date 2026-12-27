export const supportsWindowOpacity = process.platform !== 'linux';
export const supportsSystemBackdrop = process.platform === 'win32';
export const usesTitleBarOverlay = process.platform === 'linux' || process.platform === 'win32';
export const titleBarOptions = usesTitleBarOverlay ? {titleBarStyle: 'hidden', titleBarOverlay: true} as const : {};
