/** `tsc` checks this file; nothing runs it. */

import type { Decimal, Duration, Issue, JsonValue, Type } from "vali";
import { ValidationError } from "vali";

import { Cat, Pet, type PetInput, Role, Role$Type, type Status, types, User, type UserInput, type UserPatch } from "../generated/objects.js";
import { Cat as OpenCat, type Empty, Pet as OpenPet, type User as OpenUser, type UserInput as OpenUserInput } from "../generated/extra.js";
import * as names from "../generated/cases/names.js";
import { Dogs, type DogsInput, type Kennel, type KennelInput, type Shop, type ShopInput, Tags, type Dog, type DogInput } from "../generated/lists.js";
import { type Counts, type Dogs as DogMap, type DogsInput as DogMapInput, Prices, type Record as Shelf, type RecordInput as ShelfInput } from "../generated/maps.js";
import { DecimalBox, DurationBox, JsonBox } from "../generated/scalars.js";

type Same<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : false;
const same = <A, B>(_: Same<A, B>) => {};

const user = User.parse({});
same<typeof user, User>(true);
same<User["age"], number | null | undefined>(true);
same<User["made"], Date>(true);
same<UserPatch["role"], Role | undefined>(true);
same<keyof UserPatch, "name" | "note" | "role">(true);
same<Role, "admin" | "guest">(true);
same<Status, "active" | "off">(true);
same<ReturnType<typeof User.dump>, unknown>(true);
same<ReturnType<typeof User.dumpJson>, string>(true);
same<ReturnType<typeof DecimalBox.parse>["v"], Decimal>(true);
same<ReturnType<typeof DurationBox.parse>["v"], Duration>(true);
same<ReturnType<typeof JsonBox.parse>["v"], JsonValue>(true);
Role$Type satisfies Type<Role>;
types.Pet satisfies Type<Pet, PetInput>;
const all: Record<string, Type<unknown>> = types;
[{}, {}].map(User.parse) satisfies User[];
["{}"].map(User.parseJson) satisfies User[];
[user].map(User.dumpJson) satisfies string[];

// A union narrows by its discriminator.
const pet: Pet = Pet.parse({ kind: "cat", lives: 9 });
if (pet.kind === "cat") pet.lives satisfies number;
else pet.name satisfies string;
// @ts-expect-error `lives` is of `Cat` only
pet.lives;

// The input type: a field with a default can be absent, and the keys are the ones of the JSON.
const least: UserInput = { name: "Ada", email: "a@b.co" };
const dog: PetInput = { kind: "dog", dogName: "Rex" };
same<UserInput["pets"], PetInput[] | undefined>(true);
// The input of an enum and of a type of literals is the type itself.
same<UserInput["role"], Role | undefined>(true);
same<UserInput["status"], Status | undefined>(true);
// @ts-expect-error the key of the JSON is `dogName`
const named: PetInput = { kind: "dog", name: "Rex" };
// @ts-expect-error `email` has no default
const short: UserInput = { name: "Ada" };
// @ts-expect-error a value has each field that has a default
const value: User = { name: "Ada", email: "a@b.co" };

// @ts-expect-error `note` can be absent
user.note.length;
// @ts-expect-error not a member
const role: Role = "root";
// @ts-expect-error not a field
user.nmae;
// @ts-expect-error `dump` takes a value of the type
Cat.dump({ kind: "cat", lives: "9" });
same<ReturnType<typeof Pet.check>, Pet>(true);
[pet].map(Pet.check) satisfies Pet[];
// @ts-expect-error `check` takes a value of the type, with the names of the fields
Pet.check({ kind: "dog", dogName: "Rex" });
// A named type is its target, with an input type only when an object is in it.
Tags satisfies Type<string[]>;
Dogs satisfies Type<Dogs, DogsInput>;
same<Kennel, (Dog | null)[][]>(true);
same<KennelInput, (DogInput | null)[][]>(true);
same<Shop["days"], (Date | null)[][]>(true);
same<Shop["big"], bigint[] | null>(true);
same<ShopInput["kennel"], KennelInput | undefined>(true);
// A map is a `Record`, also next to a type with this name.
Prices satisfies Type<Record<string, Decimal>, Record<string, unknown>>;
same<Counts, Record<string, number | null>>(true);
same<DogMap, Record<string, Dog>>(true);
same<DogMapInput, Record<string, DogInput>>(true);
same<Shelf["big"], Record<string, bigint>>(true);
same<ShelfInput["dogs"], Record<string, DogInput>>(true);
// @ts-expect-error a value is a `Decimal`
Prices.dump({ a: "1" });
// @ts-expect-error an item is a text
Tags.dump([1]);
// @ts-expect-error `parseJson` takes a text
User.parseJson({});
// @ts-expect-error no such mode
User.parse({}, { mode: "loose" });
// @ts-expect-error no such option
User.parse({}, { shape_only: true });
// @ts-expect-error a type does not change
User.parse = Pet.parse;

try {
  User.parse({});
} catch (error) {
  if (error instanceof ValidationError) {
    error.issues satisfies readonly Issue[];
    // @ts-expect-error the issues do not change
    error.issues.push();
  }
}

// A type with the name of a built-in type changes no field of the built-in one.
const both = names.Both.parse({});
same<names.Date, { kind: "Date"; year: number }>(true);
same<(typeof both)["myDate"], names.Date>(true);
same<(typeof both)["myDecimal"], names.Decimal>(true);
same<(typeof both)["myBytes"], names.Date | names.Pick>(true);
same<(typeof both)["stdDateTime"], Date>(true);
same<(typeof both)["stdDate"], Date>(true);
same<(typeof both)["stdTime"], Date>(true);
same<(typeof both)["stdDuration"], Duration>(true);
same<(typeof both)["stdUuid"], string>(true);
same<(typeof both)["stdJson"], JsonValue>(true);
same<(typeof both)["stdDecimal"], Decimal>(true);
same<(typeof both)["stdBytes"], Uint8Array>(true);
same<(typeof both)["myMap"], names.Map>(true);
same<(typeof both)["stdMap"], Record<string, names.Map>>(true);
same<names.RulesInput["day"], Date>(true);

// `@@extra(allow)` permits each key, and a union still narrows.
const open: OpenPet = OpenPet.parse({});
if (open.kind === "cat") {
  same<typeof open, OpenCat>(true);
  open.lives satisfies number;
  // @ts-expect-error a key that is not a field has no known type
  open.name satisfies string;
} else {
  open.name satisfies string;
}
same<OpenUser["name"], string>(true);
same<OpenUser["anything"], unknown>(true);
same<Empty, { [key: string]: unknown }>(true);
const more: OpenUserInput = { fullName: "Ada", x: 1, y: [new Date()] };
OpenCat.dump({ kind: "cat", lives: 9, x: 1 });
// @ts-expect-error a field keeps its type
const wrongName: OpenUser = { name: 1, x: 1 };
// @ts-expect-error a field is still required
const noName: OpenUser = { x: 1 };
