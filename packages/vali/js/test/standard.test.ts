import assert from "node:assert/strict";
import { test } from "node:test";

import type { StandardJSONSchemaV1, StandardSchemaV1 } from "@standard-schema/spec";
import { Ajv } from "ajv";
import { Ajv2020 } from "ajv/dist/2020.js";
import { ValidationError } from "vali";

import type * as Copy from "../src/standard.js";
import { Cat, Pet, Role$Type, Size, types, User, type UserInput } from "./generated/standard.js";

type Same<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : false;
const holds = <T extends true>(): T | undefined => undefined;
holds<Same<StandardSchemaV1.InferInput<typeof User>, UserInput>>();
holds<Same<StandardSchemaV1.InferOutput<typeof User>, User>>();
holds<Same<StandardJSONSchemaV1.InferInput<typeof User>, UserInput>>();
holds<Same<StandardSchemaV1.InferOutput<typeof Role$Type>, "admin" | "guest">>();

// Each copied interface and the one of the standard take each other.
type Both<A, B> = [A, B] extends [B, A] ? true : false;
holds<Both<Copy.StandardSchemaV1.Props<UserInput, User>, StandardSchemaV1.Props<UserInput, User>>>();
holds<Both<Copy.StandardJSONSchemaV1.Props<UserInput, User>, StandardJSONSchemaV1.Props<UserInput, User>>>();

/** The function of a library: it takes each kind of generated type. */
const takes = <S extends StandardSchemaV1>(schema: S): S["~standard"] => schema["~standard"];
const converts = <S extends StandardJSONSchemaV1>(schema: S): S["~standard"] => schema["~standard"];

test("each kind of type is a Standard Schema", () => {
  for (const type of [User, Cat, Pet, Size, Role$Type]) {
    assert.equal(takes(type).version, 1);
    assert.equal(takes(type).vendor, "vali");
    assert.equal("types" in type["~standard"], false);
    assert.equal(converts(type), type["~standard"]);
  }
  assert.equal(Object.keys(types).length, 6);
});

test("validate reads the keys of the data and gives the value or the issues", () => {
  const { validate } = User["~standard"];
  assert.deepEqual(validate({ full_name: "Ada", age: 36, role: null, pet: { kind: "cat" } }), { value: { name: "Ada", age: 36, role: null, pet: { kind: "cat", lives: 9 } } });
  const wrong = validate({ full_name: "Ada", age: "36", role: null, pet: null });
  assert.deepEqual(wrong.issues?.map(({ path, code, parameters, message }) => [path, code, typeof parameters, typeof message]), [[["age"], "type", "object", "string"]]);
});

test("validate takes the mode and the context from libraryOptions", () => {
  const data = { full_name: "Ada", age: "36", role: null, pet: null };
  assert.equal(User["~standard"].validate(data, { libraryOptions: { mode: "lax" } }).issues, undefined);
  const error = new Error("mine");
  assert.throws(() => User["~standard"].validate(data, { libraryOptions: { mode: "lax", context: { error } } }), (thrown) => thrown === error);
  assert.throws(() => User["~standard"].validate(data, { libraryOptions: { mode: "x" } }), TypeError);
});

test("validate lets the ValidationError of a hook go out", () => {
  const error = new ValidationError([]);
  const context = { error };
  assert.throws(() => User["~standard"].validate({ full_name: "Ada", age: 1, role: null, pet: null }, { libraryOptions: { context } }), (thrown) => thrown === error);
});

test("jsonSchema writes each target and refuses another one", () => {
  const { jsonSchema } = User["~standard"];
  const modern = jsonSchema.input({ target: "draft-2020-12" });
  assert.deepEqual(modern, User.jsonSchema().schema);
  assert.deepEqual(jsonSchema.output({ target: "draft-2020-12" }), User.jsonSchema({ output: true }).schema);
  assert.ok(new Ajv2020().validateSchema(modern));
  for (const side of [jsonSchema.input, jsonSchema.output]) {
    const old = side({ target: "draft-07" });
    assert.equal(old["$schema"], "http://json-schema.org/draft-07/schema#");
    assert.ok("definitions" in old && "allOf" in old && !("$defs" in old) && !("$ref" in old));
    const ajv = new Ajv({ strict: true });
    assert.ok(ajv.validateSchema(old), JSON.stringify(ajv.errors));
    const check = ajv.compile(old);
    assert.equal(check({ full_name: "Ada", age: 1, role: "admin", pet: { kind: "dog" } }), true, JSON.stringify(check.errors));
    assert.equal(check({ full_name: "Ada", age: 1, role: "admin", pet: { kind: "fish" } }), false);
    assert.throws(() => side({ target: "openapi-3.0" }), /unknown target `openapi-3\.0`; the targets are `draft-2020-12` and `draft-07`/);
  }
});
