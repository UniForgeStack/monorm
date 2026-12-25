import sys

from ._native import run


def main() -> int:
    code, output, errors = run(f"python -m {__package__}", sys.argv[1:])
    sys.stdout.write(output)
    sys.stderr.write(errors)
    return code


if __name__ == "__main__":
    sys.exit(main())
