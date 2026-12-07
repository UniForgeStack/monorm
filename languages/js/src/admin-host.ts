/**
 * The host dispatch of the admin service: the one function that the native service calls for every host call.
 *
 * Each host function takes `(database, args)` and runs in `Database.bindRequest`, so it sees the transaction of
 * the request. A host function must be async and use the `database` it gets: a statement on another handle waits for a connection of its own.
 */
import type { Database } from "./db.js";
import type { NativeHostDispatch } from "./native.js";

export type HostFunction = (database: Database, args: any) => Promise<unknown>;

/** The one function that the native service calls for every host call. It answers an envelope: `{ok, value}` or `{ok: false, kind, message}`. */
export function hostDispatch(database: Database, host: Readonly<Record<string, HostFunction>>): NativeHostDispatch {
  return async (name, tx, payload, scope) => {
    try {
      const fn = host[name];
      if (fn === undefined) throw new Error(`no host function ${name}`);
      const args = JSON.parse(payload);
      const run = () => fn(database, args);
      const value =
        tx === null
          ? await run()
          : await database.bindRequest(tx, { scope: JSON.parse(scope) }, run);
      return JSON.stringify({ ok: true, value: value ?? null });
    } catch (e) {
      const error = e instanceof Error ? e : new Error(String(e));
      return JSON.stringify({ ok: false, kind: error.name, message: error.message });
    }
  };
}
