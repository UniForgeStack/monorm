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
    {"name":"plain","column":"plain","type":"json","nullable":true},
    {"name":"tagId","column":"tagId","type":"int","nullable":true}
   ],
   "relations":[
    {"name":"tag","kind":"one","target":"JsonTag","from":"tagId","to":"id","foreign_key":true}
   ]
  },
  {
   "name":"JsonTag",
   "table":"json_tag",
   "mapped":true,
   "fields":[
    {"name":"id","column":"id","type":"int","primary_key":true},
    {"name":"pet","column":"pet","type":"json"}
   ],
   "relations":[
    {"name":"owners","kind":"many","target":"JsonOwner","from":"id","to":"tagId"}
   ]
  },
  {
   "name":"JsonBag",
   "table":"json_bag",
   "mapped":true,
   "fields":[
    {"name":"id","column":"id","type":"int","primary_key":true},
    {"name":"tags","column":"tags","type":"json"},
    {"name":"sku","column":"sku","type":"json","nullable":true},
    {"name":"kennels","column":"kennels","type":"json","nullable":true},
    {"name":"prices","column":"prices","type":"json","nullable":true},
    {"name":"meta","column":"meta","type":"json","nullable":true}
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
   },
   {
    "attribute":"json.type",
    "model":"JsonTag",
    "field":"pet",
    "field_type":"Json",
    "arguments":{},
    "positional":["shop.Pet"],
    "location":{"file":"schema.prisma","line":13,"column":15},
    "lowered":true
   },
   {
    "attribute":"json.type",
    "model":"JsonBag",
    "field":"tags",
    "field_type":"Json",
    "arguments":{},
    "positional":["shop.Tags"],
    "location":{"file":"schema.prisma","line":20,"column":17},
    "lowered":true
   },
   {
    "attribute":"json.type",
    "model":"JsonBag",
    "field":"sku",
    "field_type":"Json?",
    "arguments":{},
    "positional":["shop.Sku"],
    "location":{"file":"schema.prisma","line":21,"column":17},
    "lowered":true
   },
   {
    "attribute":"json.type",
    "model":"JsonBag",
    "field":"kennels",
    "field_type":"Json?",
    "arguments":{},
    "positional":["shop.Kennels"],
    "location":{"file":"schema.prisma","line":22,"column":17},
    "lowered":true
   },
   {
    "attribute":"json.type",
    "model":"JsonBag",
    "field":"prices",
    "field_type":"Json?",
    "arguments":{},
    "positional":["shop.Prices"],
    "location":{"file":"schema.prisma","line":23,"column":17},
    "lowered":true
   },
   {
    "attribute":"json.type",
    "model":"JsonBag",
    "field":"meta",
    "field_type":"Json?",
    "arguments":{},
    "positional":["shop.Meta"],
    "location":{"file":"schema.prisma","line":24,"column":17},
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
   "JsonOwner",
   "JsonTag",
   "JsonBag"
  ],
  "result_fields":[],
  "storage":{
   "models":[
    {"name":"JsonOwner","table":"json_owner","mapped":true,"fields":[{"name":"id","column":"id","type":"int","primary_key":true},{"name":"pet","column":"pet","type":"json","nullable":true},{"name":"role","column":"role","type":"json","nullable":true},{"name":"plain","column":"plain","type":"json","nullable":true},{"name":"tagId","column":"tagId","type":"int","nullable":true}],"relations":[{"name":"tag","kind":"one","target":"JsonTag","from":"tagId","to":"id","foreign_key":true}]},
    {"name":"JsonTag","table":"json_tag","mapped":true,"fields":[{"name":"id","column":"id","type":"int","primary_key":true},{"name":"pet","column":"pet","type":"json"}],"relations":[{"name":"owners","kind":"many","target":"JsonOwner","from":"id","to":"tagId"}]},
    {"name":"JsonBag","table":"json_bag","mapped":true,"fields":[{"name":"id","column":"id","type":"int","primary_key":true},{"name":"tags","column":"tags","type":"json"},{"name":"sku","column":"sku","type":"json","nullable":true},{"name":"kennels","column":"kennels","type":"json","nullable":true},{"name":"prices","column":"prices","type":"json","nullable":true},{"name":"meta","column":"meta","type":"json","nullable":true}]}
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
   },
   {
    "model":"JsonTag",
    "field":"pet",
    "adapter":"json.type.v1",
    "options":{"type":"shop.Pet"}
   },
   {
    "model":"JsonBag",
    "field":"tags",
    "adapter":"json.type.v1",
    "options":{"type":"shop.Tags"}
   },
   {
    "model":"JsonBag",
    "field":"sku",
    "adapter":"json.type.v1",
    "options":{"type":"shop.Sku"}
   },
   {
    "model":"JsonBag",
    "field":"kennels",
    "adapter":"json.type.v1",
    "options":{"type":"shop.Kennels"}
   },
   {
    "model":"JsonBag",
    "field":"prices",
    "adapter":"json.type.v1",
    "options":{"type":"shop.Prices"}
   },
   {
    "model":"JsonBag",
    "field":"meta",
    "adapter":"json.type.v1",
    "options":{"type":"shop.Meta"}
   }
  ]
 }
};

