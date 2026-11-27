// Unit tests of the page paths (src/paths.ts): `<base>/<label>/<lower-case model name>` from the identity `label.Model`.
import assert from "node:assert/strict";
import { test } from "node:test";

import { pagePath, parse, withIdentity } from "../src/paths.ts";

test("a page path is the label and the lower-case model name", () => {
  assert.equal(pagePath("shop.OrderLine"), "shop/orderline");
  assert.equal(pagePath("Note"), "admin/note");
});

test("parse reads the page path, and the site list gives the identity", () => {
  assert.deepEqual(parse("/admin", "/admin"), { page: "home" });
  assert.deepEqual(parse("/admin/-/login", "/admin"), { page: "login" });
  assert.deepEqual(parse("/admin/-/password", "/admin"), { page: "password" });
  assert.deepEqual(parse("/admin/shop/orderline", "/admin"), { page: "list", resource: "shop/orderline" });
  assert.deepEqual(parse("/admin/shop/orderline/1,a%2Cb", "/admin"), { page: "detail", resource: "shop/orderline", key: "1,a%2Cb" });
  assert.deepEqual(parse("/admin/shop/orderline/1/edit", "/admin"), { page: "edit", resource: "shop/orderline", key: "1" });
  assert.deepEqual(parse("/admin/shop/orderline/-/new", "/admin"), { page: "new", resource: "shop/orderline" });
  const names = ["shop.OrderLine", "auth.Role"];
  assert.deepEqual(withIdentity(parse("/admin/shop/orderline/1", "/admin"), names), { page: "detail", resource: "shop.OrderLine", key: "1" });
  assert.deepEqual(withIdentity(parse("/admin/shop/nope", "/admin"), names), { page: "list", resource: "shop/nope" });
  assert.deepEqual(withIdentity({ page: "home" }, names), { page: "home" });
});
