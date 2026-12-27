/** The hooks of the shared cases. */

import type { Issue } from "vali";

/** `wrong` has the paths of the issues that each hook gives, and `ran` gets the name of each hook that ran. */
export interface Context {
  wrong: Record<string, (string | number)[][]>;
  ran: string[];
}

const hook = (name: string) => (_value: unknown, context: unknown): Issue[] | undefined => {
  const { wrong, ran } = context as Context;
  ran.push(name);
  return wrong[name]?.map((path) => ({ path, code: name, parameters: {}, message: "no" }));
};

export const first = hook("first");
export const second = hook("second");
export const item = hook("item");
export const other = hook("other");
export const label = hook("label");
export const items = hook("items");
export const both = hook("both");
export const low = hook("low");
export const whole = hook("whole");
export const last = hook("last");
export const own = hook("own");

/** Throws what the context holds. */
export const thrown = (_value: unknown, context: unknown): undefined => {
  if (context) throw (context as { error: unknown }).error;
};