const models = define(SCHEMA, { requiredCapabilities: ["reference-loading"] });

import * as _pm0 from "./shop-types.js";
import { install as _fa0 } from "monorm/extensions/json/model";
const _FA0 = [_fa0(models["JsonOwner"]!, new Map([["pet", { options: {"type":"shop.Pet", module: _pm0, symbol: "Pet"}, nullable: true }], ["role", { options: {"type":"shop.Role", module: _pm0, symbol: "Role"}, nullable: true }]])), _fa0(models["JsonTag"]!, new Map([["pet", { options: {"type":"shop.Pet", module: _pm0, symbol: "Pet"}, nullable: false }]])), _fa0(models["JsonBag"]!, new Map([["tags", { options: {"type":"shop.Tags", module: _pm0, symbol: "Tags"}, nullable: false }], ["sku", { options: {"type":"shop.Sku", module: _pm0, symbol: "Sku"}, nullable: true }], ["kennels", { options: {"type":"shop.Kennels", module: _pm0, symbol: "Kennels"}, nullable: true }], ["prices", { options: {"type":"shop.Prices", module: _pm0, symbol: "Prices"}, nullable: true }], ["meta", { options: {"type":"shop.Meta", module: _pm0, symbol: "Meta"}, nullable: true }]]))];

// -- JsonOwner -------------------------------------------------------------------------

/** The column values of a JsonOwner row. */
export interface JsonOwnerData {
  readonly id: number;
  readonly pet: _pm0.Pet | null;
  readonly role: _pm0.Role | null;
  readonly plain: JsonValue | null;
  readonly tagId: number | null;
}

/** A JsonOwner row. To-one relations are typed on rows of queries that load them. */
export interface JsonOwner extends JsonOwnerData, Instance<JsonOwnerSpec> {
}

export type JsonOwnerInsert = {
  id: In<number>;
  pet?: _pm0.Pet | null;
  role?: _pm0.Role | null;
  plain?: In<JsonValue | null>;
  tagId?: In<number | null>;
  tag?: { readonly id: In<number> } | null;
};

export interface JsonOwnerUpdate {
  id?: In<number> | Expression<Compat<number>, "JsonOwner" | "~JsonOwner", {}>;
  pet?: _pm0.Pet | null | Expression<Compat<_pm0.Pet | null>, "JsonOwner" | "~JsonOwner", {}>;
  role?: _pm0.Role | null | Expression<Compat<_pm0.Role | null>, "JsonOwner" | "~JsonOwner", {}>;
  plain?: In<JsonValue | null> | Expression<Compat<JsonValue | null>, "JsonOwner" | "~JsonOwner", {}>;
  tagId?: In<number | null> | Expression<Compat<number | null>, "JsonOwner" | "~JsonOwner", {}>;
  tag?: { readonly id: In<number> } | null;
}

