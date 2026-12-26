// Generated from schema.prisma by `monorm generate typescript`. Do not edit.
//
// The models are built at runtime from the compiled schema below; the declarations
// give them their static types. Per model: the row type (`User`), the shapes insert /
// update / updateMany take, the columns and relation paths, and the model object.

/* eslint-disable */
import { define, type Column, type Compat, type Expression, type Hop, type In, type Instance, type JsonValue, type Many, type ManyRelatedSet, type ModelClass, type QuerySetOf, type RelatedSet, type RelationPath, type SchemaIR, type Via } from "../../../src/index.js";

const SCHEMA: SchemaIR = {
 "dialect":"sqlite",
 "models":[
  {
   "name":"Person",
   "table":"adapter_person",
   "mapped":true,
   "fields":[
    {"name":"id","column":"id","type":"int","primary_key":true},
    {"name":"name","column":"name","type":"string"},
    {"name":"pet","column":"pet","type":"json","nullable":true},
    {"name":"pay","column":"pay","type":"bytes","nullable":true},
    {"name":"doc","column":"doc","type":"json","nullable":true}
   ],
   "relations":[
    {"name":"customer","kind":"one","target":"Customer","from":"id","to":"id"}
   ]
  },
  {
   "name":"Customer",
   "table":"adapter_customer",
   "mapped":true,
   "fields":[
    {"name":"id","column":"id","type":"int","primary_key":true},
    {"name":"x","column":"x","type":"int","nullable":true},
    {"name":"own","column":"own","type":"json","nullable":true},
    {"name":"name","column":"name","type":"string"},
    {"name":"pet","column":"pet","type":"json","nullable":true},
    {"name":"pay","column":"pay","type":"bytes","nullable":true},
    {"name":"doc","column":"doc","type":"json","nullable":true}
   ],
   "relations":[
    {"name":"visits","kind":"many","target":"Visit","from":"id","to":"customerId"},
    {"name":"person","kind":"one","target":"Person","from":"id","to":"id","foreign_key":true,"on_delete":"cascade"},
    {"name":"vip","kind":"one","target":"Vip","from":"id","to":"id"}
   ]
  },
  {
   "name":"Vip",
   "table":"adapter_vip",
   "mapped":true,
   "fields":[
    {"name":"id","column":"id","type":"int","primary_key":true},
    {"name":"level","column":"level","type":"int","nullable":true},
    {"name":"x","column":"x","type":"int","nullable":true},
    {"name":"own","column":"own","type":"json","nullable":true},
    {"name":"name","column":"name","type":"string"},
    {"name":"pet","column":"pet","type":"json","nullable":true},
    {"name":"pay","column":"pay","type":"bytes","nullable":true},
    {"name":"doc","column":"doc","type":"json","nullable":true}
   ],
   "relations":[
    {"name":"base","kind":"one","target":"Customer","from":"id","to":"id","foreign_key":true,"on_delete":"cascade"}
   ]
  },
  {
   "name":"Visit",
   "table":"adapter_visit",
   "mapped":true,
   "fields":[
    {"name":"id","column":"id","type":"int","primary_key":true},
    {"name":"customerId","column":"customerId","type":"int","nullable":true}
   ],
   "relations":[
    {"name":"customer","kind":"one","target":"Customer","from":"customerId","to":"id","foreign_key":true}
   ]
  },
  {
   "name":"PlainParent",
   "table":"adapter_plain",
   "mapped":true,
   "fields":[
    {"name":"id","column":"id","type":"int","primary_key":true},
    {"name":"pet","column":"pet","type":"json","nullable":true}
   ],
   "relations":[
    {"name":"child","kind":"one","target":"PlainChild","from":"id","to":"id"}
   ]
  },
  {
   "name":"PlainChild",
   "table":"adapter_plain_child",
   "mapped":true,
   "fields":[
    {"name":"id","column":"id","type":"int","primary_key":true},
    {"name":"y","column":"y","type":"int","nullable":true},
    {"name":"pet","column":"pet","type":"json","nullable":true}
   ],
   "relations":[
    {"name":"plain","kind":"one","target":"PlainParent","from":"id","to":"id","foreign_key":true,"on_delete":"cascade"}
   ]
  }
 ],
 "behavior":{
  "read_defaults":[],
  "schema_contract":5,
  "schema_contract_minor":3,
  "declarations":[
   {
    "attribute":"json.type",
    "model":"Person",
    "field":"pet",
    "field_type":"Json?",
    "arguments":{},
    "positional":["shop.Pet"],
    "location":{"file":"schema.prisma","line":4,"column":15},
    "lowered":true
   },
   {
    "attribute":"proto.message",
    "model":"Person",
    "field":"pay",
    "field_type":"Bytes?",
    "arguments":{},
    "positional":["acme.Note"],
    "location":{"file":"schema.prisma","line":5,"column":15},
    "lowered":true
   },
   {
    "attribute":"storage.file",
    "model":"Person",
    "field":"doc",
    "field_type":"Json?",
    "arguments":{"storage":"reports"},
    "positional":[],
    "location":{"file":"schema.prisma","line":6,"column":15},
    "lowered":true
   },
   {
    "attribute":"composition.model",
    "model":"Customer",
    "field":null,
    "arguments":{"childRef":"customer","parent":"Person","parentRef":"person"},
    "positional":[],
    "location":{"file":"schema.prisma","line":14,"column":3},
    "lowered":true
   },
   {
    "attribute":"json.type",
    "model":"Customer",
    "field":"own",
    "field_type":"Json?",
    "arguments":{},
    "positional":["shop.Pet"],
    "location":{"file":"schema.prisma","line":12,"column":18},
    "lowered":true
   },
   {
    "attribute":"composition.model",
    "model":"Vip",
    "field":null,
    "arguments":{"childRef":"vip","parent":"Customer","parentRef":"base"},
    "positional":[],
    "location":{"file":"schema.prisma","line":20,"column":3},
    "lowered":true
   },
   {
    "attribute":"composition.model",
    "model":"PlainChild",
    "field":null,
    "arguments":{"childRef":"child","parent":"PlainParent","parentRef":"plain"},
    "positional":[],
    "location":{"file":"schema.prisma","line":39,"column":3},
    "lowered":true
   }
  ],
  "packages":{
   "monorm.composition":{
    "version":"0.1.7",
    "manifest_hash":"a17226511141275855f433fa67eafed73369866e694d216fd04d44ece4e3ce60",
    "passes":["monorm.composition.lower"],
    "attributes":["composition.model"],
    "languages":["python","typescript"],
    "databases":["postgres","sqlite"],
    "language_members":{},
    "dependencies":{}
   },
   "monorm.file-storage":{
    "version":"0.1.7",
    "manifest_hash":"51b0fe92db75c9a21d4536f5800d33cf43122fee92f4dc66888ff0ff667ed0c0",
    "passes":["monorm.file-storage.fields"],
    "attributes":["storage.file"],
    "languages":["python","typescript"],
    "databases":["postgres","sqlite"],
    "language_members":{"python":{"source":"integration/python/src/monorm_file_storage","query_set":"","instance":"","bound_query_set":"","overrides":[],"field_adapters":[{"adapter":"file-storage.reference.v1","install":"install","module":"monorm_file_storage.model","imports":["from collections.abc import AsyncIterator","from monorm_file_storage import Reference, Registry as StorageRegistry, Upload"],"value":"Reference","input":"Reference | Upload","members":["async def {field}_signed_url(self, *, expires_in: int = 300) -> str: ...","def {field}_open(self) -> AsyncIterator[bytes]: ..."],"methods":["{field}_signed_url","{field}_open"],"module_functions":[{"name":"configure_file_storage","method":"configure","stub":"(registry: StorageRegistry) -> None"}]}],"dependencies":["opendal>=0.47,<0.48"]},"typescript":{"source":"integration/typescript/src","query_set":"","instance":"","bound_query_set":"","overrides":[],"field_adapters":[{"adapter":"file-storage.reference.v1","install":"install","module":"monorm/extensions/file-storage/model","imports":["import type { Reference, Registry as StorageRegistry, Upload } from \"monorm/extensions/file-storage\";"],"value":"Reference","input":"Reference | Upload","members":["{field}SignedUrl(options?: { expiresIn?: number }): Promise<string>;","{field}Open(): AsyncIterable<Uint8Array>;"],"methods":["{field}SignedUrl","{field}Open"],"module_functions":[{"name":"configureFileStorage","method":"configure","stub":"(registry: StorageRegistry) => void"}]}],"dependencies":{"opendal":"^0.49.0"},"exports":{"./decoder":"decoder.js","./model":"model.js"}}},
    "dependencies":{}
   },
   "monorm.json":{
    "version":"0.1.7",
    "manifest_hash":"f0309d9ad923167f3728d5884351ddf9aca7bd950f3b8fa22e137d01df03faaf",
    "passes":["monorm.json.fields"],
    "attributes":["json.type"],
    "languages":["python","typescript"],
    "databases":["postgres","sqlite"],
    "language_members":{"python":{"source":"integration/python/src/monorm_json","query_set":"","instance":"","bound_query_set":"","overrides":[],"field_adapters":[{"adapter":"json.type.v1","install":"install","module":"monorm_json.model","imports":[],"value":"{class}","input":"{class}","members":[],"methods":[],"module_functions":[],"resolve":{"option":"type","setting":"json"}}]},"typescript":{"source":"integration/typescript/src","query_set":"","instance":"","bound_query_set":"","overrides":[],"field_adapters":[{"adapter":"json.type.v1","install":"install","module":"monorm/extensions/json/model","imports":[],"value":"{class}","input":"{class}","members":[],"methods":[],"module_functions":[],"resolve":{"option":"type","setting":"json"}}],"exports":{"./model":"model.js"}}},
    "dependencies":{}
   },
   "monorm.proto":{
    "version":"0.1.7",
    "manifest_hash":"9abdb60c448033cc1400b6697c0dceff10e9afc2fd3f5f8f5aa3ac8292c91cde",
    "passes":["monorm.proto.fields"],
    "attributes":["proto.message"],
    "languages":["python","typescript"],
    "databases":["postgres","sqlite"],
    "language_members":{"python":{"source":"integration/python/src/monorm_proto","query_set":"","instance":"","bound_query_set":"","overrides":[],"field_adapters":[{"adapter":"proto.message.v1","install":"install","module":"monorm_proto.model","imports":[],"value":"{class}","input":"{class}","members":[],"methods":[],"module_functions":[],"resolve":{"option":"message","setting":"proto"}}]},"typescript":{"source":"integration/typescript/src","query_set":"","instance":"","bound_query_set":"","overrides":[],"field_adapters":[{"adapter":"proto.message.v1","install":"install","module":"monorm/extensions/proto/model","imports":[],"value":"{class}","input":"{class}","members":[],"methods":[],"module_functions":[],"resolve":{"option":"message","setting":"proto"}}],"exports":{"./model":"model.js"}}},
    "dependencies":{}
   }
  },
  "lowered_models":[
   "Person",
   "Customer",
   "Vip",
   "Visit",
   "PlainParent",
   "PlainChild"
  ],
  "result_fields":[],
  "storage":{
   "models":[
    {"name":"Person","table":"adapter_person","mapped":true,"fields":[{"name":"id","column":"id","type":"int","primary_key":true},{"name":"name","column":"name","type":"string"},{"name":"pet","column":"pet","type":"json","nullable":true},{"name":"pay","column":"pay","type":"bytes","nullable":true},{"name":"doc","column":"doc","type":"json","nullable":true}],"relations":[{"name":"customer","kind":"one","target":"Customer","from":"id","to":"id"}]},
    {"name":"Customer","table":"adapter_customer","mapped":true,"fields":[{"name":"id","column":"id","type":"int","primary_key":true},{"name":"x","column":"x","type":"int","nullable":true},{"name":"own","column":"own","type":"json","nullable":true}],"relations":[{"name":"visits","kind":"many","target":"Visit","from":"id","to":"customerId"},{"name":"person","kind":"one","target":"Person","from":"id","to":"id","foreign_key":true,"on_delete":"cascade"},{"name":"vip","kind":"one","target":"Vip","from":"id","to":"id"}]},
    {"name":"Vip","table":"adapter_vip","mapped":true,"fields":[{"name":"id","column":"id","type":"int","primary_key":true},{"name":"level","column":"level","type":"int","nullable":true}],"relations":[{"name":"base","kind":"one","target":"Customer","from":"id","to":"id","foreign_key":true,"on_delete":"cascade"}]},
    {"name":"Visit","table":"adapter_visit","mapped":true,"fields":[{"name":"id","column":"id","type":"int","primary_key":true},{"name":"customerId","column":"customerId","type":"int","nullable":true}],"relations":[{"name":"customer","kind":"one","target":"Customer","from":"customerId","to":"id","foreign_key":true}]},
    {"name":"PlainParent","table":"adapter_plain","mapped":true,"fields":[{"name":"id","column":"id","type":"int","primary_key":true},{"name":"pet","column":"pet","type":"json","nullable":true}],"relations":[{"name":"child","kind":"one","target":"PlainChild","from":"id","to":"id"}]},
    {"name":"PlainChild","table":"adapter_plain_child","mapped":true,"fields":[{"name":"id","column":"id","type":"int","primary_key":true},{"name":"y","column":"y","type":"int","nullable":true}],"relations":[{"name":"plain","kind":"one","target":"PlainParent","from":"id","to":"id","foreign_key":true,"on_delete":"cascade"}]}
   ]
  },
  "field_storage":[
   {
    "model":"Customer",
    "field":"name",
    "owner":"Person",
    "column":"name"
   },
   {
    "model":"Customer",
    "field":"pet",
    "owner":"Person",
    "column":"pet"
   },
   {
    "model":"Customer",
    "field":"pay",
    "owner":"Person",
    "column":"pay"
   },
   {
    "model":"Customer",
    "field":"doc",
    "owner":"Person",
    "column":"doc"
   },
   {
    "model":"PlainChild",
    "field":"pet",
    "owner":"PlainParent",
    "column":"pet"
   },
   {
    "model":"Vip",
    "field":"x",
    "owner":"Customer",
    "column":"x"
   },
   {
    "model":"Vip",
    "field":"own",
    "owner":"Customer",
    "column":"own"
   },
   {
    "model":"Vip",
    "field":"name",
    "owner":"Person",
    "column":"name"
   },
   {
    "model":"Vip",
    "field":"pet",
    "owner":"Person",
    "column":"pet"
   },
   {
    "model":"Vip",
    "field":"pay",
    "owner":"Person",
    "column":"pay"
   },
   {
    "model":"Vip",
    "field":"doc",
    "owner":"Person",
    "column":"doc"
   }
  ],
  "owner_links":[
   {
    "child":"Customer",
    "parent":"Person",
    "child_key":"id",
    "parent_key":"id"
   },
   {
    "child":"PlainChild",
    "parent":"PlainParent",
    "child_key":"id",
    "parent_key":"id"
   },
   {
    "child":"Vip",
    "parent":"Customer",
    "child_key":"id",
    "parent_key":"id"
   }
  ],
  "field_adapters":[
   {
    "model":"Person",
    "field":"doc",
    "adapter":"file-storage.reference.v1",
    "options":{"storage":"reports"}
   },
   {
    "model":"Person",
    "field":"pet",
    "adapter":"json.type.v1",
    "options":{"type":"shop.Pet"}
   },
   {
    "model":"Customer",
    "field":"own",
    "adapter":"json.type.v1",
    "options":{"type":"shop.Pet"}
   },
   {
    "model":"Person",
    "field":"pay",
    "adapter":"proto.message.v1",
    "options":{"message":"acme.Note"},
    "null_only":true
   }
  ]
 }
};

