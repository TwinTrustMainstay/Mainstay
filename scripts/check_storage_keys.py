#!/usr/bin/env python3
"""Reject storage-key name collisions within a contract.

Enforces the storage-key naming rule documented in
``docs/ttl-strategy.md#storage-key-naming-convention``. For every crate under
``contracts/`` (test files excluded) it checks:

1. **Key enum variants.** A ``#[contracttype]`` enum whose name ends in ``Key``
   (``DataKey``, ``ConfigKey``, ...) is serialised by Soroban as
   ``[Symbol(variant_name), ..fields]``. The enum name is not part of the
   encoding, so ``DataKey::Admin`` and ``ConfigKey::Admin`` written by the same
   contract address the *same* storage slot. A variant name may therefore
   appear in only one key enum per contract.
2. **Symbol key constants.** A ``const <NAME>_KEY: Symbol =
   symbol_short!("LIT")`` (or ``Symbol::new(.., "LIT")``) addresses storage by
   its literal. Two constants with different names but the same literal are
   one slot under two names, so each literal may be used by only one
   ``*_KEY`` constant per contract.
3. **Shape.** Key enum variants are ``PascalCase`` and fit a Soroban
   ``Symbol`` (at most 32 characters); ``*_KEY`` literals contain only
   ``[A-Za-z0-9_]``.

Usage::

    python3 scripts/check_storage_keys.py            # check contracts/
    python3 scripts/check_storage_keys.py <dir>...   # check specific crates

Exits 1 and prints every violation when any rule is broken.
"""

from __future__ import annotations

import re
import sys
from collections import defaultdict
from dataclasses import dataclass
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
CONTRACTS_DIR = REPO_ROOT / "contracts"

MAX_SYMBOL_LEN = 32

CONTRACTTYPE_ENUM_RE = re.compile(
    # Line-anchored pieces only (no `\s*` that can also eat newlines inside a
    # repeated group), so the match cannot backtrack catastrophically.
    r"#\[contracttype\][^\n]*\n"  # the attribute
    r"(?:[ \t]*(?:#\[[^\n]*\]|//[^\n]*)?[ \t]*\n)*"  # more attributes / comments / blank lines
    r"[ \t]*(?:pub(?:\([^)\n]*\))?[ \t]+)?enum[ \t]+(\w+)[ \t]*\{",
)
KEY_CONST_RE = re.compile(
    r"\bconst\s+(\w+_KEY)\s*:\s*(?:soroban_sdk::)?Symbol\s*=\s*"
    r"(?:symbol_short!\(\s*\"([^\"]*)\"\s*\)"
    r"|Symbol::new\([^,]*,\s*\"([^\"]*)\"\s*\))",
)
VARIANT_RE = re.compile(r"^\s*([A-Za-z_]\w*)\s*(?:[({,=]|$)")
PASCAL_CASE_RE = re.compile(r"^[A-Z][A-Za-z0-9]*$")
KEY_LITERAL_RE = re.compile(r"^[A-Za-z0-9_]+$")
CHAR_LITERAL_RE = re.compile(r"'(?:\\[^']{1,8}|[^\\'\n])'")


@dataclass(frozen=True)
class Location:
    path: Path
    line: int

    def __str__(self) -> str:
        try:
            rel = self.path.relative_to(REPO_ROOT)
        except ValueError:
            rel = self.path
        return f"{rel.as_posix()}:{self.line}"


def strip_comments(src: str) -> str:
    """Blank out comments while keeping line numbers and string literals."""
    out = []
    i, n = 0, len(src)
    while i < n:
        c = src[i]
        char_lit = CHAR_LITERAL_RE.match(src, i) if c == "'" else None
        if char_lit:
            out.append(char_lit.group(0))
            i = char_lit.end()
        elif c == '"':
            j = i + 1
            while j < n and src[j] != '"':
                j += 2 if src[j] == "\\" else 1
            out.append(src[i : j + 1])
            i = j + 1
        elif src.startswith("//", i):
            j = src.find("\n", i)
            j = n if j == -1 else j
            i = j
        elif src.startswith("/*", i):
            j = src.find("*/", i + 2)
            j = n if j == -1 else j + 2
            out.append("\n" * src.count("\n", i, j))
            i = j
        else:
            out.append(c)
            i += 1
    return "".join(out)