export interface JsonOwnerUpdateRow {
  id: In<number>;
  pet?: _pm0.Pet | null;
  role?: _pm0.Role | null;
  plain?: In<JsonValue | null>;
  tagId?: In<number | null>;
  tag?: { readonly id: In<number> } | null;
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
  readonly pet: Column<O extends true ? _pm0.Pet | null | null : _pm0.Pet | null, S, "pet", H> & { readonly "~json": true };
  readonly role: Column<O extends true ? _pm0.Role | null | null : _pm0.Role | null, S, "role", H> & { readonly "~json": true };
  readonly plain: Column<O extends true ? JsonValue | null | null : JsonValue | null, S, "plain", H>;
  readonly tagId: Column<O extends true ? number | null | null : number | null, S, "tagId", H>;
  readonly tag: JsonTagPath<S, [...H, Hop<"tag", "opt", JsonTagSpec>], true>;
}

export interface JsonOwnerPath<S extends string, H extends readonly Hop[], O extends boolean>
  extends RelationPath<JsonOwnerSpec, S, H>,
    JsonOwnerFields<S, H, O> {
  /** The relation query set for `load()`: `JsonOwner.objects` bound to this relation. */
  readonly objects: QuerySetOf<JsonOwnerSpec, JsonOwner, "JsonOwner", {}, never, Via<H, undefined, false, S>>;
}

export interface JsonOwnerModel extends ModelClass<JsonOwnerSpec>, JsonOwnerFields<"JsonOwner", [], false> {}

export const JsonOwner = models["JsonOwner"] as unknown as JsonOwnerModel;

// -- JsonTag ---------------------------------------------------------------------------

/** The column values of a JsonTag row. */
export interface JsonTagData {
  readonly id: number;
  readonly pet: _pm0.Pet;
}

/** A JsonTag row. To-one relations are typed on rows of queries that load them. */
export interface JsonTag extends JsonTagData, Instance<JsonTagSpec> {
  readonly owners: RelatedSet<JsonOwnerSpec, "tagId" | "tag">;
}

export type JsonTagInsert = {
  id: In<number>;
  pet: _pm0.Pet;
};

export interface JsonTagUpdate {
  id?: In<number> | Expression<Compat<number>, "JsonTag" | "~JsonTag", {}>;
  pet?: _pm0.Pet | Expression<Compat<_pm0.Pet>, "JsonTag" | "~JsonTag", {}>;
}

export interface JsonTagUpdateRow {
  id: In<number>;
  pet?: _pm0.Pet;
}

export interface JsonTagSpec {
  readonly name: "JsonTag";
  readonly row: JsonTag;
  readonly data: JsonTagData;
  readonly insert: JsonTagInsert;
  readonly update: JsonTagUpdate;
  readonly updateRow: JsonTagUpdateRow;
  readonly pk: number;
}

export interface JsonTagFields<S extends string, H extends readonly Hop[], O extends boolean> {
  readonly id: Column<O extends true ? number | null : number, S, "id", H>;
  readonly pet: Column<O extends true ? _pm0.Pet | null : _pm0.Pet, S, "pet", H> & { readonly "~json": true };
  readonly owners: JsonOwnerPath<S | Many, [...H, Hop<"owners", "many", JsonOwnerSpec>], O>;
}

export interface JsonTagPath<S extends string, H extends readonly Hop[], O extends boolean>
  extends RelationPath<JsonTagSpec, S, H>,
    JsonTagFields<S, H, O> {
  /** The relation query set for `load()`: `JsonTag.objects` bound to this relation. */
  readonly objects: QuerySetOf<JsonTagSpec, JsonTag, "JsonTag", {}, never, Via<H, undefined, false, S>>;
}

export interface JsonTagModel extends ModelClass<JsonTagSpec>, JsonTagFields<"JsonTag", [], false> {}

