from vali import Issue


def free(value: str, context: object) -> list[Issue] | None:
    return [Issue((), "reserved", {}, "a reserved name")] if value == "admin" else None
