import { Decimal } from "decimal.js";

import { Duration } from "./duration.js";
import { type Issue, ValidationError } from "./errors.js";
import { caller, type Hooks } from "./hooks.js";
import { native, TOOL, type Host, type Mode, type Extra, type NativeSchema } from "./native.js";
import type { StandardJSONSchemaV1, StandardSchemaV1 } from "./standard.js";

export type JsonValue = string | number | boolean | null | JsonValue[] | { [key: string]: JsonValue };

export interface ParseOptions {
  /** Replaces the mode of the settings for this call. */
  readonly mode?: Mode | undefined;
  /** Check the types, but not the rules. */
  readonly shapeOnly?: boolean | undefined;
  /** The second argument of each hook. */
  readonly context?: unknown;
}

export interface JsonSchemaOptions {
  /** The schema of what `dumpJson` gives, and not of what `parseJson` takes. */
  readonly output?: boolean | undefined;
  /** Add the OpenAPI `discriminator` of a union. Ajv in its strict mode refuses this keyword. */
  readonly openapi?: boolean | undefined;
  /** `draft-2020-12` when it is absent. Another text throws an error. */
  readonly target?: "draft-2020-12" | "draft-07" | undefined;
}

/** A rule that JSON Schema cannot hold. */
export interface Gap {
  readonly typeName: string;
  /** `null` for a rule of the whole type. */
  readonly field: string | null;
  readonly rule: string;
  readonly reason: string;
}

/** The `~standard` of a type. `validate` is synchronous, and gives the issues of `vali`. */
export interface StandardProps<T, I> extends StandardSchemaV1.Props<I, T>, StandardJSONSchemaV1.Props<I, T> {
  /** `parse` that gives the issues and throws no `ValidationError`. `libraryOptions` can have `mode` and `context`. */
  readonly validate: (value: unknown, options?: StandardSchemaV1.Options) => { readonly value: T; readonly issues?: undefined } | { readonly issues: readonly Issue[] };
}

/**
 * The functions of one type of the schema. Each works on its own too: `list.map(User.parse)`.
 * `I` is the type of the data that `parse` takes.
 */
export interface Type<T, I = T> {
  readonly name: string;
  /** The type as a Standard Schema, for a library that takes one. */
  readonly "~standard": StandardProps<T, I>;
  /** Reads the keys of the JSON, runs all rules and gives a new value. The number is the index of `map`, and has no effect. */
  parse(this: void, value: unknown, options?: ParseOptions | number): T;
  /** `parse` of a value with the names of the fields, such as a value that `parse` gave and your code changed. */
  check(this: void, value: T, options?: ParseOptions | number): T;
  parseJson(this: void, text: string | Uint8Array, options?: ParseOptions | number): T;
  /** The keys of the JSON with the values of JavaScript. Checks the types, but not the rules. */
  dump(this: void, value: T): unknown;
  dumpJson(this: void, value: T): string;
  jsonSchema(this: void, options?: JsonSchemaOptions): { schema: { [key: string]: JsonValue }; gaps: Gap[] };
}

/** What a generated module gives to `load`. */
export interface GeneratedModule {
  readonly format: number;
  readonly mode: Mode;
  /** `ignore` when it is absent. */
  readonly extra?: Extra;
  /** The built-in names that the schema has with no `std.`; all of them when it is absent. */
  readonly imports?: readonly string[];
  readonly schema: string;
  /** The functions of the hooks, by their names. */
  readonly hooks?: Hooks;
}

/** The text of a `Decimal` with zeros at the end. It is in the registry, so that two copies of this package share it. */
const DECIMAL_TEXT = Symbol.for("vali.decimal.text");

const read = (options: ParseOptions | number | undefined): ParseOptions => {
  if (options === undefined || typeof options === "number") return {};
  if (typeof options !== "object" || options === null) throw new TypeError("the options must be an object, such as { mode: \"lax\" }");
  const { mode } = options;
  if (mode !== undefined && mode !== "strict" && mode !== "lax") throw new TypeError("the mode must be \"strict\" or \"lax\"");
  return options;
};

/** The `~standard` of a type. */
const standard = <T, I>(schema: NativeSchema, host: Host, target: number): StandardProps<T, I> => {
  const json = (output: boolean) => (options: StandardJSONSchemaV1.Options) => (schema.jsonSchema(host, target, output, false, String(options?.target)) as { schema: Record<string, unknown> }).schema;
  return Object.freeze<StandardProps<T, I>>({
    version: 1,
    vendor: TOOL,
    validate(value, options) {
      const { mode, context } = read(options?.libraryOptions);
      // A hook can throw its own `ValidationError`, which is not a result of this call.
      let own: ValidationError | undefined;
      const [decimal, duration, , callHook, decimalText] = host;
      const calls: Host = [decimal, duration, (issues) => (own = new ValidationError(issues)), callHook, decimalText];
      try {
        return { value: schema.parse(calls, target, value, mode, false, context) as T };
      } catch (error) {
        if (own !== undefined && error === own) return { issues: own.issues };
        throw error;
      }
    },
    jsonSchema: Object.freeze({ input: json(false), output: json(true) }),
  });
};

const make = <T, I>(schema: NativeSchema, host: Host, name: string): Type<T, I> => {
  const target = schema.type(name);
  return Object.freeze<Type<T, I>>({
    name,
    "~standard": standard<T, I>(schema, host, target),
    parse(value, options) {
      const { mode, shapeOnly, context } = read(options);
      return schema.parse(host, target, value, mode, shapeOnly === true, context) as T;
    },
    check(value, options) {
      const { mode, shapeOnly, context } = read(options);
      return schema.check(host, target, value, mode, shapeOnly === true, context) as T;
    },
    parseJson(text, options) {
      if (typeof text !== "string" && !(text instanceof Uint8Array)) throw new TypeError("parseJson takes a string or a Uint8Array");
      const { mode, shapeOnly, context } = read(options);
      return schema.parseJson(host, target, text, mode, shapeOnly === true, context) as T;
    },
    dump: (value) => schema.dump(host, target, value),
    dumpJson: (value) => schema.dumpJson(host, target, value),
    jsonSchema: (options) => schema.jsonSchema(host, target, options?.output === true, options?.openapi === true, options?.target ?? "draft-2020-12") as ReturnType<Type<T>["jsonSchema"]>,
  });
};

/** For generated modules only. */
export const load = ({ format, mode, extra = "ignore", imports, schema, hooks = {} }: GeneratedModule): { type<T, I = T>(name: string): Type<T, I> } => {
  if (format !== native.FORMAT) throw new Error(`another version of ${TOOL} made this module: generate it again`);
  const loaded = new native.Schema(schema, mode, extra, imports);
  const host: Host = [Decimal, Duration, (issues) => new ValidationError(issues), caller(hooks), DECIMAL_TEXT];
  return { type: <T, I = T>(name: string) => make<T, I>(loaded, host, name) };
};
