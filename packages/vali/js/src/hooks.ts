import type { Issue } from "./errors.js";
import { native } from "./native.js";

/** `never`, because each hook takes the type of its own value. */
export interface Hooks {
  readonly [name: string]: (value: never, context: unknown) => unknown;
}

/** The function that calls a hook by its name. It reads the function at each call, because the module of the hooks can import the generated one. */
export const caller = (hooks: Hooks) => (name: string, value: unknown, context: unknown): Issue[] => read(name, hooks[name]!(value as never, context));

const read = (name: string, result: unknown): Issue[] => {
  if (result === undefined || result === null) return [];
  const { then, [Symbol.iterator]: iterator } = result as { then?: unknown; [Symbol.iterator]?: unknown };
  if (typeof then === "function") {
    // The error below is the one to see, and not a rejection that nothing handles.
    Promise.resolve(result).catch(() => {});
    throw new TypeError(`the hook \`${name}\` gave a promise: a hook must be synchronous`);
  }
  if (typeof result === "string" || typeof iterator !== "function") throw new TypeError(`the hook \`${name}\` must give nothing or a list of issues`);
  const issues: Issue[] = [];
  for (const issue of result as Iterable<unknown>) {
    issues.push(copy(name, issue));
    // An error has no more issues, and an iterable can have no end.
    if (issues.length === native.MAX_ISSUES) break;
  }
  return issues;
};

/** The regular expression finds a surrogate with no partner, which no key of JSON has. */
const isPart = (part: unknown) => (typeof part === "string" ? !/\p{Surrogate}/u.test(part) : Number.isSafeInteger(part) && (part as number) >= 0);

/** A new object, because the caller changes the path. */
const copy = (name: string, issue: unknown): Issue => {
  const { path, code, parameters, message } = (issue ?? {}) as Partial<Issue>;
  // `Array.from` also gives the holes, which `every` skips.
  if (!Array.isArray(path) || !Array.from(path).every(isPart)) throw new TypeError(`the hook \`${name}\`: the path of an issue must be an array of names and indexes`);
  if (typeof code !== "string" || typeof parameters !== "object" || parameters === null || Array.isArray(parameters) || typeof message !== "string") {
    throw new TypeError(`the hook \`${name}\`: an issue must have a string as its code, an object as its parameters and a string as its message`);
  }
  return { path: [...path], code, parameters, message };
};