const models = define(SCHEMA, { requiredCapabilities: ["reference-loading"] });

import * as _pm0 from "../shop-types.js";
import * as _pm1 from "../../proto/gen/acme/note_pb.js";
import type { Reference, Registry as StorageRegistry, Upload } from "monorm/extensions/file-storage";
import { install as _fa0 } from "monorm/extensions/file-storage/model";
const _FA0 = [_fa0(models["Person"]!, new Map([["doc", { options: {"storage":"reports"}, nullable: true }]]))];
export const configureFileStorage: (registry: StorageRegistry) => void = (...args) => { for (const adapter of _FA0) adapter.configure(...args); };

import { install as _fa1 } from "monorm/extensions/json/model";
const _FA1 = [_fa1(models["Person"]!, new Map([["pet", { options: {"type":"shop.Pet", module: _pm0, symbol: "Pet"}, nullable: true }]])), _fa1(models["Customer"]!, new Map([["own", { options: {"type":"shop.Pet", module: _pm0, symbol: "Pet"}, nullable: true }]]))];

import { install as _fa2 } from "monorm/extensions/proto/model";
const _FA2 = [_fa2(models["Person"]!, new Map([["pay", { options: {"message":"acme.Note", module: _pm1, symbol: "Note"}, nullable: true }]]))];

