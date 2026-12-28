import {jamNoticeLabel} from '../shared/api';
import {JamPanel} from './JamPanel';
import {JamProgramReviews} from './JamProgramReviews';
import manifest from '../shared/extension.json';

export const jamExtension = {
  id: manifest.id,
  tiles: {jam: JamPanel},
  notices: {jam: jamNoticeLabel},
  slots: {'jam.reviews': JamProgramReviews},
};
