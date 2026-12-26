// Generated from schema.prisma by `monorm generate typescript`. Do not edit.
//
// The models are built at runtime from the compiled schema below; the declarations
// give them their static types. Per model: the row type (`User`), the shapes insert /
// update / updateMany take, the columns and relation paths, and the model object.

/* eslint-disable */
import { define, type Column, type Compat, type Expression, type Hop, type In, type Instance, type JsonValue, type Many, type ManyRelatedSet, type ModelClass, type QuerySetOf, type RelatedSet, type RelationPath, type SchemaIR, type Via } from "../../src/index.js";

const SCHEMA: SchemaIR = {
 "dialect":"sqlite",
 "models":[
  {
   "name":"JsonOwner",
   "table":"json_owner",
   "mapped":true,
   "fields":[
    {"name":"id","column":"id","type":"int","primary_key":true},
    {"name":"pet","column":"pet","type":"json","nullable":true},
    {"name":"role","column":"role","type":"json","nullable":true},
    {"name":"plain","column":"plain","type":"json","nullable":true}
   ]
  }
 ],
 "behavior":{
  "read_defaults":[],
  "schema_contract":5,
  "declarations":[
   {
    "attribute":"json.type",
    "model":"JsonOwner",
    "field":"pet",
    "field_type":"Json?",
    "arguments":{},
    "positional":["shop.Pet"],
    "location":{"file":"schema.prisma","line":3,"column":15},
    "lowered":true
   },
   {
    "attribute":"json.type",
    "model":"JsonOwner",
    "field":"role",
    "field_type":"Json?",
    "arguments":{},
    "positional":["shop.Role"],
    "location":{"file":"schema.prisma","line":4,"column":15},
    "lowered":true
   }
  ],
  "packages":{
   "monorm.json":{
    "version":"0.1.7",
    "manifest_hash":"f0309d9ad923167f3728d5884351ddf9aca7bd950f3b8fa22e137d01df03faaf",
    "passes":["monorm.json.fields"],
    "attributes":["json.type"],
    "languages":["python","typescript"],
    "databases":["postgres","sqlite"],
    "language_members":{"python":{"source":"integration/python/src/monorm_json","query_set":"","instance":"","bound_query_set":"","overrides":[],"field_adapters":[{"adapter":"json.type.v1","install":"install","module":"monorm_json.model","imports":[],"value":"{class}","input":"{class}","members":[],"methods":[],"module_functions":[],"resolve":{"option":"type","setting":"json"}}]},"typescript":{"source":"integration/typescript/src","query_set":"","instance":"","bound_query_set":"","overrides":[],"field_adapters":[{"adapter":"json.type.v1","install":"install","module":"monorm/extensions/json/model","imports":[],"value":"{class}","input":"{class}","members":[],"methods":[],"module_functions":[],"resolve":{"option":"type","setting":"json"}}],"exports":{"./model":"model.js"}}},
    "dependencies":{}
   }
  },
  "lowered_models":[
   "JsonOwner"
  ],
  "result_fields":[],
  "storage":{
   "models":[
    {"name":"JsonOwner","table":"json_owner","mapped":true,"fields":[{"name":"id","column":"id","type":"int","primary_key":true},{"name":"pet","column":"pet","type":"json","nullable":true},{"name":"role","column":"role","type":"json","nullable":true},{"name":"plain","column":"plain","type":"json","nullable":true}]}
   ]
  },
  "field_storage":[],
  "owner_links":[],
  "field_adapters":[
   {
    "model":"JsonOwner",
    "field":"pet",
    "adapter":"json.type.v1",
    "options":{"type":"shop.Pet"}
   },
   {
    "model":"JsonOwner",
    "field":"role",
    "adapter":"json.type.v1",
    "options":{"type":"shop.Role"}
   }
  ]
 }
};

const models = define(SCHEMA, { requiredCapabilities: ["reference-loading"] });

import * as _pm0 from "./shop-types.js";
import { install as _fa0 } from "monorm/extensions/json/model";
const _FA0 = [_fa0(models["JsonOwner"]!, new Map([["pet", { options: {"type":"shop.Pet", module: _pm0, symbol: "Pet"}, nullable: true }], ["role", { options: {"type":"shop.Role", module: _pm0, symbol: "Role"}, nullable: true }]]))];

// -- JsonOwner -------------------------------------------------------------------------

/** The column values of a JsonOwner row. */
export interface JsonOwnerData {
  readonly id: number;
  readonly pet: _pm0.Pet | null;
  readonly role: _pm0.Role | null;
  readonly plain: JsonValue | null;
}

/** A JsonOwner row. To-one relations are typed on rows of queries that load them. */
export interface JsonOwner extends JsonOwnerData, Instance<JsonOwnerSpec> {
}

export type JsonOwnerInsert = {
  id: In<number>;
  pet?: _pm0.Pet | null;
  role?: _pm0.Role | null;
  plain?: In<JsonValue | null>;
};

export interface JsonOwnerUpdate {
  id?: In<number> | Expression<Compat<number>, "JsonOwner" | "~JsonOwner", {}>;
  pet?: _pm0.Pet | null | Expression<Compat<_pm0.Pet | null>, "JsonOwner" | "~JsonOwner", {}>;
  role?: _pm0.Role | null | Expression<Compat<_pm0.Role | null>, "JsonOwner" | "~JsonOwner", {}>;
  plain?: In<JsonValue | null> | Expression<Compat<JsonValue | null>, "JsonOwner" | "~JsonOwner", {}>;
}

export interface JsonOwnerUpdateRow {
  id: In<number>;
  pet?: _pm0.Pet | null;
  role?: _pm0.Role | null;
  plain?: In<JsonValue | null>;
}

export interface JsonOwnerSpec {
  readonly name: "JsonOwner";
  readonly row: JsonOwner;
  readonly data: JsonOwnerData;
  readonly insert: JsonOwnerInsert;
  readonly update: JsonOwnerUpdate;
  readonly updateRow: JsonOwnerUpdateRow;
  readonly pk: number;
}

export interface JsonOwnerFields<S extends string, H extends readonly Hop[], O extends boolean> {
  readonly id: Column<O extends true ? number | null : number, S, "id", H>;
  readonly pet: Column<O extends true ? _pm0.Pet | null | null : _pm0.Pet | null, S, "pet", H>;
  readonly role: Column<O extends true ? _pm0.Role | null | null : _pm0.Role | null, S, "role", H>;
  readonly plain: Column<O extends true ? JsonValue | null | null : JsonValue | null, S, "plain", H>;
}

export interface JsonOwnerPath<S extends string, H extends readonly Hop[], O extends boolean>
  extends RelationPath<JsonOwnerSpec, S, H>,
    JsonOwnerFields<S, H, O> {
  /** The relation query set for `load()`: `JsonOwner.objects` bound to this relation. */
  readonly objects: QuerySetOf<JsonOwnerSpec, JsonOwner, "JsonOwner", {}, never, Via<H, undefined, false, S>>;
}

export interface JsonOwnerModel extends ModelClass<JsonOwnerSpec>, JsonOwnerFields<"JsonOwner", [], false> {}

export const JsonOwner = models["JsonOwner"] as unknown as JsonOwnerModel;