// -- Person ----------------------------------------------------------------------------

/** The column values of a Person row. */
export interface PersonData {
  readonly id: number;
  readonly name: string;
  readonly pet: _pm0.Pet | null;
  readonly pay: _pm1.Note | null;
  readonly doc: Reference | null;
}

/** A Person row. To-one relations are typed on rows of queries that load them. */
export interface Person extends PersonData, Instance<PersonSpec> {
  docSignedUrl(options?: { expiresIn?: number }): Promise<string>;
  docOpen(): AsyncIterable<Uint8Array>;
}

export type PersonInsert = {
  id: In<number>;
  name: In<string>;
  pet?: _pm0.Pet | null;
  pay?: _pm1.Note | null;
  doc?: Reference | Upload | null;
};

export interface PersonUpdate {
  id?: In<number> | Expression<Compat<number>, "Person" | "~Person", {}>;
  name?: In<string> | Expression<Compat<string>, "Person" | "~Person", {}>;
  pet?: _pm0.Pet | null | Expression<Compat<_pm0.Pet | null>, "Person" | "~Person", {}>;
  pay?: _pm1.Note | null | Expression<Compat<_pm1.Note | null>, "Person" | "~Person", {}>;
  doc?: Reference | Upload | null | Expression<Compat<Reference | null>, "Person" | "~Person", {}>;
}

