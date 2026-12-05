"""The permission names of an admin site in the permission tables: sync, stale names and seeded roles.

The admin defines the interface (`PermissionStore`) and the reports. A package provides the store through a
`monorm.admin_permissions` entry point (`<module>:<attr>`), so the admin names no app.
"""

from __future__ import annotations

import importlib
import importlib.metadata
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Mapping, Protocol, Sequence

from . import _native

if TYPE_CHECKING:
    from .db import Database

__all__ = ["PermissionStore", "RoleSeedReport", "SyncReport"]

GROUP = "monorm.admin_permissions"


@dataclass(frozen=True)
class SyncReport:
    """What ``Admin.sync_permissions`` did."""

    created: int
    """Names that the call added to the permission tables."""
    stale: tuple[str, ...] = ()
    """Names in the permission tables, under a label of this site, that the strategy no longer lists. Reported, never deleted."""


@dataclass(frozen=True)
class RoleSeedReport:
    """What ``Admin.seed_roles`` did."""

    roles_created: tuple[str, ...] = field(default=())
    """Names of the roles that the call created."""
    grants: int = 0
    """Role and permission pairs that the call added."""


class PermissionStore(Protocol):
    """What the admin needs from the package that owns the permission tables. A failure that the user can fix is a ``ValueError``."""

    async def sync(self, names: Sequence[str], labels: Sequence[str], database: Database) -> SyncReport:
        """Creates the names that the tables lack and reports the stale ones under ``labels``. It deletes nothing."""
        ...

    async def seed(self, grants: Mapping[str, Sequence[str]], database: Database) -> RoleSeedReport:
        """Creates each role of ``grants`` (role name to permission names) that is absent and adds the pairs that are absent. It never deletes."""
        ...


def _store() -> PermissionStore:
    entries = sorted({e.value: e for e in importlib.metadata.entry_points(group=GROUP)}.values(), key=lambda e: e.name)
    if not entries:
        raise ValueError(f"no package provides the permission tables: install one that registers a `{GROUP}` entry point (the auth app does)")
    if len(entries) > 1:
        raise ValueError(f"the packages {' and '.join(f'`{e.value}`' for e in entries)} both provide the permission tables; uninstall one")
    module, _, attr = entries[0].value.partition(":")
    store: PermissionStore = getattr(importlib.import_module(module), attr)
    return store


async def sync(names: Sequence[str], labels: Sequence[str], database: Database) -> SyncReport:
    return await _store().sync(names, labels, database)


async def seed(roles: Mapping[str, Sequence[str]], names: Sequence[str], database: Database) -> RoleSeedReport:
    """Expands the patterns of each role against ``names``, then lets the store write them. A second run changes nothing."""
    if not roles:
        return RoleSeedReport()
    wanted = {role: _native.admin_role_grants(list(patterns), list(names), role) for role, patterns in roles.items()}
    return await _store().seed(wanted, database)
