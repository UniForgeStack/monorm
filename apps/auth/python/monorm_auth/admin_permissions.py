"""The permission tables for the admin: the `monorm.admin_permissions` entry point (`store`)."""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from typing import TYPE_CHECKING, Any

from monorm.admin import PermissionStore, RoleSeedReport, SyncReport

from .permissions import _active_model, split_perm, sync_permissions

if TYPE_CHECKING:
    from monorm import Database


def _model(name: str, registry: Any) -> Any:
    try:
        return _active_model(name, registry)
    except Exception:
        raise ValueError(f"the schema has no auth model {name}: import the auth app in schema.prisma") from None


class _Store:
    async def sync(self, names: Sequence[str], labels: Sequence[str], database: Database) -> SyncReport:
        registry = database._registry
        permission = _model("Permission", registry)
        created = await sync_permissions(names, using=database, registry=registry)
        rows = await permission.objects.using(database).filter(permission.label.in_(list(labels)))
        known = set(names)
        stale = sorted(f"{r.label}.{r.codename}" for r in rows if f"{r.label}.{r.codename}" not in known)
        return SyncReport(created, tuple(stale))

    async def seed(self, grants: Mapping[str, Sequence[str]], database: Database) -> RoleSeedReport:
        registry = database._registry
        roles = list(grants)
        role_model = _model("Role", registry)
        permission_model = _model("Permission", registry)
        through = _model("RolePermission", registry)
        existing = {r.name: r for r in await role_model.objects.using(database).filter(role_model.name.in_(roles))}
        missing = [name for name in roles if name not in existing]
        if missing:
            await role_model.objects.using(database).insert_many([{"name": name} for name in missing]).on_conflict(role_model.name, update=False)
            existing = {r.name: r for r in await role_model.objects.using(database).filter(role_model.name.in_(roles))}
        codes = {split_perm(n) for names in grants.values() for n in names}
        permissions = {
            (p.label, p.codename): p
            for p in await permission_model.objects.using(database).filter(permission_model.label.in_(sorted({label for label, _ in codes})))
        }
        absent = sorted(f"{label}.{codename}" for label, codename in codes if (label, codename) not in permissions)
        if absent:
            raise ValueError(f"the permissions {absent} are not in the auth tables: run sync-permissions first")
        pairs = [
            {"role_id": existing[role].id, "permission_id": permissions[split_perm(n)].id}
            for role, names in grants.items()
            for n in names
        ]
        inserted = 0
        if pairs:
            inserted = await through.objects.using(database).insert_many(pairs).on_conflict(through.role_id, through.permission_id, update=False)
        return RoleSeedReport(tuple(missing), inserted)


store: PermissionStore = _Store()
