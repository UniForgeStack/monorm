import { registry as defaultRegistry } from "monorm";
import type { ModelClass, ModelSpec, QuerySet, Registry } from "monorm";
import { behaviorValue } from "monorm/ext";
import type { QuerySetCtor } from "monorm/ext";

/** No members: the extension changes the schema, not the query set. */
export function inheritQuerySet<B extends QuerySetCtor>(Base: B) {
  return class Inherit extends Base {};
}

/** No members: the extension changes the schema, not the instance. */
export class InheritInstance {}

/** The model class that is active for `name`: the model that overrides it, else `name` itself. */
export function modelFor(name: string, registry: Registry = defaultRegistry): ModelClass<ModelSpec> & Record<string, unknown> {
  const overrides = (behaviorValue("model_overrides", registry) ?? {}) as Readonly<Record<string, string>>;
  if (!Object.hasOwn(overrides, name)) {
    // a plain name finds the one overridden model of that name
    const tails = Object.entries(overrides).filter(([key]) => key.slice(key.lastIndexOf(".") + 1) === name);
    if (tails.length === 1) return registry.get(tails[0]![1]).model;
  }
  return registry.get(Object.hasOwn(overrides, name) ? (overrides[name] as string) : name).model;
}

export type { QuerySet };
