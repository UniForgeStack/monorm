/** The adapter of a typed Json field: the validator checks each value that is written and types each value that loads. */
import { registerFieldAdapter, type FieldAdapter, type ModelMeta } from "monorm";
import { JsonError, type JsonIssue } from "./index.js";

/** The functions of one generated type that this adapter uses. */
interface CheckedType {
  parse(data: unknown, options?: { shapeOnly?: boolean }): unknown;
  parseJson(text: string): unknown;
  dumpJson(value: unknown): string;
}

const attempt = (work: () => string): string | undefined => {
  try { return work(); } catch { return undefined; }
};

/** True when `value` holds a key, at any depth, that `data` lacks. */
function holdsMore(value: unknown, data: unknown): boolean {
  if (typeof value !== "object" || value === null) return false;
  if (typeof data !== "object" || data === null) return true;
  return Object.entries(value).some(([key, item]) => !Object.hasOwn(data, key) || holdsMore(item, (data as Record<string, unknown>)[key]));
}

// Strings match first, so a digit inside a string is no number.
const TOKEN = /"(?:[^"\\]|\\.)*"|-?\d+(?:\.\d+)?(?:[eE][-+]?\d+)?/g;
/** True when a whole number of the JSON text changes in a JavaScript number. The validator writes a Float with a point or an exponent. */
const losesDigits = (json: string): boolean => (json.match(TOKEN) ?? []).some((token) => /^-?\d+$/.test(token) && BigInt(token) !== BigInt(Number(token)));

/** The field adapter of one typed Json field. The type resolves at first use, so a model module can load before its types. */
export class JsonAdapter implements FieldAdapter {
  #type: CheckedType | undefined;
  constructor(readonly model: string, readonly field: string, readonly typeName: string, private readonly module: object, private readonly symbol: string) {}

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

  /**
   * The JSON text of a typed value, or `undefined` for plain JSON. A typed value is a plain object too, and an `@alias` field has another key in the JSON.
   * `parse` ignores an unknown key, so without this test a typed value loses its optional `@alias` fields.
   */
  #typedJson(type: CheckedType, value: unknown): string | undefined {
    const typed = attempt(() => type.dumpJson(value));
    if (typed === undefined) return undefined;
    const data = attempt(() => type.dumpJson(type.parse(value, { shapeOnly: true })));
    return data === undefined || holdsMore(JSON.parse(typed), JSON.parse(data)) ? typed : undefined;
  }

  validate(value: unknown): unknown {
    if (value === null) return null;
    const { type } = this;
    const json = this.#run("the value is not a valid", () => {
      const typed = this.#typedJson(type, value);
      return type.dumpJson(typed === undefined ? type.parse(value) : type.parseJson(typed));
    });
    if (losesDigits(json)) throw this.#error(`the value is not a valid ${this.typeName}: a BigInt is outside the safe integers of JavaScript, and the Json column would round it`);
    return JSON.parse(json);
  }

  prepare(): Promise<unknown> { return Promise.reject(this.#error("a typed Json value never needs prepare")); }

  decode(stored: unknown): unknown {
    if (stored === null) return null;
    const { type } = this;
    // A row that an older rule accepted must still load, so a read checks the shape only.
    return this.#run("the stored JSON does not have the shape of", () => type.parse(stored, { shapeOnly: true }));
  }
}

/** The generated-code entry for the `json.type.v1` adapter: `fields` maps a name to its options and nullability. */
export function install(model: { readonly _meta: ModelMeta }, fields: ReadonlyMap<string, { options: { type: string; module: object; symbol: string }; nullable: boolean }>): void {
  for (const [name, { options }] of fields) registerFieldAdapter(model._meta, name, new JsonAdapter(model._meta.name, name, options.type, options.module, options.symbol));
}
