import {exerciseLiveTools} from './live-tools.mjs';
export {before, verify} from './live-tools.mjs';

export async function run(context) {
  return exerciseLiveTools(context, 'command');
}
