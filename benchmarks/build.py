"""Charts and tables from benchmarks.json, so every published number comes from one file.

  python benchmarks/build.py           write assets/*.svg and the generated blocks of README.md and BENCHMARKS.md
  python benchmarks/build.py --check   exit 1 if any of them differs from what benchmarks.json gives
"""
from __future__ import annotations

import json
import re
import sys
from html import escape
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
ASSETS = ROOT / "assets"
DATA = json.loads((HERE / "benchmarks.json").read_text(encoding="utf-8"))

SANS = "-apple-system,BlinkMacSystemFont,'Segoe UI',Helvetica,Arial,sans-serif"
MONO = "ui-monospace,SFMono-Regular,'Cascadia Mono',Consolas,monospace"

THEMES = {
    "dark": {"bg": "#0b1a2b", "edge": "#24405e", "ink": "#eef4fb", "muted": "#9fb3c8", "faint": "#2a4664",
             "accent": "#7fb2ff", "accent_soft": "#294c7a", "base": "#8a9bb0", "mark_fold": "#c6ddff"},
    "light": {"bg": "#f7faff", "edge": "#c9d7e8", "ink": "#0f2238", "muted": "#4a6079", "faint": "#d9e4f1",
              "accent": "#1f5fcc", "accent_soft": "#cfe0fb", "base": "#6b7b8f", "mark_fold": "#8fb6f5"},
}

def pct(x: float) -> str:
    return f"{100 * x:.0f}%".replace("-", "−")


def fewer(r: list[float]) -> str:
    word = "fewer" if r[0] >= 0 else "more"
    return f"{100 * abs(r[0]):.0f}% {word}"


def fewer_span(r: list[float]) -> str:
    if r[1] >= 0:
        return f"{fewer(r)} ({100 * r[1]:.0f}% to {100 * r[2]:.0f}% fewer)"
    if r[2] <= 0:
        return f"{fewer(r)} ({100 * -r[2]:.0f}% to {100 * -r[1]:.0f}% more)"
    return f"{fewer(r)} (range {pct(r[1])} to {pct(r[2])})"


def pts(x: float) -> str:
    return f"{100 * x:+.1f}".replace("-", "−")


def score(x: float) -> str:
    return f"{100 * x:.1f}%"


def span(r: list[float], fmt=pct) -> str:
    return f"{fmt(r[1])} to {fmt(r[2])}"


class Svg:
    def __init__(self, w: int, h: int, t: dict, title: str):
        self.w, self.h, self.t = w, h, t
        self.parts = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}" role="img" '
                      f'aria-label="{escape(title)}"><title>{escape(title)}</title>',
                      f'<rect x="0.5" y="0.5" width="{w - 1}" height="{h - 1}" rx="14" fill="{t["bg"]}" stroke="{t["edge"]}"/>']

    def text(self, x: float, y: float, s: str, size: int = 14, color: str = "ink", weight: int = 400, anchor: str = "start",
             mono: bool = False) -> None:
        fill = self.t.get(color, color)
        self.parts.append(f'<text x="{x:.1f}" y="{y:.1f}" font-family="{MONO if mono else SANS}" font-size="{size}" '
                          f'font-weight="{weight}" fill="{fill}" text-anchor="{anchor}">{escape(s)}</text>')

    def line(self, x1: float, y1: float, x2: float, y2: float, color: str = "faint", width: float = 1, dash: str = "") -> None:
        d = f' stroke-dasharray="{dash}"' if dash else ""
        self.parts.append(f'<line x1="{x1:.1f}" y1="{y1:.1f}" x2="{x2:.1f}" y2="{y2:.1f}" stroke="{self.t.get(color, color)}" '
                          f'stroke-width="{width}" stroke-linecap="round"{d}/>')

    def rect(self, x: float, y: float, w: float, h: float, color: str, r: float = 4) -> None:
        self.parts.append(f'<rect x="{x:.1f}" y="{y:.1f}" width="{max(w, 0):.1f}" height="{h:.1f}" rx="{r}" fill="{self.t.get(color, color)}"/>')

    def dot(self, x: float, y: float, r: float, color: str) -> None:
        self.parts.append(f'<circle cx="{x:.1f}" cy="{y:.1f}" r="{r}" fill="{self.t.get(color, color)}" stroke="{self.t["bg"]}" stroke-width="2"/>')

    def raw(self, s: str) -> None:
        self.parts.append(s)

    def render(self) -> str:
        return "\n".join(self.parts + ["</svg>"]) + "\n"


