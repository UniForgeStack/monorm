/** The Rust part, loaded once. A build for the browser replaces only this file. */

import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";

import type { Issue } from "./errors.js";

export type Mode = "strict" | "lax";

export interface NativeSchema {
  /** The number of a type, for the other methods. */
  type(name: string): number;
  parse(target: number, value: unknown, mode: Mode | undefined, shapeOnly: boolean): unknown;
  parseJson(target: number, data: string | Uint8Array, mode: Mode | undefined, shapeOnly: boolean): unknown;
  dump(target: number, value: unknown): unknown;
  dumpJson(target: number, value: unknown): string;
  jsonSchema(target: number, output: boolean): unknown;
}

export interface Native {
  readonly FORMAT: number;
  readonly Schema: new (text: string, mode: Mode, decimal: unknown, duration: unknown, error: (issues: Issue[]) => Error) => NativeSchema;
  run(program: string, args: string[]): { code: number; stdout: string; stderr: string };
}

const open = (): Native => {
  const platform = `${process.platform}-${process.arch}`;
  // This file is `dist/src/native.js` of the package.
  const path = fileURLToPath(new URL(`../../prebuilt/${platform}/vali.node`, import.meta.url));
  try {
    return createRequire(import.meta.url)(path) as Native;
  } catch (cause) {
    throw new Error(`vali has no library for ${platform} that this program can open (${path})`, { cause });
  }
};

export const native: Native = open();