export interface PersonUpdateRow {
  id: In<number>;
  name?: In<string>;
  pet?: _pm0.Pet | null;
  pay?: _pm1.Note | null;
  doc?: Reference | Upload | null;
}

export interface PersonSpec {
  readonly name: "Person";
  readonly row: Person;
  readonly data: PersonData;
  readonly insert: PersonInsert;
  readonly update: PersonUpdate;
  readonly updateRow: PersonUpdateRow;
  readonly pk: number;
}

export interface PersonFields<S extends string, H extends readonly Hop[], O extends boolean> {
  readonly id: Column<O extends true ? number | null : number, S, "id", H>;
  readonly name: Column<O extends true ? string | null : string, S, "name", H>;
  readonly pet: Column<O extends true ? _pm0.Pet | null | null : _pm0.Pet | null, S, "pet", H> & { readonly "~json": true };
  readonly pay: Column<O extends true ? _pm1.Note | null | null : _pm1.Note | null, S, "pay", H>;
  readonly doc: Column<O extends true ? Reference | null | null : Reference | null, S, "doc", H> & { readonly "~json": true };
  readonly customer: CustomerPath<S, [...H, Hop<"customer", "opt", CustomerSpec>], true>;
}

export interface PersonPath<S extends string, H extends readonly Hop[], O extends boolean>
  extends RelationPath<PersonSpec, S, H>,
    PersonFields<S, H, O> {
  /** The relation query set for `load()`: `Person.objects` bound to this relation. */
  readonly objects: QuerySetOf<PersonSpec, Person, "Person", {}, never, Via<H, undefined, false, S>>;
}