def bench(id_: str) -> dict:
    return next(b for b in DATA["benchmarks"] if b["id"] == id_)


def tokens_note(d: dict) -> str:
    saved = d["input_tokens_saved"][0]
    if saved > 0:
        return f"{pct(saved)} fewer tokens"
    return f"{pct(d['cost_saved'][0])} lower cost per question"


def headline(t: dict) -> str:
    tiles = ["longbench-v2", "quality-qasper-fresh", "loghub", "developer-tool-output"]
    s = Svg(1200, 320, t, "pithio on public benchmarks")
    s.text(40, 52, "pithio on public benchmarks", 24, weight=700)
    s.text(40, 80, f"Compared with the full original in the same run · {DATA['model'].split(',')[0]} · 95% ranges",
           14, "muted")
    w = 270
    for i, id_ in enumerate(tiles):
        b = bench(id_)
        d = b["difference"]
        x = 40 + i * (w + 10)
        s.rect(x, 104, w, 180, "accent_soft", 10)
        accuracy = f"accuracy {score(b['original']['score'])} \u2192 {score(b['pithio']['score'])}"
        if b["verdict"] != "more correct":
            big, label, sub = pct(d["cost_saved"][0]), "lower cost", accuracy
        else:
            big, label, sub = pts(d["score"][0]), "points more correct", accuracy
        note = tokens_note(d)
        s.text(x + 20, 138, b["title"], 15, weight=600)
        s.text(x + 20, 190, big, 44, "accent", 700)
        s.text(x + 20, 214, label, 14, "muted")
        s.text(x + 20, 240, sub, 13)
        s.text(x + 20, 266, note, 13)
    s.text(40, 306, "Data: QuALITY, Qasper, LongBench v2, Loghub, public GitHub outputs · per-question results in benchmarks/",
           12, "muted")
    return s.render()


def forest(t: dict) -> str:
    rows = [b["id"] for b in DATA["benchmarks"]]
    top, rh = 118, 66
    s = Svg(1200, top + rh * len(rows) + 56, t, "Accuracy and cost against the full original, with 95% ranges")
    s.text(40, 46, "Same or better answers, lower cost", 22, weight=700)
    s.text(40, 72, "Each row: pithio vs the full original on the same questions in the same run. Lines are 95% ranges.", 14, "muted")
    ax0, ax1, lo, hi = 430, 760, -0.15, 0.30
    cx0, cx1 = 830, 1160

    def ax(v: float) -> float:
        return ax0 + (v - lo) / (hi - lo) * (ax1 - ax0)

    def cx(v: float) -> float:
        return cx0 + v * (cx1 - cx0)

    s.text(ax0, top - 22, "Accuracy difference (points)", 13, "muted", 600)
    s.text(cx0, top - 22, "Cost saved", 13, "muted", 600)
    bottom = top + rh * len(rows) - 10
    for v in (-0.1, 0, 0.1, 0.2, 0.3):
        s.line(ax(v), top - 8, ax(v), bottom, "ink" if v == 0 else "faint", 1.4 if v == 0 else 1, "" if v == 0 else "3 4")
        s.text(ax(v), bottom + 20, f"{100 * v:+.0f}".replace("+0", "0").replace("-", "−"), 12, "muted", anchor="middle", mono=True)
    for v in (0, 0.25, 0.5, 0.75, 1):
        s.line(cx(v), top - 8, cx(v), bottom, "faint", 1, "3 4")
        s.text(cx(v), bottom + 20, f"{100 * v:.0f}%", 12, "muted", anchor="middle", mono=True)
    for i, id_ in enumerate(rows):
        b = bench(id_)
        y = top + i * rh + 22
        s.text(40, y - 4, b["title"], 16, weight=600)
        s.text(40, y + 16, f"{b['source']['label']} · {b['questions']} questions · {score(b['original']['score'])} → "
                           f"{score(b['pithio']['score'])}", 12, "muted")
        d = b["difference"]["score"]
        s.line(ax(d[1]), y + 4, ax(d[2]), y + 4, "accent", 3)
        s.dot(ax(d[0]), y + 4, 7, "accent")
        c = b["difference"]["cost_saved"]
        s.rect(cx0, y - 6, cx(c[0]) - cx0, 20, "accent_soft", 4)
        s.line(cx(c[1]), y + 4, cx(c[2]), y + 4, "accent", 3)
        s.dot(cx(c[0]), y + 4, 6, "accent")
        s.text(cx(c[2]) + 12, y + 9, pct(c[0]), 14, weight=700)
    s.text(40, bottom + 44, "A range crossing 0 means no measurable difference in accuracy. Cost: list-price ratios of input, cache "
                            "writes and reads, output.", 12, "muted")
    return s.render()


