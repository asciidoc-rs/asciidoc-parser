#!/usr/bin/env python3
"""Builds the fuzz seed corpora from the repository's own AsciiDoc material.

Seeds come from two places:

* every `.adoc` file under `ref/` (the AsciiDoc language reference), and
* every string literal passed directly to `.parse(...)` in the parser crate's
  sources (its unit and integration test fixtures).

Each seed is written to `corpus/<target>/` under a content-hash file name, so
re-running the script is idempotent and never disturbs entries the fuzzer has
added itself. The `include` target's input starts with a safe-mode byte, so its
seeds are prefixed with one (cycling through all four modes).

Usage, from the `fuzz/` directory:

    python3 seed_corpus.py
"""

import hashlib
import pathlib
import re
import sys

FUZZ_DIR = pathlib.Path(__file__).resolve().parent
REPO = FUZZ_DIR.parent
TARGETS = ["parse", "render", "include"]

# The opening of a string literal passed straight to `.parse(`: a plain
# literal, or a raw literal with any number of hashes.
PARSE_CALL = re.compile(r'\.parse\(\s*(r(#*)"|")')

SIMPLE_ESCAPES = {
    "n": "\n",
    "r": "\r",
    "t": "\t",
    "0": "\0",
    "\\": "\\",
    '"': '"',
    "'": "'",
}


def read_plain_literal(src, start):
    """Decodes a non-raw Rust string literal whose body begins at `start`."""

    out = []
    i = start
    while i < len(src):
        ch = src[i]
        if ch == '"':
            return "".join(out)

        if ch != "\\":
            out.append(ch)
            i += 1
            continue

        esc = src[i + 1 : i + 2]
        if esc in SIMPLE_ESCAPES:
            out.append(SIMPLE_ESCAPES[esc])
            i += 2

        elif esc == "\n":
            # A line continuation skips the newline and any leading whitespace
            # on the next line.
            i += 2
            while i < len(src) and src[i] in " \t\r\n":
                i += 1

        elif esc == "u":
            close = src.index("}", i)
            out.append(chr(int(src[i + 3 : close].replace("_", ""), 16)))
            i = close + 1

        elif esc == "x":
            out.append(chr(int(src[i + 2 : i + 4], 16)))
            i += 4

        else:
            return None

    return None


def extract_parse_literals(path):
    src = path.read_text(encoding="utf-8")
    for match in PARSE_CALL.finditer(src):
        body_start = match.end()
        if match.group(1) == '"':
            literal = read_plain_literal(src, body_start)
        else:
            terminator = '"' + match.group(2)
            end = src.find(terminator, body_start)
            literal = None if end < 0 else src[body_start:end]

        if literal:
            yield literal


def collect_seeds():
    seeds = set()
    for path in sorted((REPO / "ref").rglob("*.adoc")):
        seeds.add(path.read_text(encoding="utf-8", errors="replace"))

    for path in sorted((REPO / "parser").rglob("*.rs")):
        seeds.update(extract_parse_literals(path))

    return sorted(seeds)


def write_seed(target_dir, data):
    name = hashlib.sha1(data).hexdigest()
    (target_dir / name).write_bytes(data)


def main():
    seeds = collect_seeds()
    for target in TARGETS:
        target_dir = FUZZ_DIR / "corpus" / target
        target_dir.mkdir(parents=True, exist_ok=True)
        for index, seed in enumerate(seeds):
            data = seed.encode("utf-8")
            if target == "include":
                data = bytes([index % 4]) + data

            write_seed(target_dir, data)

    print(f"wrote {len(seeds)} seeds to each of: {', '.join(TARGETS)}", file=sys.stderr)


if __name__ == "__main__":
    main()
