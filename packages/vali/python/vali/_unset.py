from __future__ import annotations

import enum
from typing import Final, Literal


# An enum with one member is the only form that `is` narrows in both type checkers.
class Unset(enum.Enum):
    """The type of `UNSET`."""

    UNSET = "UNSET"

    def __bool__(self) -> Literal[False]:
        return False

    def __repr__(self) -> str:
        return "UNSET"


UNSET: Final = Unset.UNSET
"""The value of an `@optional` field that the data does not have. It is not `None`, which is `null`."""
