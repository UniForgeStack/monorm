/** Permission names (`"blog.add_post"`), `modelPermissionNames()` and `syncPermissions()`. */

import { registry as defaultRegistry, type Database, type ModelClass, type ModelSpec, type Registry } from "../index.js";
import { behaviorValue } from "../ext.js";

export const ACTIONS = ["add", "change", "delete", "view"] as const;

export type AnyModel = ModelClass<ModelSpec> & Record<string, any>;

/** `"blog.add_post"` is the label `blog` and the codename `add_post`. */
export function splitPerm(perm: string): [label: string, codename: string] {
  const dot = perm.indexOf(".");
  if (dot < 1 || dot === perm.length - 1) throw new TypeError(`permission ${JSON.stringify(perm)} must have the form '<label>.<codename>'`);
  return [perm.slice(0, dot), perm.slice(dot + 1)];
}

/**
 * The model class for `name`: the model that overrides it, else `name` itself.
 * The app does not depend on the package of the extension that overrides models, so it reads `model_overrides` itself.
 *
 * @internal
 */
export function activeModel(name: string, registry: Registry = defaultRegistry): AnyModel {
  const overrides = (behaviorValue("model_overrides", registry) ?? {}) as Readonly<Record<string, string>>;
  // the auth models have the identity `auth.<name>`
  const key = [`auth.${name}`, name].find((k) => Object.hasOwn(overrides, k));
  return registry.get(key === undefined ? name : overrides[key]!).model as AnyModel;
}

/** The Django-style names `<label>.<action>_<model name in lower case>`: `add`, `change`, `delete` and `view` for each model. */
export function modelPermissionNames(models: readonly ModelClass<ModelSpec>[], label: string): string[] {
  return models.flatMap((m) => ACTIONS.map((action) => `${label}.${action}_${m._meta.name.toLowerCase()}`));
}

/**
 * Creates the permissions in `names` (`<label>.<codename>`) that are absent, in one bulk insert; rows that exist stay.
 * It deletes nothing. The `name` of a new row is `Can <codename with spaces>`. Returns the number of new rows.
 */
export async function syncPermissions(
  names: readonly string[],
  options: { using?: Database; registry?: Registry } = {},
): Promise<number> {
  if (typeof names === "string") throw new TypeError("names must be a list of permission names, not one string");
  const Permission = activeModel("Permission", options.registry);
  const rows = [...new Set(names)].map((n) => {
    const [label, codename] = splitPerm(n);
    return { label, codename, name: `Can ${codename.replaceAll("_", " ")}` };
  });
  if (rows.length === 0) return 0;
  const query = Permission.objects.using(options.using).insertMany(rows);
  return (await query.onConflict([Permission.label, Permission.codename], { update: false })) as number;
}
