import {randomBytes} from 'node:crypto';
import type {Owners} from './api';

export class OwnerTokens implements Owners {
  private readonly tokens = new WeakMap<object, string>();

  get(owner: object): string {
    let token = this.tokens.get(owner);
    if (!token) this.tokens.set(owner, token = randomBytes(16).toString('hex'));
    return token;
  }

  release(owner: object): string | undefined {
    const token = this.tokens.get(owner);
    this.tokens.delete(owner);
    return token;
  }
}