def entry_points(t: dict) -> str:
    eps = DATA["entry_points"]
    top, rh = 108, 52
    s = Svg(1200, top + rh * len(eps) + 40, t, "Share of each document removed, per entry point")
    s.text(40, 46, "Every entry point, same engine", 22, weight=700)
    s.text(40, 72, "Share of each document removed before the model reads it (240 short and 74 long public documents).", 14, "muted")
    x0, column, bar = 560, 260, 220
    s.text(x0, top - 16, "short documents (~5k tokens)", 12, "muted", 600)
    s.text(x0 + column, top - 16, "long documents (~23k tokens)", 12, "muted", 600)
    for i, e in enumerate(eps):
        y = top + i * rh + 18
        s.text(40, y, e["name"], 15, weight=600)
        s.text(40, y + 18, e["for"], 12, "muted")
        for j, key in enumerate(("short", "long")):
            v = e[key]["removed"]
            bx = x0 + j * column
            s.rect(bx, y - 10, bar, 18, "faint", 4)
            s.rect(bx, y - 10, bar * v, 18, "accent", 4)
            s.text(bx + bar + 8, y + 4, pct(v), 14, weight=700)
    return s.render()


def history(t: dict) -> str:
    rounds = DATA["history"]
    s = Svg(1200, 330, t, "Accuracy across rounds on QuALITY and Qasper")
    s.text(40, 46, "How the document results improved", 22, weight=700)
    s.text(40, 72, "Accuracy difference against the full document, per round (95% ranges). Round 3 uses questions never used before.",
           14, "muted")
    lo, hi, y0, y1 = -0.16, 0.16, 120, 280

    def y(v: float) -> float:
        return y1 - (v - lo) / (hi - lo) * (y1 - y0)

    for v in (-0.1, 0, 0.1):
        s.line(80, y(v), 1160, y(v), "ink" if v == 0 else "faint", 1.4 if v == 0 else 1, "" if v == 0 else "3 4")
        s.text(70, y(v) + 4, f"{100 * v:+.0f}".replace("+0", "0").replace("-", "−"), 12, "muted", anchor="end", mono=True)
    for i, r in enumerate(rounds):
        x = 230 + i * 360
        s.text(x, 306, f"Round {r['round']} · {r['date']}", 13, weight=600, anchor="middle")
        s.text(x, 322, r["version"].replace(" (", ": ").rstrip(")"), 12, "muted", anchor="middle")
        for j, (name, color) in enumerate((("quality", "accent"), ("qasper", "base"))):
            d = r["sets"][name]["difference"]["score"]
            xx = x - 24 + j * 48
            s.line(xx, y(d[1]), xx, y(d[2]), color, 3)
            s.dot(xx, y(d[0]), 7, color)
    s.dot(940, 40, 6, "accent")
    s.text(952, 45, "QuALITY (stories)", 13)
    s.dot(1080, 40, 6, "base")
    s.text(1092, 45, "Qasper (papers)", 13)
    return s.render()