export interface PersonModel extends ModelClass<PersonSpec>, PersonFields<"Person", [], false> {}

export const Person = models["Person"] as unknown as PersonModel;

// -- Customer --------------------------------------------------------------------------

/** The column values of a Customer row. */
export interface CustomerData {
  readonly id: number;
  readonly x: number | null;
  readonly own: _pm0.Pet | null;
  readonly name: string;
  readonly pet: _pm0.Pet | null;
  readonly pay: _pm1.Note | null;
  readonly doc: Reference | null;
}

/** A Customer row. To-one relations are typed on rows of queries that load them. */
export interface Customer extends CustomerData, Instance<CustomerSpec> {
  readonly visits: RelatedSet<VisitSpec, "customerId" | "customer">;
}

export type CustomerInsert = {
  x?: In<number | null>;
  own?: _pm0.Pet | null;
  name: In<string>;
  pet?: _pm0.Pet | null;
  pay?: _pm1.Note | null;
  doc?: Reference | Upload | null;
} & (
  | { id: In<number>; person?: never }
  | { person: { readonly id: In<number> }; id?: never }
);

export interface CustomerUpdate {
  id?: In<number> | Expression<Compat<number>, "Customer" | "~Customer", {}>;
  person?: { readonly id: In<number> };
  x?: In<number | null> | Expression<Compat<number | null>, "Customer" | "~Customer", {}>;
  own?: _pm0.Pet | null | Expression<Compat<_pm0.Pet | null>, "Customer" | "~Customer", {}>;
  name?: In<string> | Expression<Compat<string>, "Customer" | "~Customer", {}>;
  pet?: _pm0.Pet | null | Expression<Compat<_pm0.Pet | null>, "Customer" | "~Customer", {}>;
  pay?: _pm1.Note | null | Expression<Compat<_pm1.Note | null>, "Customer" | "~Customer", {}>;
  doc?: Reference | Upload | null | Expression<Compat<Reference | null>, "Customer" | "~Customer", {}>;
}

export interface CustomerUpdateRow {
  id: In<number>;
  person?: { readonly id: In<number> };
  x?: In<number | null>;
  own?: _pm0.Pet | null;
  name?: In<string>;
  pet?: _pm0.Pet | null;
  pay?: _pm1.Note | null;
  doc?: Reference | Upload | null;
}

