"""Comment review and ratchet for the product code (crates/).

  python tools/comments/comments.py extract [PATH ...]   # comment blocks -> tools/comments/review.jsonl
  python tools/comments/comments.py apply DECISIONS.json # delete / keep per block id, as decided
  python tools/comments/comments.py count                # comment lines per file (the ratchet's measure)
  python tools/comments/comments.py check                # fails if any file has more comment lines than the baseline
  python tools/comments/comments.py baseline             # writes the current counts as the new baseline

A block is consecutive comment lines of one kind, or one trailing comment. Public doc comments (`///` on a `pub` item,
`//!` module docs) are documentation and are not extracted; every other comment is.
"""
from __future__ import annotations

import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
REVIEW = HERE / "review.jsonl"
BASELINE = HERE / "baseline.json"
EXTS = {".rs": "//", ".py": "#", ".js": "//", ".ts": "//"}
SKIP = {"target", "node_modules", "__pycache__", ".venv"}
# a `//` after code: not inside a string (an even number of quotes before it) and preceded by code punctuation
TRAILING = re.compile(r"^(?P<code>.*?[;{},)\]])\s+//\s(?P<text>.*)$")


def files(paths: list[str]) -> list[Path]:
    roots = [ROOT / p for p in paths] or [ROOT / "crates"]
    out = []
    for r in roots:
        for p in ([r] if r.is_file() else sorted(r.rglob("*"))):
            if p.suffix in EXTS and not SKIP & set(p.parts):
                out.append(p)
    return out


def next_code(lines: list[str], i: int) -> str:
    for l in lines[i:]:
        s = l.strip()
        if s and not s.startswith(("//", "#[", "#!")):
            return s
    return ""


def blocks(path: Path) -> list[dict]:
    lines = path.read_text(encoding="utf-8").split("\n")
    mark = EXTS[path.suffix]
    out, i = [], 0
    while i < len(lines):
        s = lines[i].strip()
        doc = path.suffix == ".rs" and s.startswith(("///", "//!"))
        line_comment = s.startswith(mark) and not (path.suffix == ".py" and s.startswith("#!"))
        if line_comment:
            j = i
            while j < len(lines) and lines[j].strip().startswith(mark) and lines[j].strip().startswith(("///", "//!")) == doc:
                j += 1
            nxt = next_code(lines, j)
            public_doc = doc and (s.startswith("//!") or nxt.startswith(("pub ", "pub async ", "pub unsafe ")) and not nxt.startswith("pub("))
            if not public_doc:
                out.append({"file": path.relative_to(ROOT).as_posix(), "start": i + 1, "end": j, "kind": "doc" if doc else "line",
                            "text": "\n".join(lines[k].strip() for k in range(i, j)), "next": nxt[:160]})
            i = j
            continue
        m = TRAILING.match(lines[i]) if path.suffix in (".rs", ".js", ".ts") else None
        if m and m.group("code").count('"') % 2 == 0:
            out.append({"file": path.relative_to(ROOT).as_posix(), "start": i + 1, "end": i + 1, "kind": "trailing",
                        "text": "// " + m.group("text"), "next": m.group("code").strip()[:160]})
        i += 1
    return out


def extract(paths: list[str]) -> None:
    n = 0
    with REVIEW.open("w", encoding="utf-8") as fh:
        for p in files(paths):
            for b in blocks(p):
                n += 1
                b["id"] = f"{b['file']}:{b['start']}"
                fh.write(json.dumps(b, ensure_ascii=False) + "\n")
    print(f"{n} blocks -> {REVIEW.relative_to(ROOT)}")


def apply(decisions_path: str) -> None:
    """DECISIONS: {"<file>:<start>": "delete" | "keep" | {"replace": "new comment text"}}. Applied bottom-up per file."""
    decisions = json.loads(Path(decisions_path).read_text(encoding="utf-8"))
    review = {b["id"]: b for b in map(json.loads, REVIEW.read_text(encoding="utf-8").splitlines())}
    by_file: dict[str, list] = {}
    for bid, d in decisions.items():
        by_file.setdefault(review[bid]["file"], []).append((review[bid], d))
    for f, items in by_file.items():
        path = ROOT / f
        raw = path.read_bytes().decode("utf-8")
        lines = raw.split("\n")
        for b, d in sorted(items, key=lambda x: -x[0]["start"]):
            lo, hi = b["start"] - 1, b["end"]
            if d == "keep":
                continue
            if b["kind"] == "trailing":
                line = lines[lo]
                cr = line.endswith("\r")
                m = TRAILING.match(line.rstrip("\r"))
                assert m, (f, b["start"])
                lines[lo] = m.group("code").rstrip() + ("\r" if cr else "")
                continue
            if isinstance(d, dict) and "replace" in d:
                indent = lines[lo][: len(lines[lo]) - len(lines[lo].lstrip())]
                cr = "\r" if lines[lo].endswith("\r") else ""
                mark = "///" if b["kind"] == "doc" else EXTS[path.suffix]
                lines[lo:hi] = [f"{indent}{mark} {t}{cr}" for t in d["replace"].split("\n")]
                continue
            assert d == "delete", d
            del lines[lo:hi]
        path.write_bytes("\n".join(lines).encode("utf-8"))
    print(f"applied {sum(len(v) for v in by_file.values())} decisions in {len(by_file)} files")


def count() -> dict:
    return {p.relative_to(ROOT).as_posix(): sum(b["end"] - b["start"] + 1 for b in blocks(p)) for p in files([])}


def main() -> None:
    cmd, *rest = sys.argv[1:] or ["count"]
    if cmd == "extract":
        extract(rest)
    elif cmd == "apply":
        apply(rest[0])
    elif cmd == "count":
        c = count()
        for f, n in sorted(c.items(), key=lambda x: -x[1]):
            if n:
                print(f"{n:5}  {f}")
        print(f"{sum(c.values()):5}  total")
    elif cmd == "baseline":
        BASELINE.write_text(json.dumps(count(), indent=1, sort_keys=True) + "\n", encoding="utf-8")
        print("baseline written")
    elif cmd == "check":
        base = json.loads(BASELINE.read_text(encoding="utf-8"))
        bad = [(f, n, base.get(f, 0)) for f, n in count().items() if n > base.get(f, 0)]
        for f, n, b in bad:
            print(f"{f}: {n} comment lines, baseline {b}: remove comments, do not add them (tools/comments/README.md)")
        sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
