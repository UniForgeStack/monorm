/** The adapter of a typed Json field: the validator checks each value that is written and types each value that loads. */
import { registerFieldAdapter, type FieldAdapter, type ModelMeta } from "monorm";
import { JsonError, type JsonIssue } from "./index.js";

/** The functions of one generated type that this adapter uses. */
interface CheckedType {
  parse(data: unknown, options?: { shapeOnly?: boolean }): unknown;
  check(value: unknown): unknown;
  dumpJson(value: unknown): string;
}

// Strings match first, so a digit inside a string is no number.
const TOKEN = /"(?:[^"\\]|\\.)*"|-?\d+(?:\.\d+)?(?:[eE][-+]?\d+)?/g;
/** True when a whole number of the JSON text changes in a JavaScript number. The validator writes a Float with a point or an exponent. */
const losesDigits = (json: string): boolean => (json.match(TOKEN) ?? []).some((token) => /^-?\d+$/.test(token) && BigInt(token) !== BigInt(Number(token)));

/** The field adapter of one typed Json field. The type resolves at first use, so a model module can load before its types. */
export class JsonAdapter implements FieldAdapter {
  #type: CheckedType | undefined;
  constructor(readonly model: string, readonly field: string, readonly typeName: string, private readonly module: object, private readonly symbol: string, private readonly nullable = true) {}

  get type(): CheckedType {
    if (this.#type) return this.#type;
    const { types } = this.module as { types?: unknown };
    if (typeof types !== "object" || types === null) throw this.#error(`the module of ${this.typeName} is not a generated module of the validator`);
    const type = Object.hasOwn(types, this.symbol) ? (types as Record<string, CheckedType>)[this.symbol] : undefined;
    if (!type) throw this.#error(`the module of ${this.typeName} has no type ${this.symbol}`);
    return (this.#type = type);
  }

  #error(problem: string, issues?: readonly JsonIssue[]): JsonError {
    return new JsonError(`${this.model}.${this.field}: ${problem}`, this.model, this.field, issues);
  }

  /** The new error has no `cause`: the first error can hold the value. */
  #run<T>(problem: string, work: () => T): T {
    try { return work(); }
    catch (error) {
      const { issues, message } = (error ?? {}) as { issues?: unknown; message?: unknown };
      if (Array.isArray(issues)) throw this.#error(`${problem} ${this.typeName}: ${String(message).replaceAll("\n", "; ")}`, issues as JsonIssue[]);
      // The text of another error can hold a part of the value.
      throw this.#error(`${problem} ${this.typeName}: ${error instanceof Error ? error.constructor.name : typeof error}`);
    }
  }

  /** The checked value. A plain object is a typed value or plain JSON, and only a key of plain JSON that a field renames tells them apart. */
  #checked(type: CheckedType, value: unknown): unknown {
    try { return type.check(value); }
    catch (error) {
      const { issues } = (error ?? {}) as { issues?: unknown };
      if (!Array.isArray(issues) || !(issues as JsonIssue[]).some(({ code }) => code === "extra")) throw error;
      return type.parse(value);
    }
  }

  validate(value: unknown): unknown {
    if (value === null) return null;
    const { type } = this;
    const json = this.#run("the value is not a valid", () => type.dumpJson(this.#checked(type, value)));
    if (losesDigits(json)) throw this.#error(`the value is not a valid ${this.typeName}: a BigInt is outside the safe integers of JavaScript, and the Json column would round it`);
    return JSON.parse(json);
  }

  prepare(): Promise<unknown> { return Promise.reject(this.#error("a typed Json value never needs prepare")); }

  decode(stored: unknown): unknown {
    // The driver gives null for SQL NULL and for a JSON null; a required column has no SQL NULL.
    if (stored === null && this.nullable) return null;
    const { type } = this;
    // A row that an older rule accepted must still load, so a read checks the shape only.
    return this.#run("the stored JSON does not have the shape of", () => type.parse(stored, { shapeOnly: true }));
  }
}

/** The generated-code entry for the `json.type.v1` adapter: `fields` maps a name to its options and nullability. */
export function install(model: { readonly _meta: ModelMeta }, fields: ReadonlyMap<string, { options: { type: string; module: object; symbol: string }; nullable: boolean }>): void {
  for (const [name, { options, nullable }] of fields) registerFieldAdapter(model._meta, name, new JsonAdapter(model._meta.name, name, options.type, options.module, options.symbol, nullable));
}
