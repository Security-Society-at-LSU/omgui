declare const process: {readonly platform: string};

export function supportsDrivePaths() {
  return process.platform === 'win32';
}
