/** The Rust part, loaded once. A build for the browser replaces only this file. */

import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";

import type { Issue } from "./errors.js";

/** The name of the package and of its command. */
export const TOOL = "vali";

export type Mode = "strict" | "lax";

/** What a type with no `@@extra` does with an unknown key. */
export type Extra = "ignore" | "forbid";

/** What the Rust part uses in a call. It holds none of it after the call, so that the collector can free the hooks. */
export type Host = readonly [
  decimal: unknown,
  duration: unknown,
  error: (issues: Issue[]) => Error,
  callHook: (name: string, value: unknown, context: unknown) => Issue[],
  decimalText: symbol,
];

export interface NativeSchema {
  /** The number of a type, for the other methods. */
  type(name: string): number;
  parse(host: Host, target: number, value: unknown, mode: Mode | undefined, shapeOnly: boolean, context: unknown): unknown;
  check(host: Host, target: number, value: unknown, mode: Mode | undefined, shapeOnly: boolean, context: unknown): unknown;
  parseJson(host: Host, target: number, data: string | Uint8Array, mode: Mode | undefined, shapeOnly: boolean, context: unknown): unknown;
  dump(host: Host, target: number, value: unknown): unknown;
  dumpJson(host: Host, target: number, value: unknown): string;
  jsonSchema(host: Host, target: number, output: boolean, openapi: boolean, draft: string): unknown;
}

export interface Native {
  readonly FORMAT: number;
  readonly MAX_ISSUES: number;
  readonly Schema: new (text: string, mode: Mode, extra: Extra, imports?: readonly string[]) => NativeSchema;
  /** The microseconds of the text of a duration, and nothing for another text. */
  duration(text: string): bigint | null;
  run(program: string, args: string[]): { code: number; stdout: string; stderr: string };
}

const open = (): Native => {
  const platform = `${process.platform}-${process.arch}`;
  // This file is `dist/src/native.js` of the package.
  const path = fileURLToPath(new URL(`../../prebuilt/${platform}/${TOOL}.node`, import.meta.url));
  try {
    return createRequire(import.meta.url)(path) as Native;
  } catch (cause) {
    throw new Error(`${TOOL} has no library for ${platform} that this program can open (${path})`, { cause });
  }
};

export const native: Native = open();