def how_it_works(t: dict) -> str:
    s = Svg(1200, 250, t, "How pithio shortens a tool output")
    steps = [
        ("Tool output", "a web page, log, table,", "test run or search result"),
        ("Split", "paragraphs, rows, log lines,", "test cases, hunks"),
        ("Score", "against the question: BM25 +", "a local embedding model"),
        ("Keep + note", "the best units in order, and", "a note of what was left out"),
        ("Fetch on demand", "original stored locally:", "more --about, grep, q"),
    ]
    w, gap = 206, 22
    for i, (title, a, b) in enumerate(steps):
        x = 40 + i * (w + gap)
        s.rect(x, 60, w, 130, "accent_soft" if i in (2, 4) else "faint", 12)
        s.text(x + 18, 96, f"{i + 1}", 13, "accent", 700, mono=True)
        s.text(x + 18, 124, title, 18, weight=700)
        s.text(x + 18, 152, a, 12, "muted")
        s.text(x + 18, 170, b, 12, "muted")
        if i < len(steps) - 1:
            s.raw(f'<path d="M{x + w + 4} 125 l{gap - 8} 0 m-6 -6 l6 6 l-6 6" fill="none" stroke="{t["accent"]}" '
                  f'stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>')
    s.text(40, 36, "How it works", 20, weight=700)
    s.text(40, 226, "Runs on your machine. Deterministic: the same input gives the same bytes. Output is never larger than "
                    "the input.", 13, "muted")
    return s.render()


def wordmark(t: dict) -> str:
    s = (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 300 80" width="300" height="80" role="img" aria-label="pithio">'
         f'<title>pithio</title><g transform="translate(4 12) scale(1.4)">'
         f'<path fill="{t["accent"]}" d="M3 5h23l11 11H3zM3 19h34v5H3zM3 27h25l-8 8H3z"/>'
         f'<path fill="{t["mark_fold"]}" d="M26 5v11h11z"/></g>'
         f'<text x="72" y="56" font-family="{SANS}" font-size="46" font-weight="700" letter-spacing="-1.5" '
         f'fill="{t["ink"]}">pithio</text></svg>\n')
    return s


CHARTS = {"headline": headline, "forest": forest, "entry-points": entry_points, "history": history,
          "how-it-works": how_it_works, "wordmark": wordmark}


def results_table() -> str:
    head = ["| Benchmark | Source | Questions | Accuracy: full original → pithio | Difference (95% range) | Input tokens | Cost saved | Per question |",
            "|---|---|---:|---|---|---:|---:|---|"]
    for b in DATA["benchmarks"]:
        d = b["difference"]
        verdict = {"more correct": "**more correct**", "level": "level", "less correct": "less correct"}[b["verdict"]]
        head.append(f"| {b['title']} | [{b['source']['label']}]({b['source']['links'][0]['url']}) | {b['questions']} | "
                    f"{score(b['original']['score'])} → **{score(b['pithio']['score'])}** | {pts(d['score'][0])} pts "
                    f"({span(d['score'], pts)}), {verdict} | {fewer(d['input_tokens_saved'])} | **{pct(d['cost_saved'][0])}** "
                    f"({span(d['cost_saved'])}) | [CSV]({b['per_question']}) |")
    return "\n".join(head)


def entry_table() -> str:
    rows = ["| Entry point | For | Question it uses | Removed: short docs | Removed: long docs | Answer quality measured |",
            "|---|---|---|---:|---:|---|"]
    for e in DATA["entry_points"]:
        measured = "yes, with Claude Haiku" if e["model_measured"] else "same engine; share removed measured"
        rows.append(f"| {e['name']} | {e['for']} | {e['question']} | {pct(e['short']['removed'])} | {pct(e['long']['removed'])} | {measured} |")
    return "\n".join(rows)


def history_table() -> str:
    rows = ["| Round | Date | pithio | Questions | QuALITY: original → pithio (difference) | Qasper: original → pithio (difference) |",
            "|---|---|---|---|---|---|"]
    for r in DATA["history"]:
        cells = []
        for name in ("quality", "qasper"):
            x = r["sets"][name]
            cells.append(f"{score(x['original']['score'])} → {score(x['pithio']['score'])} ({pts(x['difference']['score'][0])}, "
                         f"{span(x['difference']['score'], pts)})")
        rows.append(f"| {r['round']} | {r['date']} | {r['version']} | {r['questions']} | {cells[0]} | {cells[1]} |")
    notes = [r["note"] for r in DATA["history"] if r.get("note")]
    return "\n".join(rows + [""] + [f"Round {r['round']}: {r['note']}" for r in DATA["history"] if r.get("note")]) if notes else "\n".join(rows)


