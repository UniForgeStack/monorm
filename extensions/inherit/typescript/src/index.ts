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

/** The model class that is active for the identity `name`: the model that overrides it, else `name` itself. */
export function modelFor(name: string, registry: Registry = defaultRegistry): ModelClass<ModelSpec> & Record<string, unknown> {
  const overrides = (behaviorValue("model_overrides", registry) ?? {}) as Readonly<Record<string, string>>;
  return registry.get(Object.hasOwn(overrides, name) ? (overrides[name] as string) : name).model;
}

export type { QuerySet };
