// `modelFor` and the expanded models from the schema language to the database; needs the `inherit` extension (run `npm run assemble` in languages/js).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { connect, loads, Registry } from '../../../../languages/js/dist/src/index.js';
import { modelFor } from '../../../../languages/js/extensions/inherit/index.js';
const fixture = readFileSync(new URL('../fixtures/schema.prisma', import.meta.url), 'utf8');

// loads() discovers direct package dependencies from the consumer's working directory.
process.chdir(new URL('../../../../languages/js/', import.meta.url).pathname);

async function run(provider, url) {
  const registry = new Registry();
  const { MyUser, Admin, Role, Team, UserTeam, AdminTeam, ...rest } = loads(fixture, { registry, database: { provider } });
  assert.deepEqual(Object.keys(rest), []);
  assert.equal(modelFor('User', registry), MyUser);
  assert.equal(modelFor('Admin', registry), Admin);
  assert.equal(modelFor('Role', registry), Role);
  const db = await connect(url, { registry, default: false });
  await db.dropTables();
  await db.createTables();
  try {
    const User = modelFor('User', registry);
    const [user] = await User.objects.using(db).insertMany([{ email: 'a@b.c', bio: 'hi' }]).returning();
    const [admin] = await Admin.objects.using(db).insertMany([{ email: 'x@y.z' }]).returning();
    assert.equal(user.email, 'a@b.c');
    assert.equal(user.bio, 'hi');
    assert.ok(user.createdAt instanceof Date);
    assert.equal(admin.level, 1);
    await Role.objects.using(db).insertMany([{ name: 'staff', userRolesId: user.pk }, { name: 'root', adminRolesId: admin.pk }]);
    assert.deepEqual((await user.roles.using(db).all()).map((r) => r.name), ['staff']);
    assert.deepEqual((await admin.roles.using(db).all()).map((r) => r.name), ['root']);
    const teams = await Team.objects.using(db).insertMany([{ name: 'ops' }, { name: 'dev' }, { name: 'qa' }]).returning();
    await UserTeam.objects.using(db).insertMany([{ userId: user.pk, teamId: teams[0].pk }, { userId: user.pk, teamId: teams[1].pk }]);
    await AdminTeam.objects.using(db).insertMany([{ adminId: admin.pk, teamId: teams[2].pk }]);
    assert.deepEqual((await user.teams.using(db).all()).map((t) => t.name).sort(), ['dev', 'ops']);
    assert.deepEqual((await admin.teams.using(db).all()).map((t) => t.name), ['qa']);
    // a linked relation of the abstract base resolves its hops on each child
    const [loadedUser] = await User.objects.using(db).load(User.squads).all();
    assert.deepEqual(loadedUser.squads.map((t) => t.name).sort(), ['dev', 'ops']);
    const [loadedAdmin] = await Admin.objects.using(db).load(Admin.squads).all();
    assert.deepEqual(loadedAdmin.squads.map((t) => t.name), ['qa']);
    assert.deepEqual((await User.objects.using(db).filter(User.squads.name.eq('ops')).all()).map((u) => u.email), ['a@b.c']);
    assert.equal(await Admin.objects.using(db).filter(Admin.squads.name.eq('ops')).count(), 0);
    assert.deepEqual((await teams[0].userTeams.using(db).all()).map((u) => u.email), ['a@b.c']);
    assert.deepEqual((await teams[2].adminTeams.using(db).all()).map((a) => a.email), ['x@y.z']);
  } finally {
    await db.close();
  }
}

// A model-name argument that names no model fails at the name, one case for each kind.
for (const [attribute, position] of [['@@inherit.override("Nope")', '3:21'], ['...Nope', '3:2'], ['...B\n ...Nope', '4:2']]) {
  assert.throws(() => loads(`model A {\n id Int @id\n ${attribute}\n}\nmodel B {\n @@inherit.abstract\n}\n`, { registry: new Registry() }), (e) => e.message.includes(`:${position}: unknown model Nope`), attribute);
}

// A spread that cannot work, and the attribute form, fail at the line.
for (const [lines, message] of [
  ['...Plain', ':3:2: ...Plain: `Plain` is not abstract; use `@@inherit.override("Plain")`'],
  ['...Address', ':3:2: model A: `...Address`: Address is a type or an enum; a spread of one in a model is not supported yet'],
  ['@@inherit.extends([Plain, "Other"])', ':3:2: model A: @@inherit.extends is not written as an attribute; write the lines `...Plain` and `...Other`'],
]) {
  assert.throws(() => loads(`model A {\n id Int @id\n ${lines}\n}\nmodel Plain {\n id Int @id\n}\ntype Address {\n city String\n}\n`, { registry: new Registry() }), (e) => e.message.includes(message), lines);
}

// The base columns come first in spread order, from any place in the model and through a base that spreads another.
const bases = 'model Root {\n a Int\n @@inherit.abstract\n}\nmodel Mid {\n b Int\n ...Root\n @@inherit.abstract\n}\nmodel Other {\n c Int\n @@inherit.abstract\n}\n';
for (const body of ['...Mid\n ...Other\n id Int @id\n d Int', 'id Int @id\n ...Mid\n d Int\n ...Other', 'id Int @id\n d Int\n ...Mid\n ...Other']) {
  const { A } = loads(`${bases}model A {\n ${body}\n}\n`, { registry: new Registry() });
  assert.deepEqual([...A._meta.fields.keys()], ['a', 'b', 'c', 'id', 'd'], body);
}

await run('sqlite', 'sqlite://:memory:');
console.log('inherit node ok');