def checks_table() -> str:
    rows = ["| Check | Result | Scope |", "|---|---|---|"]
    rows += [f"| {c['check']} | **{c['result']}** | {c['scope']} |" for c in DATA["checks"]]
    return "\n".join(rows)


def views_table() -> str:
    rows = ["| Workload | Tokens saved | Answers visible in the shorter view |", "|---|---:|---:|"]
    rows += [f"| {v['workload']} | **{pct(v['saved'])}** | {v['visible']} |" for v in DATA["views"]]
    return "\n".join(rows)


def latency_table() -> str:
    rows = ["| Page | Size | Time for the hook (median of 5) | Result |", "|---|---:|---:|---|"]
    rows += [f"| {x['page']} | {x['size_mb']:g} MB | {x['ms']:,} ms | {x['result']} |" for x in DATA["latency"]]
    return "\n".join(rows)


def benchmark_sections() -> str:
    out = []
    for b in DATA["benchmarks"]:
        d = b["difference"]
        src = b["source"]
        link = " and ".join(f"[{x['name']}]({x['url']})" for x in src["links"])
        out += [f"### {b['title']}", "",
                f"- **Data:** {link}; licence: {src['licence']}." + (f" File SHA-256 `{src['file_sha256']}`." if src.get("file_sha256") else ""),
                f"- **Sample:** {b['sample']} Frozen {b['frozen']}, before any run; run once.",
                f"- **Measure:** {b['metric']}. pithio {b['version']}.", "",
                "| | Full original | pithio | Difference (95% range) |", "|---|---:|---:|---|",
                f"| Score | {score(b['original']['score'])} | **{score(b['pithio']['score'])}** | {pts(d['score'][0])} pts "
                f"({span(d['score'], pts)}) |",
                f"| Input tokens per question | {b['original']['input_tokens']:,.0f} | {b['pithio']['input_tokens']:,.0f} | "
                f"{fewer_span(d['input_tokens_saved'])} |",
                f"| Cost per question (input-token equivalents) | {b['original']['cost']:,.0f} | **{b['pithio']['cost']:,.0f}** | "
                f"**{pct(d['cost_saved'][0])} saved** ({span(d['cost_saved'])}) |", "",
                f"pithio scored higher on {b['wins']} questions and lower on {b['losses']}. The model fetched from "
                f"the stored original for {b['fetched']} of {b['questions']} questions. Per question: [{b['per_question']}]({b['per_question']}).", ""]
        if b["groups"]:
            out += ["| Group | Questions | Full original | pithio | Difference (95% range) |", "|---|---:|---:|---:|---|"]
            for g, x in b["groups"].items():
                out.append(f"| {g} | {x['questions']} | {score(x['original']['score'])} | {score(x['pithio']['score'])} | "
                           f"{pts(x['difference']['score'][0])} ({span(x['difference']['score'], pts)}) |")
            out.append("")
    return "\n".join(out).rstrip()


BLOCKS = {"results": results_table, "entry-points": entry_table, "history": history_table,
          "checks": checks_table, "views": views_table, "latency": latency_table, "sections": benchmark_sections}

MARK = re.compile(r"(<!-- generated:([a-z-]+) -->)(.*?)(<!-- /generated:\2 -->)", re.S)


def fill(text: str) -> str:
    return MARK.sub(lambda m: f"{m.group(1)}\n{BLOCKS[m.group(2)]()}\n{m.group(4)}", text)


def outputs() -> dict[Path, str]:
    out = {ASSETS / f"{name}-{theme}.svg": draw(t) for name, draw in CHARTS.items() for theme, t in THEMES.items()}
    for doc in ("README.md", "BENCHMARKS.md"):
        path = ROOT / doc
        if path.exists():
            out[path] = fill(path.read_text(encoding="utf-8"))
    return out


def main() -> None:
    check = "--check" in sys.argv[1:]
    stale = []
    for path, content in outputs().items():
        current = path.read_text(encoding="utf-8") if path.exists() else None
        if current == content:
            continue
        if check:
            stale.append(path.relative_to(ROOT).as_posix())
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content, encoding="utf-8", newline="\n")
            print(f"wrote {path.relative_to(ROOT).as_posix()}")
    if stale:
        sys.exit("out of date with benchmarks/benchmarks.json (run python benchmarks/build.py): " + ", ".join(stale))


if __name__ == "__main__":
    main()