export interface CustomerAttach {
  x?: In<number | null>;
  own?: _pm0.Pet | null;
}

export interface CustomerSpec {
  readonly name: "Customer";
  readonly row: Customer;
  readonly data: CustomerData;
  readonly insert: CustomerInsert;
  readonly attach: CustomerAttach;
  readonly update: CustomerUpdate;
  readonly updateRow: CustomerUpdateRow;
  readonly pk: number;
}

export interface CustomerFields<S extends string, H extends readonly Hop[], O extends boolean> {
  readonly id: Column<O extends true ? number | null : number, S, "id", H>;
  readonly x: Column<O extends true ? number | null | null : number | null, S, "x", H>;
  readonly own: Column<O extends true ? _pm0.Pet | null | null : _pm0.Pet | null, S, "own", H> & { readonly "~json": true };
  readonly name: Column<O extends true ? string | null : string, S, "name", H>;
  readonly pet: Column<O extends true ? _pm0.Pet | null | null : _pm0.Pet | null, S, "pet", H> & { readonly "~json": true };
  readonly pay: Column<O extends true ? _pm1.Note | null | null : _pm1.Note | null, S, "pay", H>;
  readonly doc: Column<O extends true ? Reference | null | null : Reference | null, S, "doc", H> & { readonly "~json": true };
  readonly visits: VisitPath<S | Many, [...H, Hop<"visits", "many", VisitSpec>], O>;
  readonly person: PersonPath<S, [...H, Hop<"person", "one", PersonSpec>], O>;
  readonly vip: VipPath<S, [...H, Hop<"vip", "opt", VipSpec>], true>;
}

export interface CustomerPath<S extends string, H extends readonly Hop[], O extends boolean>
  extends RelationPath<CustomerSpec, S, H>,
    CustomerFields<S, H, O> {
  /** The relation query set for `load()`: `Customer.objects` bound to this relation. */
  readonly objects: QuerySetOf<CustomerSpec, Customer, "Customer", {}, never, Via<H, undefined, false, S>>;
}

export interface CustomerModel extends ModelClass<CustomerSpec>, CustomerFields<"Customer", [], false> {}

export const Customer = models["Customer"] as unknown as CustomerModel;

// -- Vip -------------------------------------------------------------------------------

/** The column values of a Vip row. */
export interface VipData {
  readonly id: number;
  readonly level: number | null;
  readonly x: number | null;
  readonly own: _pm0.Pet | null;
  readonly name: string;
  readonly pet: _pm0.Pet | null;
  readonly pay: _pm1.Note | null;
  readonly doc: Reference | null;
}

/** A Vip row. To-one relations are typed on rows of queries that load them. */
export interface Vip extends VipData, Instance<VipSpec> {
}

export type VipInsert = {
  level?: In<number | null>;
  x?: In<number | null>;
  own?: _pm0.Pet | null;
  name: In<string>;
  pet?: _pm0.Pet | null;
  pay?: _pm1.Note | null;
  doc?: Reference | Upload | null;
} & (
  | { id: In<number>; base?: never }
  | { base: { readonly id: In<number> }; id?: never }
);

export interface VipUpdate {
  id?: In<number> | Expression<Compat<number>, "Vip" | "~Vip", {}>;
  base?: { readonly id: In<number> };
  level?: In<number | null> | Expression<Compat<number | null>, "Vip" | "~Vip", {}>;
  x?: In<number | null> | Expression<Compat<number | null>, "Vip" | "~Vip", {}>;
  own?: _pm0.Pet | null | Expression<Compat<_pm0.Pet | null>, "Vip" | "~Vip", {}>;
  name?: In<string> | Expression<Compat<string>, "Vip" | "~Vip", {}>;
  pet?: _pm0.Pet | null | Expression<Compat<_pm0.Pet | null>, "Vip" | "~Vip", {}>;
  pay?: _pm1.Note | null | Expression<Compat<_pm1.Note | null>, "Vip" | "~Vip", {}>;
  doc?: Reference | Upload | null | Expression<Compat<Reference | null>, "Vip" | "~Vip", {}>;
}

export interface VipUpdateRow {
  id: In<number>;
  base?: { readonly id: In<number> };
  level?: In<number | null>;
  x?: In<number | null>;
  own?: _pm0.Pet | null;
  name?: In<string>;
  pet?: _pm0.Pet | null;
  pay?: _pm1.Note | null;
  doc?: Reference | Upload | null;
}

