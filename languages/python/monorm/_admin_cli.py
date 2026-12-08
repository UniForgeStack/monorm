"""``python -m monorm admin``: serves the admin of this project.

The settings come from the ``[admin]`` section (see ``monorm_core::settings``). The ``app`` setting names the
``Admin`` object (``module:attr``). The ``setup`` setting names a function (``module:function``, sync or async)
that connects the database, the extensions and the file storage as the application does. Without ``setup``
the admin connects to the environment variable of ``[database] url_env`` (``MONORM_DATABASE_URL`` by default) after it imports ``app``.
"""

from __future__ import annotations

import asyncio
import importlib
import inspect
import json
import os
import signal
import sys
from typing import Any

from . import _native


def _load(spec: str, what: str) -> Any:
    module_name, _, attr = spec.partition(":")
    try:
        obj: Any = importlib.import_module(module_name)
        for part in attr.split("."):
            obj = getattr(obj, part)
    except (ImportError, AttributeError) as e:
        raise RuntimeError(f"{what} `{spec}`: {e}") from None
    return obj


class _SettingsError(Exception):
    """A wrong setting or a missing secret: exit code 2."""


async def _open(config: dict[str, Any]) -> tuple[Any, Any]:
    """Imports the admin, runs the setup hook and gives the admin with its connected database."""
    from .admin import Admin
    from .db import connect, get_database
    from .errors import NotConnected

    admin = _load(config["app"], "admin.app")
    if not isinstance(admin, Admin):
        raise RuntimeError(f"admin.app `{config['app']}` is not a monorm.admin.Admin")
    if config["setup"] is not None:
        result = _load(config["setup"], "admin.setup")()
        if inspect.isawaitable(result):
            await result
    if config.get("base_path"):  # the deploy knows the gateway path: the setting wins over the option of the object
        admin.base_path = config["base_path"]
    if config.get("switcher"):
        admin.switcher_settings = config["switcher"]
    try:
        db = get_database()
    except NotConnected:
        name = config.get("url_env") or "MONORM_DATABASE_URL"
        url = os.environ.get(name)
        if not url:
            raise RuntimeError(f"no database: the setup hook did not connect, and {name} is not set") from None
        db = await connect(url)
    return admin, db


async def _sync(config: dict[str, Any]) -> int:
    from .admin import AdminConfigError

    admin, db = await _open(config)
    try:
        try:
            synced = await admin.sync_permissions(db)
            seeded = await admin.seed_roles(db)
        except AdminConfigError as e:
            raise _SettingsError(str(e)) from None
    finally:
        await db.close()
    print(f"permissions: {synced.created} created, {len(synced.stale)} stale")
    for name in synced.stale:
        print(f"stale: {name}")
    print(f"roles: {len(seeded.roles_created)} created, {seeded.grants} grants added")
    return 0


async def _serve(config: dict[str, Any]) -> int:
    # Before the server logs `listening`: a SIGTERM sent on that line must not meet the default action.
    loop = asyncio.get_running_loop()
    stopping = asyncio.Event()
    for name in (signal.SIGTERM, signal.SIGINT):
        loop.add_signal_handler(name, stopping.set)
    admin, db = await _open(config)
    try:
        identity = admin._identity
        if identity is None:
            raise _SettingsError("the admin needs an identity: pass Admin(identity=...)")
        try:
            identity.check()
        except (RuntimeError, ValueError) as e:
            raise _SettingsError(str(e)) from None
        site = admin._site(db._registry)
        try:
            server = await site.serve(db._engine, json.dumps(config), db, admin._host(site.handles), os.environ.get("MONORM_ADMIN_SECRET"))
        except ValueError as e:
            raise _SettingsError(str(e)) from None
        waiting = asyncio.ensure_future(server.wait())
        await asyncio.wait([waiting, asyncio.ensure_future(stopping.wait())], return_when=asyncio.FIRST_COMPLETED)
        if stopping.is_set():
            await server.stop()
        await waiting
    finally:
        await db.close()
    return 0


def run(args: list[str]) -> int | None:
    """The `monorm.commands` entry of `admin`: exit code (0 after a clean stop, 2 for wrong settings or arguments, 1 otherwise), or None for `admin init`, which the Rust command line runs (the admin crate registers it)."""
    if args[:1] == ["init"]:
        return None
    if args not in ([], ["sync-permissions"]):
        print(f"error: unknown admin command {' '.join(args)}\n(see `python -m monorm --help`)", file=sys.stderr)
        return 2
    try:
        config = json.loads(_native.admin_settings(os.getcwd()))
    except ValueError as e:
        print(f"error: {e}", file=sys.stderr)
        return 2
    if os.getcwd() not in sys.path:
        sys.path.insert(0, os.getcwd())
    try:
        return asyncio.run(_sync(config) if args else _serve(config))
    except _SettingsError as e:
        print(f"error: {e}", file=sys.stderr)
        return 2
    except Exception as e:  # the command reports errors, not tracebacks
        print(f"error: {e}", file=sys.stderr)
        return 1
