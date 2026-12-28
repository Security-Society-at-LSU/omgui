import type {Request} from './request';

export type Channels<Api> = {
  [K in keyof Api & string]: Api[K] extends (...args: infer Args) => infer Result ? Request<Args, Result, K> : never;
};

export type Combined<T> = (T extends unknown ? (part: T) => void : never) extends (part: infer All) => void ? All : never;

export function combineRequests<T extends Record<string, Request<unknown[]>>[]>(...groups: T) {
  const requests: Record<string, Request<unknown[]>> = {};
  for (const group of groups) {
    for (const [name, request] of Object.entries(group)) {
      if (Object.hasOwn(requests, name)) throw new Error('Duplicate request: ' + name);
      if (name === '__proto__' || request.channel !== `omgui:${name}`) throw new Error('Invalid request: ' + name);
      requests[name] = request;
    }
  }
  return requests as Combined<T[number]>;
}