export interface VipAttach {
  level?: In<number | null>;
}

export interface VipSpec {
  readonly name: "Vip";
  readonly row: Vip;
  readonly data: VipData;
  readonly insert: VipInsert;
  readonly attach: VipAttach;
  readonly update: VipUpdate;
  readonly updateRow: VipUpdateRow;
  readonly pk: number;
}

export interface VipFields<S extends string, H extends readonly Hop[], O extends boolean> {
  readonly id: Column<O extends true ? number | null : number, S, "id", H>;
  readonly level: Column<O extends true ? number | null | null : number | null, S, "level", H>;
  readonly x: Column<O extends true ? number | null | null : number | null, S, "x", H>;
  readonly own: Column<O extends true ? _pm0.Pet | null | null : _pm0.Pet | null, S, "own", H> & { readonly "~json": true };
  readonly name: Column<O extends true ? string | null : string, S, "name", H>;
  readonly pet: Column<O extends true ? _pm0.Pet | null | null : _pm0.Pet | null, S, "pet", H> & { readonly "~json": true };
  readonly pay: Column<O extends true ? _pm1.Note | null | null : _pm1.Note | null, S, "pay", H>;
  readonly doc: Column<O extends true ? Reference | null | null : Reference | null, S, "doc", H> & { readonly "~json": true };
  readonly base: CustomerPath<S, [...H, Hop<"base", "one", CustomerSpec>], O>;
}

export interface VipPath<S extends string, H extends readonly Hop[], O extends boolean>
  extends RelationPath<VipSpec, S, H>,
    VipFields<S, H, O> {
  /** The relation query set for `load()`: `Vip.objects` bound to this relation. */
  readonly objects: QuerySetOf<VipSpec, Vip, "Vip", {}, never, Via<H, undefined, false, S>>;
}

export interface VipModel extends ModelClass<VipSpec>, VipFields<"Vip", [], false> {}

export const Vip = models["Vip"] as unknown as VipModel;

// -- Visit -----------------------------------------------------------------------------

/** The column values of a Visit row. */
export interface VisitData {
  readonly id: number;
  readonly customerId: number | null;
}

/** A Visit row. To-one relations are typed on rows of queries that load them. */
export interface Visit extends VisitData, Instance<VisitSpec> {
}

export type VisitInsert = {
  id: In<number>;
  customerId?: In<number | null>;
  customer?: { readonly id: In<number> } | null;
};

export interface VisitUpdate {
  id?: In<number> | Expression<Compat<number>, "Visit" | "~Visit", {}>;
  customerId?: In<number | null> | Expression<Compat<number | null>, "Visit" | "~Visit", {}>;
  customer?: { readonly id: In<number> } | null;
}

export interface VisitUpdateRow {
  id: In<number>;
  customerId?: In<number | null>;
  customer?: { readonly id: In<number> } | null;
}

export interface VisitSpec {
  readonly name: "Visit";
  readonly row: Visit;
  readonly data: VisitData;
  readonly insert: VisitInsert;
  readonly update: VisitUpdate;
  readonly updateRow: VisitUpdateRow;
  readonly pk: number;
}

export interface VisitFields<S extends string, H extends readonly Hop[], O extends boolean> {
  readonly id: Column<O extends true ? number | null : number, S, "id", H>;
  readonly customerId: Column<O extends true ? number | null | null : number | null, S, "customerId", H>;
  readonly customer: CustomerPath<S, [...H, Hop<"customer", "opt", CustomerSpec>], true>;
}

export interface VisitPath<S extends string, H extends readonly Hop[], O extends boolean>
  extends RelationPath<VisitSpec, S, H>,
    VisitFields<S, H, O> {
  /** The relation query set for `load()`: `Visit.objects` bound to this relation. */
  readonly objects: QuerySetOf<VisitSpec, Visit, "Visit", {}, never, Via<H, undefined, false, S>>;
}

export interface VisitModel extends ModelClass<VisitSpec>, VisitFields<"Visit", [], false> {}

export const Visit = models["Visit"] as unknown as VisitModel;

// -- PlainParent -----------------------------------------------------------------------

/** The column values of a PlainParent row. */
export interface PlainParentData {
  readonly id: number;
  readonly pet: JsonValue | null;
}

/** A PlainParent row. To-one relations are typed on rows of queries that load them. */
export interface PlainParent extends PlainParentData, Instance<PlainParentSpec> {
}

export type PlainParentInsert = {
  id: In<number>;
  pet?: In<JsonValue | null>;
};