export const JsonTag = models["JsonTag"] as unknown as JsonTagModel;

// -- JsonBag ---------------------------------------------------------------------------

/** The column values of a JsonBag row. */
export interface JsonBagData {
  readonly id: number;
  readonly tags: _pm0.Tags;
  readonly sku: _pm0.Sku | null;
  readonly kennels: _pm0.Kennels | null;
  readonly prices: _pm0.Prices | null;
  readonly meta: _pm0.Meta | null;
}

/** A JsonBag row. To-one relations are typed on rows of queries that load them. */
export interface JsonBag extends JsonBagData, Instance<JsonBagSpec> {
}

export type JsonBagInsert = {
  id: In<number>;
  tags: _pm0.Tags;
  sku?: _pm0.Sku | null;
  kennels?: _pm0.Kennels | null;
  prices?: _pm0.Prices | null;
  meta?: _pm0.Meta | null;
};

export interface JsonBagUpdate {
  id?: In<number> | Expression<Compat<number>, "JsonBag" | "~JsonBag", {}>;
  tags?: _pm0.Tags | Expression<Compat<_pm0.Tags>, "JsonBag" | "~JsonBag", {}>;
  sku?: _pm0.Sku | null | Expression<Compat<_pm0.Sku | null>, "JsonBag" | "~JsonBag", {}>;
  kennels?: _pm0.Kennels | null | Expression<Compat<_pm0.Kennels | null>, "JsonBag" | "~JsonBag", {}>;
  prices?: _pm0.Prices | null | Expression<Compat<_pm0.Prices | null>, "JsonBag" | "~JsonBag", {}>;
  meta?: _pm0.Meta | null | Expression<Compat<_pm0.Meta | null>, "JsonBag" | "~JsonBag", {}>;
}

export interface JsonBagUpdateRow {
  id: In<number>;
  tags?: _pm0.Tags;
  sku?: _pm0.Sku | null;
  kennels?: _pm0.Kennels | null;
  prices?: _pm0.Prices | null;
  meta?: _pm0.Meta | null;
}

export interface JsonBagSpec {
  readonly name: "JsonBag";
  readonly row: JsonBag;
  readonly data: JsonBagData;
  readonly insert: JsonBagInsert;
  readonly update: JsonBagUpdate;
  readonly updateRow: JsonBagUpdateRow;
  readonly pk: number;
}

export interface JsonBagFields<S extends string, H extends readonly Hop[], O extends boolean> {
  readonly id: Column<O extends true ? number | null : number, S, "id", H>;
  readonly tags: Column<O extends true ? _pm0.Tags | null : _pm0.Tags, S, "tags", H> & { readonly "~json": true };
  readonly sku: Column<O extends true ? _pm0.Sku | null | null : _pm0.Sku | null, S, "sku", H> & { readonly "~json": true };
  readonly kennels: Column<O extends true ? _pm0.Kennels | null | null : _pm0.Kennels | null, S, "kennels", H> & { readonly "~json": true };
  readonly prices: Column<O extends true ? _pm0.Prices | null | null : _pm0.Prices | null, S, "prices", H> & { readonly "~json": true };
  readonly meta: Column<O extends true ? _pm0.Meta | null | null : _pm0.Meta | null, S, "meta", H> & { readonly "~json": true };
}

export interface JsonBagPath<S extends string, H extends readonly Hop[], O extends boolean>
  extends RelationPath<JsonBagSpec, S, H>,
    JsonBagFields<S, H, O> {
  /** The relation query set for `load()`: `JsonBag.objects` bound to this relation. */
  readonly objects: QuerySetOf<JsonBagSpec, JsonBag, "JsonBag", {}, never, Via<H, undefined, false, S>>;
}

export interface JsonBagModel extends ModelClass<JsonBagSpec>, JsonBagFields<"JsonBag", [], false> {}

export const JsonBag = models["JsonBag"] as unknown as JsonBagModel;

