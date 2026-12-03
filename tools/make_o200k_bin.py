"""Build crates/pithio-core/assets/o200k_ranks.bin: the o200k_base BPE ranks as a compact binary table.

Format: for rank 0..N-1 in order, a 2-byte little-endian length, then the token bytes. Loaded by
crates/pithio-core/src/tokens.rs without base64 decoding (the tokenizer start-up is most of a large hook call).
Source: the o200k_base.tiktoken rank file published with OpenAI's tiktoken (MIT licence), read here through the
Python `tiktoken` package and cross-checked against the copy shipped in the tiktoken-rs crate (pass its path).
  python tools/make_o200k_bin.py [path/to/tiktoken-rs/assets/o200k_base.tiktoken]
"""
import base64
import hashlib
import struct
import sys
from pathlib import Path

import tiktoken

enc = tiktoken.get_encoding("o200k_base")
ranks = enc._mergeable_ranks                       # bytes -> rank
by_rank = sorted(ranks.items(), key=lambda kv: kv[1])
assert [r for _, r in by_rank] == list(range(len(by_rank))), "ranks must be dense 0..N-1"
if len(sys.argv) > 1:
    other = {}
    for line in Path(sys.argv[1]).read_text(encoding="utf-8").splitlines():
        tok, r = line.split(" ")
        other[base64.b64decode(tok)] = int(r)
    assert other == ranks, "tiktoken-rs asset differs from Python tiktoken ranks"
    print("cross-check with tiktoken-rs asset: identical")
blob = b"".join(struct.pack("<H", len(t)) + t for t, _ in by_rank)
out = Path(__file__).resolve().parents[1] / "crates" / "pithio-core" / "assets" / "o200k_ranks.bin"
out.write_bytes(blob)
print(f"{len(by_rank)} ranks, longest token {max(len(t) for t, _ in by_rank)} bytes, {len(blob):,} bytes, "
      f"sha256 {hashlib.sha256(blob).hexdigest()[:16]}")