export interface PlainParentUpdate {
  id?: In<number> | Expression<Compat<number>, "PlainParent" | "~PlainParent", {}>;
  pet?: In<JsonValue | null> | Expression<Compat<JsonValue | null>, "PlainParent" | "~PlainParent", {}>;
}

export interface PlainParentUpdateRow {
  id: In<number>;
  pet?: In<JsonValue | null>;
}

export interface PlainParentSpec {
  readonly name: "PlainParent";
  readonly row: PlainParent;
  readonly data: PlainParentData;
  readonly insert: PlainParentInsert;
  readonly update: PlainParentUpdate;
  readonly updateRow: PlainParentUpdateRow;
  readonly pk: number;
}

export interface PlainParentFields<S extends string, H extends readonly Hop[], O extends boolean> {
  readonly id: Column<O extends true ? number | null : number, S, "id", H>;
  readonly pet: Column<O extends true ? JsonValue | null | null : JsonValue | null, S, "pet", H>;
  readonly child: PlainChildPath<S, [...H, Hop<"child", "opt", PlainChildSpec>], true>;
}

export interface PlainParentPath<S extends string, H extends readonly Hop[], O extends boolean>
  extends RelationPath<PlainParentSpec, S, H>,
    PlainParentFields<S, H, O> {
  /** The relation query set for `load()`: `PlainParent.objects` bound to this relation. */
  readonly objects: QuerySetOf<PlainParentSpec, PlainParent, "PlainParent", {}, never, Via<H, undefined, false, S>>;
}

export interface PlainParentModel extends ModelClass<PlainParentSpec>, PlainParentFields<"PlainParent", [], false> {}

export const PlainParent = models["PlainParent"] as unknown as PlainParentModel;

// -- PlainChild ------------------------------------------------------------------------

/** The column values of a PlainChild row. */
export interface PlainChildData {
  readonly id: number;
  readonly y: number | null;
  readonly pet: JsonValue | null;
}

/** A PlainChild row. To-one relations are typed on rows of queries that load them. */
export interface PlainChild extends PlainChildData, Instance<PlainChildSpec> {
}

export type PlainChildInsert = {
  y?: In<number | null>;
  pet?: In<JsonValue | null>;
} & (
  | { id: In<number>; plain?: never }
  | { plain: { readonly id: In<number> }; id?: never }
);

export interface PlainChildUpdate {
  id?: In<number> | Expression<Compat<number>, "PlainChild" | "~PlainChild", {}>;
  plain?: { readonly id: In<number> };
  y?: In<number | null> | Expression<Compat<number | null>, "PlainChild" | "~PlainChild", {}>;
  pet?: In<JsonValue | null> | Expression<Compat<JsonValue | null>, "PlainChild" | "~PlainChild", {}>;
}

export interface PlainChildUpdateRow {
  id: In<number>;
  plain?: { readonly id: In<number> };
  y?: In<number | null>;
  pet?: In<JsonValue | null>;
}

export interface PlainChildAttach {
  y?: In<number | null>;
}

export interface PlainChildSpec {
  readonly name: "PlainChild";
  readonly row: PlainChild;
  readonly data: PlainChildData;
  readonly insert: PlainChildInsert;
  readonly attach: PlainChildAttach;
  readonly update: PlainChildUpdate;
  readonly updateRow: PlainChildUpdateRow;
  readonly pk: number;
}

export interface PlainChildFields<S extends string, H extends readonly Hop[], O extends boolean> {
  readonly id: Column<O extends true ? number | null : number, S, "id", H>;
  readonly y: Column<O extends true ? number | null | null : number | null, S, "y", H>;
  readonly pet: Column<O extends true ? JsonValue | null | null : JsonValue | null, S, "pet", H>;
  readonly plain: PlainParentPath<S, [...H, Hop<"plain", "one", PlainParentSpec>], O>;
}

export interface PlainChildPath<S extends string, H extends readonly Hop[], O extends boolean>
  extends RelationPath<PlainChildSpec, S, H>,
    PlainChildFields<S, H, O> {
  /** The relation query set for `load()`: `PlainChild.objects` bound to this relation. */
  readonly objects: QuerySetOf<PlainChildSpec, PlainChild, "PlainChild", {}, never, Via<H, undefined, false, S>>;
}

export interface PlainChildModel extends ModelClass<PlainChildSpec>, PlainChildFields<"PlainChild", [], false> {}

export const PlainChild = models["PlainChild"] as unknown as PlainChildModel;

