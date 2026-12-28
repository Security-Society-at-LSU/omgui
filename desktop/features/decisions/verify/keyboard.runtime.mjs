import {tileUI} from '../../../../tooling/driver/ui.mjs';
import {protocolFrames} from '../../../../tooling/driver/fixtures/journal.mjs';
import {exerciseApprovalKeys} from './approval-keys.mjs';

export {verifyJournal as verify} from '../../../../tooling/driver/fixtures/journal.mjs';

export async function run({window}) {
  return exerciseApprovalKeys(window, {...tileUI, protocolFrames});
}
