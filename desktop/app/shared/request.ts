declare const result: unique symbol;

export interface Request<Args extends unknown[], Result = unknown, Name extends string = string> {
  readonly [result]?: Result;
  channel: `omgui:${Name}`;
  activation?: string;
  gesture?: string;
  authorize?(args: Args, hasGesture: (action: string) => boolean): void;
  parse(args: readonly unknown[]): Args;
}

type Definition<Args extends unknown[], Result> = [
  arity: Args['length'] | null,
  parse: Request<Args>['parse'],
  authorize?: Request<Args>['authorize'],
] & {readonly [result]?: Result};

export type Definitions<Api> = {
  [K in keyof Api]: Api[K] extends (...args: infer Args) => infer Result ? Definition<Args, Result> : never;
};

export type ApiFor<Requests> = {
  [K in keyof Requests]: Requests[K] extends Request<infer Args, infer Result> ? (...args: Args) => Result : never;
};

export function request<Reply, Args extends unknown[] = []>(...definition: Definition<Args, Promise<Reply>>) {
  return definition;
}

export function requestsFor<Api extends Record<keyof Api, (...args: never[]) => unknown> = {}>() {
  return function <const D extends (keyof Api extends never ? Record<string, Definition<unknown[], unknown>> : Definitions<Api>)>(
    definitions: D & (keyof Api extends never ? unknown : Record<Exclude<keyof D, keyof Api>, never>),
    policy?: {
      activation?: Partial<Record<keyof D, string>>;
      gesture?: Partial<Record<keyof D, string>>;
    },
  ) {
    const requests: Record<string, Request<unknown[]>> = {};
    for (const name of Object.keys(definitions) as (keyof D & string)[]) {
      const [arity, parse, authorize] = definitions[name];
      if (name === '__proto__') throw new Error('Invalid request: ' + name);
      const channel = `omgui:${name}` as const;
      const activation = policy?.activation?.[name];
      const gesture = policy?.gesture?.[name];
      requests[name] = {
        channel, activation, gesture, authorize,
        parse: arity === null ? parse : args => {
          if (args.length !== arity) throw new TypeError(`${name} expects ${arity} arguments`);
          return parse(args);
        },
      };
    }
    return requests as {
      [K in keyof D & string]: Request<ReturnType<D[K][1]>,
        K extends keyof Api ? ReturnType<Api[K]> : D[K] extends Definition<unknown[], infer R> ? R : never, K>;
    };
  };
}

export const defineRequests = requestsFor();
