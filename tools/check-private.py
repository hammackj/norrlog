#!/usr/bin/env python3
"""Fail if a tracked file names something kept out of the public repository.

Tests and comments are written from real play, and real character names and
install paths have crept back in after being scrubbed once. This checks every
tracked text file for:

- character names that were removed on purpose. They are stored as SHA-256
  hashes of the lowercased word, so this file does not publish them itself.
  A hash only hides a name from a casual read; it is not a secret.
- personal install paths.

Fixtures use made-up names instead (Tharn, Brennagh, Orrin, Mirela, Garrow).

    tools/check-private.py            # the tracked tree
    tools/check-private.py FILE...    # just these files
    tools/check-private.py --refs REF... [^REF...]
        # everything a push of these refs publishes: every file in every
        # commit reachable from them, every commit message, author and
        # committer, and annotated tags' messages and taggers; ^REF leaves
        # out what is already published there

Findings name where (file, or commit and field), never the text found.
"""

import functools
import hashlib
import re
import subprocess
import sys

# sha256(lowercased word) of each excluded character name.
NAMES = {
    "e23e04048edf589c207d8670163ec22f75abf0e49231e827e995934f0f07a5cf",
    "2c629ffd59b2210bad8466ef5520199e2c0a183af35d5797a3744629ee603f0d",
    "0011912b589c2fa4fecf0a80f2d45daa93373ee5b903435c101c951ea6489544",
    "0a7c61ff60fa02ed5932ff73fb2f878c530b7a635b7f81de8c6df9b40853affe",
    "a19bb8f2e9bbfc376af36c2cccb1b73ad4d3bfd9eaf8565578aa894e9e0902d6",
    "3b9f784fd164c5b939961f5bcb90c9947b3a69893ec0c79bae10238f82ad1af2",
}

# Paths that only exist on the developer's machine. The author's handle is
# public on purpose (the author line, the palette name, the project URLs);
# their home directory and game drive are not.
# Built in pieces, so the history rewrite that scrubs these paths leaves
# this list alone.
PATHS = [
    re.compile("/home/" + "hammackj" + r"\b"),
    re.compile("/mnt/" + "Games" + r"\b"),
]

# The checker itself names the patterns.
SKIP = {"tools/check-private.py"}

WORD = re.compile(r"[A-Za-z]+")


@functools.lru_cache(maxsize=None)
def hidden_name(word):
    """Whether an excluded name is in `word`, alone or run into more letters
    ("Namex" for a second character)."""
    for i in range(len(word)):
        for j in range(i + 4, min(len(word), i + 12) + 1):
            if hashlib.sha256(word[i:j].encode()).hexdigest() in NAMES:
                return True
    return False


def files():
    if len(sys.argv) > 1:
        return sys.argv[1:]
    out = subprocess.run(
        ["git", "ls-files", "-z"], check=True, capture_output=True
    ).stdout
    return [f for f in out.decode().split("\0") if f]


def flags(text):
    """What in `text` is private, as kinds, never the text itself."""
    out = []
    for w in WORD.findall(text):
        if hidden_name(w.lower()):
            out.append(f"an excluded character name ({w[0]}…)")
    for p in PATHS:
        if p.search(text):
            out.append(f"a personal path ({p.pattern})")
    return out


def git(*args, data=None):
    return subprocess.run(
        ["git", *args], check=True, capture_output=True, input=data
    ).stdout


def objects(refs):
    """(sha, type, path) for every object reachable from `refs`."""
    out = git("rev-list", "--objects", "--no-object-names", *refs).decode().split()
    kinds = git("cat-file", "--batch-check=%(objectname) %(objecttype)",
                data="\n".join(out).encode()).decode().split("\n")
    return [k.split() for k in kinds if k]


def batch(shas):
    """Contents of each object, in order, through one cat-file process."""
    proc = subprocess.Popen(["git", "cat-file", "--batch"],
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    for sha in shas:
        proc.stdin.write(sha.encode() + b"\n")
        proc.stdin.flush()
        header = proc.stdout.readline().split()
        size = int(header[2])
        body = proc.stdout.read(size)
        proc.stdout.read(1)
        yield sha, body
    proc.stdin.close()
    proc.wait()


def check_refs(refs):
    """Scan what pushing `refs` publishes. Blobs are named by a path they
    have in some commit, found only for the blobs that are flagged."""
    found = 0
    objs = objects(refs)
    # Annotated tags are not reached by rev-list from the commit they tag.
    # `^REV` excludes what is reachable from REV: what a push adds.
    tags = [r for r in refs if not r.startswith("^")
            and git("cat-file", "-t", r).decode().strip() == "tag"]
    commits = [s for s, t in objs if t == "commit"]
    blobs = [s for s, t in objs if t == "blob"]
    for sha, body in batch(commits + tags):
        head, _, message = body.decode("utf-8", "replace").partition("\n\n")
        fields = {"message": message}
        for line in head.splitlines():
            key, _, val = line.partition(" ")
            if key in ("author", "committer", "tagger"):
                fields[key] = val
        for field, text in fields.items():
            for kind in flags(text):
                print(f"{sha[:12]} {field}: {kind}")
                found += 1
    bad = {}
    for sha, body in batch(blobs):
        if b"\0" in body[:8192]:
            continue
        kinds = flags(body.decode("utf-8", "replace"))
        if kinds:
            bad[sha] = kinds
    if bad:
        # A path for each, from the first commit that holds it.
        names = {}
        for line in git("log", "--format=", "--raw", "--no-abbrev", "--all-match",
                        *refs).decode().splitlines():
            parts = line.split()
            if len(parts) >= 6 and parts[3] in bad:
                names.setdefault(parts[3], line.split("\t")[-1])
        for sha, kinds in bad.items():
            if names.get(sha) == "tools/check-private.py":
                continue
            for kind in sorted(set(kinds)):
                print(f"blob {sha[:12]} ({names.get(sha, '?')}): {kind}")
                found += 1
    if found:
        print(f"{found} private reference(s) reachable from {' '.join(refs)}.")
        return 1
    return 0


def main():
    if len(sys.argv) > 1 and sys.argv[1] == "--refs":
        return check_refs(sys.argv[2:] or ["HEAD"])
    found = 0
    for path in files():
        if path in SKIP:
            continue
        try:
            with open(path, "rb") as f:
                data = f.read()
        except (IsADirectoryError, FileNotFoundError):
            continue
        if b"\0" in data[:8192]:
            continue  # binary
        text = data.decode("utf-8", "replace")
        for n, line in enumerate(text.splitlines(), 1):
            for w in WORD.findall(line):
                if hidden_name(w.lower()):
                    print(f"{path}:{n}: an excluded character name ({w[0]}…)")
                    found += 1
            for p in PATHS:
                if p.search(line):
                    print(f"{path}:{n}: a personal path ({p.pattern})")
                    found += 1
    if found:
        print(f"{found} private reference(s); use a made-up name or a generic path.")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