def enum_body(src: str, open_brace: int) -> tuple[str, int]:
    """Return the text between the enum's braces and the index after it."""
    depth = 0
    for i in range(open_brace, len(src)):
        if src[i] == "{":
            depth += 1
        elif src[i] == "}":
            depth -= 1
            if depth == 0:
                return src[open_brace + 1 : i], i + 1
    raise ValueError("unbalanced braces in enum")


def top_level_variants(body: str) -> list[tuple[str, int]]:
    """Variant names (with body-relative line offsets) at nesting depth 0."""
    variants = []
    depth = 0
    line = 0
    start_of_item = True
    for raw in body.split("\n"):
        stripped = raw.strip()
        if depth == 0 and start_of_item and stripped and not stripped.startswith("#"):
            m = VARIANT_RE.match(raw)
            if m:
                variants.append((m.group(1), line))
        for ch in raw:
            if ch in "({[":
                depth += 1
            elif ch in ")}]":
                depth -= 1
        if depth == 0 and stripped:
            start_of_item = stripped.endswith(",") or stripped.startswith("#")
        line += 1
    return variants


def is_test_file(path: Path) -> bool:
    name = path.name
    return (
        "tests" in path.parts
        or name in {"test.rs", "tests.rs"}
        or name.startswith("test_")
        or name.endswith("_test.rs")
        or name.endswith("_tests.rs")
    )


def check_crate(crate: Path) -> list[str]:
    errors: list[str] = []
    variant_owners: dict[str, list[tuple[str, Location]]] = defaultdict(list)
    literal_owners: dict[str, list[tuple[str, Location]]] = defaultdict(list)

    for path in sorted((crate / "src").rglob("*.rs")):
        if is_test_file(path):
            continue
        src = strip_comments(path.read_text(encoding="utf-8"))

        for m in CONTRACTTYPE_ENUM_RE.finditer(src):
            enum_name = m.group(1)
            if not enum_name.endswith("Key"):
                continue
            body, _ = enum_body(src, m.end() - 1)
            base_line = src.count("\n", 0, m.end()) + 1
            for variant, offset in top_level_variants(body):
                loc = Location(path, base_line + offset)
                variant_owners[variant].append((enum_name, loc))
                if not PASCAL_CASE_RE.match(variant):
                    errors.append(f"{loc}: {enum_name}::{variant} is not PascalCase")
                if len(variant) > MAX_SYMBOL_LEN:
                    errors.append(
                        f"{loc}: {enum_name}::{variant} is {len(variant)} characters; "
                        f"Soroban symbols allow at most {MAX_SYMBOL_LEN}"
                    )

        for m in KEY_CONST_RE.finditer(src):
            name = m.group(1)
            literal = m.group(2) if m.group(2) is not None else m.group(3)
            loc = Location(path, src.count("\n", 0, m.start()) + 1)
            literal_owners[literal].append((name, loc))
            if not KEY_LITERAL_RE.match(literal):
                errors.append(f'{loc}: {name} = "{literal}" may only contain [A-Za-z0-9_]')

    for variant, owners in sorted(variant_owners.items()):
        enums = {enum for enum, _ in owners}
        if len(enums) > 1:
            where = ", ".join(f"{enum}::{variant} ({loc})" for enum, loc in owners)
            errors.append(
                f"{crate.name}: storage key variant '{variant}' is defined in more than one "
                f"key enum and would address the same slot: {where}"
            )

    for literal, owners in sorted(literal_owners.items()):
        names = {name for name, _ in owners}
        if len(names) > 1:
            where = ", ".join(f"{name} ({loc})" for name, loc in owners)
            errors.append(
                f'{crate.name}: storage key literal "{literal}" is used by more than one '
                f"*_KEY constant: {where}"
            )

    return errors


def main(argv: list[str]) -> int:
    crates = [Path(a).resolve() for a in argv] or sorted(
        p for p in CONTRACTS_DIR.iterdir() if (p / "src").is_dir()
    )
    errors = [e for crate in crates for e in check_crate(crate)]
    if errors:
        for e in errors:
            print(f"VIOLATION: {e}")
        print(
            f"\nFound {len(errors)} storage-key violation(s). "
            "See docs/ttl-strategy.md#storage-key-naming-convention."
        )
        return 1
    print(f"Storage keys are unique within each of {len(crates)} contract(s).")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
