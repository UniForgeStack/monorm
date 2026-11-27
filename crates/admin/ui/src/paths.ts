// The page paths of the admin: pure, so that the unit tests run it without a browser.

export type Route =
  | { page: "login" }
  | { page: "password" }
  | { page: "home" }
  | { page: "list"; resource: string }
  | { page: "detail"; resource: string; key: string }
  | { page: "new"; resource: string }
  | { page: "edit"; resource: string; key: string };

/** The page path of a resource: `<label>/<lower-case model name>` from its identity `label.Model` (a model with no app has the label `admin`). */
export function pagePath(identity: string): string {
  const dot = identity.indexOf(".");
  return dot < 0 ? `admin/${identity.toLowerCase()}` : `${identity.slice(0, dot)}/${identity.slice(dot + 1).toLowerCase()}`;
}

/** The route of a page with its resource named by identity: `parse` reads a page path, and the site list says which resource has it. */
export function withIdentity(route: Route, identities: string[]): Route {
  if (!("resource" in route)) return route;
  const found = identities.find((n) => pagePath(n) === route.resource);
  return found === undefined ? route : { ...route, resource: found };
}

/** `<base>/-/login`, `<base>/-/password`, `<base>/<label>/<model>`, `<base>/<label>/<model>/<key>`, `<base>/<label>/<model>/<key>/edit` and `<base>/<label>/<model>/-/new`: `-` is no label and no key. The resource of the route is the page path `<label>/<model>`. */
export function parse(pathname: string, base: string): Route {
  const rest = pathname.startsWith(base) ? pathname.slice(base.length) : pathname;
  const parts = rest.split("/").filter((p) => p !== "");
  const [label, model, second, third] = parts;
  if (label === undefined) return { page: "home" };
  if (label === "-") return model === "password" ? { page: "password" } : { page: "login" };
  if (model === undefined) return { page: "list", resource: decodeURIComponent(label) };
  const resource = `${decodeURIComponent(label)}/${decodeURIComponent(model)}`;
  if (second === undefined) return { page: "list", resource };
  if (second === "-" && third === "new") return { page: "new", resource };
  if (third === "edit") return { page: "edit", resource, key: second };
  return { page: "detail", resource, key: second };
}
