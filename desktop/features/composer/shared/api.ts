import type {PromptFile, DeliveryOutcome, SendOutcome} from '../../../app/shared/api';
import type {BusySendMode, ComposerGlowSettings} from '../../preferences/shared/api';

export interface ComposerApi {
  send(id: string, text: string, images?: Uint8Array[], mode?: BusySendMode, files?: PromptFile[], turn?: string): Promise<SendOutcome>;
  awaitDelivery(id: string, receipt: string): Promise<DeliveryOutcome>;
  withdrawQueuedMessage(id: string, receipt: string): Promise<void>;
  interrupt(id: string): Promise<void>;
  reconnectSession(id: string): Promise<void>;
}

export type Spectrum = {level: number; low: number; mid: number; high: number};
export interface VoiceSignal {
  sample(source: ComposerGlowSettings['source']): Spectrum;
}
