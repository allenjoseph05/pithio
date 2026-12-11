//! tabula: a lossless, legible columnar codec for JSON. Legible mode emits only constant-column rules and writes every value in
//! full; flat tables number their rows from 1 (a `#` column). The encoding is decoded again and compared with the
//! input (numbers compared by value, objects regardless of key order), else plain minified JSON is returned. The decoder still reads the older
//! prefix/suffix templates ("each cell is ..."). Inputs the decoder cannot read back exactly (a const string that
//! looks like a sequence formula, a column named `except`, a value containing `: each cell is `) fail the verify,
//! so those outputs fall back to minified JSON.

use crate::formats::json::{self, dumps, Val};
use crate::formats::text;
use crate::formats::value::loose_eq;
use indexmap::IndexMap;
use regex::Regex;
use std::sync::OnceLock;

const SEP: &str = "|";
const MARK: &str = "§";
const MIN_ROWS: usize = 4;
const EXC_FRAC: f64 = 0.10;

type R<T> = Result<T, String>;

fn jd(v: &Val) -> String {
    dumps(v, true)
}

fn ok_key(k: &str) -> bool {
    static BAD: OnceLock<Regex> = OnceLock::new();
    let bad = BAD.get_or_init(|| Regex::new(&format!(r"[.|:{{}}^#§,=]|{}", text::S)).unwrap());
    !k.is_empty() && !text::isdigit(k) && !bad.is_match(k)
}

#[derive(Clone, Debug, PartialEq)]
enum Seg {
    Key(String),
    Idx(usize),
}

#[derive(Clone, Debug)]
enum Plan {
    Leaf,
    Dict(Vec<(String, Plan)>),
    List(Vec<Plan>),
}

fn path_name(p: &[Seg]) -> String {
    p.iter()
        .map(|s| match s {
            Seg::Key(k) => k.clone(),
            Seg::Idx(i) => i.to_string(),
        })
        .collect::<Vec<_>>()
        .join(".")
}

fn ctype(vals: &[Option<Val>]) -> &'static str {
    let pv: Vec<&Val> = vals.iter().flatten().collect();
    if pv.is_empty() {
        return "j";
    }
    if pv.iter().all(|v| matches!(v, Val::Str(_))) {
        return "s";
    }
    if pv.iter().all(|v| matches!(v, Val::Bool(_))) {
        return "b";
    }
    if pv.iter().all(|v| matches!(v, Val::Int(_))) {
        return "i";
    }
    if pv.iter().all(|v| matches!(v, Val::Float(_))) {
        return "f";
    }
    "j"
}

fn plan(vals: &[Option<&Val>], depth: usize) -> Plan {
    let pv: Vec<&Val> = vals.iter().flatten().copied().collect();
    if depth < 4 && !pv.is_empty() && pv.iter().all(|v| matches!(v, Val::Dict(d) if !d.is_empty())) {
        let mut keys: Vec<String> = Vec::new();
        for v in &pv {
            for k in v.as_dict().unwrap().keys() {
                if !keys.contains(k) {
                    keys.push(k.clone());
                }
            }
        }
        if keys.iter().all(|k| ok_key(k)) {
            let subs = keys
                .iter()
                .map(|k| {
                    let sv: Vec<Option<&Val>> =
                        vals.iter().map(|v| v.and_then(|d| d.as_dict().unwrap().get(k))).collect();
                    (k.clone(), plan(&sv, depth + 1))
                })
                .collect();
            return Plan::Dict(subs);
        }
    }
    if depth < 4 && !pv.is_empty() && pv.iter().all(|v| matches!(v, Val::List(_))) {
        let mut lens: Vec<usize> = pv.iter().map(|v| v.as_list().unwrap().len()).collect();
        lens.sort();
        lens.dedup();
        if lens.len() == 1 && (1..=2).contains(&lens[0]) {
            let l = lens[0];
            let subs = (0..l)
                .map(|i| {
                    let sv: Vec<Option<&Val>> = vals.iter().map(|v| v.map(|x| &x.as_list().unwrap()[i])).collect();
                    plan(&sv, depth + 1)
                })
                .collect();
            return Plan::List(subs);
        }
    }
    Plan::Leaf
}

fn leaves(pl: &Plan, prefix: &mut Vec<Seg>, out: &mut Vec<Vec<Seg>>) {
    match pl {
        Plan::Leaf => out.push(prefix.clone()),
        Plan::Dict(items) => {
            for (k, sp) in items {
                prefix.push(Seg::Key(k.clone()));
                leaves(sp, prefix, out);
                prefix.pop();
            }
        }
        Plan::List(items) => {
            for (i, sp) in items.iter().enumerate() {
                prefix.push(Seg::Idx(i));
                leaves(sp, prefix, out);
                prefix.pop();
            }
        }
    }
}

fn get_path<'a>(row: &'a Val, p: &[Seg]) -> Option<&'a Val> {
    let mut obj = Some(row);
    for k in p {
        let o = obj?;
        obj = match k {
            Seg::Idx(i) => o.as_list().and_then(|l| l.get(*i)),
            Seg::Key(key) => o.as_dict().and_then(|d| d.get(key)),
        };
    }
    obj
}

fn plan_to_json(pl: &Plan) -> Val {
    match pl {
        Plan::Leaf => Val::Int("0".into()),
        Plan::Dict(items) => Val::Dict(items.iter().map(|(k, sp)| (k.clone(), plan_to_json(sp))).collect()),
        Plan::List(items) => Val::List(items.iter().map(plan_to_json).collect()),
    }
}

fn plan_from_json(j: &Val) -> R<Plan> {
    if loose_eq(j, &Val::Int("0".into())) {
        return Ok(Plan::Leaf);
    }
    match j {
        Val::Dict(d) => Ok(Plan::Dict(d.iter().map(|(k, v)| Ok((k.clone(), plan_from_json(v)?))).collect::<R<_>>()?)),
        Val::List(l) => Ok(Plan::List(l.iter().map(plan_from_json).collect::<R<_>>()?)),
        _ => Err("plan: unexpected value".into()),
    }
}

fn build(pl: &Plan, row: &IndexMap<String, Option<Val>>, prefix: &mut Vec<Seg>) -> R<Option<Val>> {
    match pl {
        Plan::Leaf => Ok(row.get(&path_name(prefix)).cloned().flatten()),
        Plan::Dict(items) => {
            let mut out = IndexMap::new();
            for (k, sp) in items {
                prefix.push(Seg::Key(k.clone()));
                let v = build(sp, row, prefix)?;
                prefix.pop();
                if let Some(v) = v {
                    out.insert(k.clone(), v);
                }
            }
            Ok(if out.is_empty() { None } else { Some(Val::Dict(out)) })
        }
        Plan::List(items) => {
            let mut vs = Vec::new();
            for (i, sp) in items.iter().enumerate() {
                prefix.push(Seg::Idx(i));
                vs.push(build(sp, row, prefix)?);
                prefix.pop();
            }
            if vs.iter().all(Option::is_none) {
                return Ok(None);
            }
            if vs.iter().any(Option::is_none) {
                return Err("MISSING inside a list".into());
            }
            Ok(Some(Val::List(vs.into_iter().flatten().collect())))
        }
    }
}

fn most_common(keys: impl Iterator<Item = String>) -> Option<String> {
    let mut c: IndexMap<String, usize> = IndexMap::new();
    for k in keys {
        *c.entry(k).or_insert(0) += 1;
    }
    let mut best: Option<(&String, usize)> = None;
    for (k, n) in &c {
        if best.is_none_or(|(_, b)| *n > b) {
            best = Some((k, *n));
        }
    }
    best.map(|(k, _)| k.clone())
}

type ConstRule = (Val, Vec<(usize, Option<Val>)>);

fn try_const(vals: &[Option<Val>]) -> R<Option<ConstRule>> {
    let Some(top) = most_common(vals.iter().flatten().map(jd)) else { return Ok(None) };
    let tv = json::loads(&top).map_err(|e| e.to_string())?;
    let exc = vals
        .iter()
        .enumerate()
        .filter(|(_, v)| v.as_ref().is_none_or(|x| jd(x) != top))
        .map(|(i, v)| (i, v.clone()))
        .collect();
    Ok(Some((tv, exc)))
}

fn enc_cell(v: &Option<Val>, t: &str, first: bool) -> String {
    let Some(v) = v else { return "~".into() };
    if t == "s" {
        if let Val::Str(s) = v {
            if s.is_empty()
                || s.contains(SEP)
                || s.contains('\n')
                || s.contains('\r')
                || s.contains('\t')
                || s.starts_with('"')
                || s.starts_with('~')
                || s.starts_with(' ')
                || (first && s.ends_with('/'))
                || s.as_str() != text::strip(s)
            {
                return jd(v);
            }
            return s.clone();
        }
    }
    jd(v)
}

fn parse_cells(line: &str, types: &[String]) -> R<Vec<Option<Val>>> {
    let b = line.as_bytes();
    let mut out = Vec::new();
    let mut pos = 0usize;
    for (ci, t) in types.iter().enumerate() {
        if b.get(pos) == Some(&b'~') && (pos + 1 == b.len() || b.get(pos + 1) == Some(&b'|')) {
            out.push(None);
            pos += 1;
        } else if t != "s" || b.get(pos) == Some(&b'"') {
            let (v, np) = json::raw_decode(line, pos)?;
            out.push(Some(v));
            pos = np;
        } else {
            let k = line[pos..].find(SEP).map(|k| k + pos).unwrap_or(line.len());
            out.push(Some(Val::Str(line[pos..k].to_string())));
            pos = k;
        }
        if ci + 1 < types.len() {
            if b.get(pos) != Some(&b'|') {
                return Err("assert line[pos] == SEP".into());
            }
            pos += 1;
        }
    }
    if pos != b.len() {
        return Err("assert pos == len(line)".into());
    }
    Ok(out)
}

struct TreeMeta {
    depths: Vec<usize>,
    kids: Vec<usize>,
}

fn encode_table(
    rows: &[Val],
    tree_key: Option<&str>,
    tree: Option<&TreeMeta>,
    metas: &mut Vec<String>,
) -> Option<(String, Vec<String>)> {
    let n = rows.len();
    let refs: Vec<Option<&Val>> = rows.iter().map(Some).collect();
    let pl = plan(&refs, 0);
    if !matches!(pl, Plan::Dict(_)) {
        return None;
    }
    let mut paths = Vec::new();
    leaves(&pl, &mut Vec::new(), &mut paths);
    let names: Vec<String> = paths.iter().map(|p| path_name(p)).collect();
    let mut cols: IndexMap<String, Vec<Option<Val>>> = IndexMap::new();
    for (nm, p) in names.iter().zip(&paths) {
        cols.insert(nm.clone(), rows.iter().map(|r| get_path(r, p).cloned()).collect());
    }
    let budget = ((n as f64 * EXC_FRAC) as usize).max(1);
    let mut rules: IndexMap<String, ConstRule> = IndexMap::new();
    for nm in &names {
        if let Ok(Some((tv, exc))) = try_const(&cols[nm]) {
            if exc.len() <= budget {
                rules.insert(nm.clone(), (tv, exc));
            }
        }
    }
    let stored: Vec<&String> = names.iter().filter(|nm| !rules.contains_key(*nm)).collect();
    let types: IndexMap<&String, &str> = names.iter().map(|nm| (nm, ctype(&cols[nm]))).collect();
    let numbered = tree.is_none() && !rows.iter().any(|r| r.as_dict().is_some_and(|d| d.contains_key("_item")));
    let mut lines = Vec::new();
    let mut specs: Vec<String> = stored
        .iter()
        .map(|nm| {
            let t = types[nm];
            if t == "s" {
                nm.to_string()
            } else {
                format!("{nm}:{t}")
            }
        })
        .collect();
    if numbered {
        specs.insert(0, "#".into());
    }
    lines.push(format!("cols: {}", specs.join(SEP)));
    let mut meta: IndexMap<String, Val> = IndexMap::new();
    meta.insert("plan".into(), plan_to_json(&pl));
    if tree.is_some() {
        meta.insert("tree".into(), Val::Str(tree_key.unwrap_or("").to_string()));
    }
    let mut rl = Vec::new();
    for (nm, (tv, exc)) in &rules {
        rl.push(format!("{nm} = {}", jd(tv)));
        if !exc.is_empty() {
            let mut miss = IndexMap::new();
            miss.insert("~".to_string(), Val::Int("1".into()));
            let ex: IndexMap<String, Val> = exc
                .iter()
                .map(|(i, v)| {
                    ((i + usize::from(numbered)).to_string(), v.clone().unwrap_or_else(|| Val::Dict(miss.clone())))
                })
                .collect();
            rl.push(format!("  except {}", jd(&Val::Dict(ex))));
        }
    }
    lines.push(if rl.is_empty() {
        "rules: none".into()
    } else if numbered {
        "rules (the same value in every row, except the rows numbered):".into()
    } else {
        "rules (i = row index from 0):".into()
    });
    lines.extend(rl.iter().map(|x| format!("  {x}")));
    lines.push(format!("meta {}", jd(&Val::Dict(meta))));
    metas.push(lines.last().unwrap().clone());
    for r in 0..n {
        let mut cells = Vec::new();
        for (ci, nm) in stored.iter().enumerate() {
            let v = cols[*nm][r].clone();
            cells.push(enc_cell(&v, types[*nm], ci == 0 && tree.is_some()));
        }
        let mut line = cells.join(SEP);
        if numbered {
            line = if cells.is_empty() { (r + 1).to_string() } else { format!("{}{SEP}{line}", r + 1) };
        }
        if let Some(t) = tree {
            line = " ".repeat(t.depths[r]) + &line;
            if t.kids[r] != 0 {
                line = match line.split_once(SEP) {
                    Some((head, tail)) => format!("{head}/{SEP}{tail}"),
                    None => format!("{line}/"),
                };
            }
        }
        lines.push(line);
    }
    let hdr = match tree_key {
        Some(k) if tree.is_some() => format!("table {n} rows (tree via '{k}', indent = depth, trailing / = has {k})"),
        _ => format!("table {n} rows"),
    };
    Some((hdr, lines))
}

fn find_tree_key(obj: &Val) -> Option<String> {
    let d = obj.as_dict()?;
    for (k, v) in d {
        if let Val::List(l) = v {
            if !l.is_empty() && l.iter().all(Val::is_dict) && l.iter().any(|x| x.as_dict().unwrap().contains_key(k)) {
                let child = l.iter().find(|x| x.as_dict().unwrap().contains_key(k)).unwrap().as_dict().unwrap();
                let shared = d.keys().filter(|kk| child.contains_key(*kk)).count();
                if shared as f64 >= 0.5 * d.len().max(child.len()) as f64 {
                    return Some(k.clone());
                }
            }
        }
    }
    None
}

fn flatten_tree(root: &Val, key: &str) -> Option<(Vec<Val>, TreeMeta)> {
    let mut rows = Vec::new();
    let mut depths = Vec::new();
    let mut kids = Vec::new();
    fn walk(
        node: &Val,
        d: usize,
        key: &str,
        rows: &mut Vec<Val>,
        depths: &mut Vec<usize>,
        kids: &mut Vec<usize>,
    ) -> Option<()> {
        stacker::maybe_grow(64 * 1024, 2 * 1024 * 1024, || {
            let nd = node.as_dict()?;
            rows.push(Val::Dict(
                nd.iter().filter(|(k, _)| k.as_str() != key).map(|(k, v)| (k.clone(), v.clone())).collect(),
            ));
            depths.push(d);
            match nd.get(key) {
                None => {
                    kids.push(0);
                }
                Some(Val::List(ch)) => {
                    kids.push(1);
                    for c in ch {
                        walk(c, d + 1, key, rows, depths, kids)?;
                    }
                }
                Some(_) => return None,
            }
            Some(())
        })
    }
    walk(root, 0, key, &mut rows, &mut depths, &mut kids)?;
    Some((rows, TreeMeta { depths, kids }))
}

enum Walk {
    Collision,
}

fn encode_inner(obj: &Val, metas: &mut Vec<String>) -> String {
    let mut blocks: Vec<(String, Vec<String>)> = Vec::new();
    fn walk(x: &Val, blocks: &mut Vec<(String, Vec<String>)>, metas: &mut Vec<String>) -> Result<Val, Walk> {
        stacker::maybe_grow(64 * 1024, 2 * 1024 * 1024, || {
            if let Val::List(l) = x {
                if l.len() >= MIN_ROWS && l.iter().all(Val::is_dict) {
                    if let Some(t) = encode_table(l, None, None, metas) {
                        blocks.push(t);
                        return Ok(Val::Str(format!("{MARK}{}", blocks.len())));
                    }
                }
            }
            if let Val::Dict(d) = x {
                if let Some(k) = find_tree_key(x) {
                    if let Some((rows, meta)) = flatten_tree(x, &k) {
                        if rows.len() >= 8 {
                            if let Some(t) = encode_table(&rows, Some(&k), Some(&meta), metas) {
                                blocks.push(t);
                                return Ok(Val::Str(format!("{MARK}{}", blocks.len())));
                            }
                        }
                    }
                }
                let mut out = IndexMap::new();
                for (k, v) in d {
                    out.insert(k.clone(), walk(v, blocks, metas)?);
                }
                return Ok(Val::Dict(out));
            }
            if let Val::List(l) = x {
                return Ok(Val::List(l.iter().map(|e| walk(e, blocks, metas)).collect::<Result<_, _>>()?));
            }
            if let Val::Str(s) = x {
                if s.starts_with(MARK) {
                    return Err(Walk::Collision);
                }
            }
            Ok(x.clone())
        })
    }
    let skel = match walk(obj, &mut blocks, metas) {
        Ok(s) => s,
        Err(Walk::Collision) => return jd(obj),
    };
    if blocks.is_empty() {
        return jd(obj);
    }
    let mut out = vec![jd(&skel)];
    for (i, (hdr, lines)) in blocks.into_iter().enumerate() {
        out.push(String::new());
        out.push(format!("{MARK}{} = {hdr}", i + 1));
        out.extend(lines);
    }
    out.join("\n")
}

type Rules = IndexMap<String, (Val, IndexMap<usize, Option<Val>>)>;
type Wraps = IndexMap<String, (String, String)>;

struct Columns {
    numbered: bool,
    stored: Vec<String>,
    types: Vec<String>,
}

fn column_specs(colsline: &str, is_tree: bool) -> Columns {
    let mut specs: Vec<&str> =
        if text::strip(colsline) != "cols:" { colsline.get(6..).unwrap_or("").split(SEP).collect() } else { vec![] };
    let numbered = !is_tree && specs.first() == Some(&"#");
    if numbered {
        specs.remove(0);
    }
    let mut stored = Vec::new();
    let mut types = Vec::new();
    for s in specs {
        match s.rsplit_once(':') {
            Some((a, b)) => {
                stored.push(a.to_string());
                types.push(b.to_string());
            }
            None => {
                stored.push(s.to_string());
                types.push("s".to_string());
            }
        }
    }
    Columns { numbered, stored, types }
}

fn read_rules<'a>(it: &mut std::slice::Iter<'a, String>, numbered: bool) -> R<(Rules, Wraps, &'a String)> {
    static NSEQ: OnceLock<Regex> = OnceLock::new();
    static SEQ: OnceLock<Regex> = OnceLock::new();
    let nseq = NSEQ.get_or_init(|| Regex::new(r"\{-?\d+ \+ -?\d+\*i\}").unwrap());
    let seq = SEQ.get_or_init(|| Regex::new(r"^(-?\d+) \+ (-?\d+)\*i$").unwrap());
    let mut rules: Rules = IndexMap::new();
    let mut wraps: Wraps = IndexMap::new();
    let mut cur: Option<String> = None;
    let mut miss = IndexMap::new();
    miss.insert("~".to_string(), Val::Int("1".into()));
    let missing_marker = Val::Dict(miss);
    let mut line = it.next().ok_or("StopIteration")?;
    while !line.starts_with("meta ") {
        let s = text::strip(line);
        if let Some(rest) = s.strip_prefix("except ") {
            let exc = json::loads(rest)?;
            let ed = exc.as_dict().ok_or("except: not a dict")?;
            let cname = cur.as_ref().ok_or("KeyError")?;
            let rule = rules.get_mut(cname).ok_or("KeyError")?;
            for (k, v) in ed {
                let idx: i64 = text::strip(k).parse().map_err(|_| "int()")?;
                let idx = usize::try_from(idx).map_err(|_| "negative index")?;
                let idx = if numbered { idx.checked_sub(1).ok_or("row number 0")? } else { idx };
                rule.1.insert(idx, if loose_eq(v, &missing_marker) { None } else { Some(v.clone()) });
            }
        } else if let Some((nm, t)) = s.split_once(": each cell is ") {
            let tv = json::loads(t)?;
            let ts = tv.as_str().ok_or("'split' on non-str")?;
            let (p, sx) = ts.split_once("{}").ok_or("not enough values to unpack")?;
            wraps.insert(nm.to_string(), (p.to_string(), sx.to_string()));
        } else if s.contains(" = ") && !s.starts_with("rules") {
            let (nm, rhs) = s.split_once(" = ").unwrap();
            cur = Some(nm.to_string());
            if rhs.starts_with("tmpl ") || rhs.starts_with("map ") || rhs.starts_with("time ") {
                return Err("formula rule (never emitted in legible mode)".into());
            } else if rhs.starts_with('"') && nseq.is_match(rhs) {
                return Err("const string misread as a sequence formula (Python verify fails)".into());
            } else if seq.is_match(rhs) {
                return Err("seq rule (never emitted in legible mode)".into());
            } else {
                rules.insert(nm.to_string(), (json::loads(rhs)?, IndexMap::new()));
            }
        }
        line = it.next().ok_or("StopIteration")?;
    }
    Ok((rules, wraps, line))
}

struct RowCells {
    cols: IndexMap<String, Vec<Option<Val>>>,
    depths: Vec<usize>,
    kids: Vec<usize>,
}

fn read_rows(
    it: &mut std::slice::Iter<'_, String>,
    n: usize,
    is_tree: bool,
    c: &Columns,
    wraps: &Wraps,
) -> R<RowCells> {
    let mut cols: IndexMap<String, Vec<Option<Val>>> = c.stored.iter().map(|nm| (nm.clone(), Vec::new())).collect();
    let mut depths = Vec::new();
    let mut kids = Vec::new();
    for r in 0..n {
        let mut raw = it.next().ok_or("StopIteration")?.clone();
        if c.numbered {
            let want = (r + 1).to_string();
            raw = if raw == want {
                String::new()
            } else {
                raw.strip_prefix(&format!("{want}{SEP}")).ok_or("row number mismatch")?.to_string()
            };
        }
        if is_tree {
            let d = raw.len() - raw.trim_start_matches(' ').len();
            raw = raw[d..].to_string();
            depths.push(d);
            let (head, sep, tail) = match raw.split_once(SEP) {
                Some((h, t)) => (h.to_string(), SEP, t.to_string()),
                None => (raw.clone(), "", String::new()),
            };
            if head.ends_with('/') && (!head.ends_with("\"/") || !head.starts_with('"')) {
                kids.push(1);
                raw = format!("{}{sep}{tail}", &head[..head.len() - 1]);
            } else {
                kids.push(0);
            }
        }
        let cells = parse_cells(&raw, &c.types)?;
        for (nm, v) in c.stored.iter().zip(cells) {
            let v = match (wraps.get(nm), &v) {
                (Some((p, s)), Some(Val::Str(x))) => Some(Val::Str(format!("{p}{x}{s}"))),
                (Some(_), Some(_)) => return Err("can only concatenate str".into()),
                _ => v,
            };
            cols.get_mut(nm).unwrap().push(v);
        }
    }
    Ok(RowCells { cols, depths, kids })
}

fn tree_parents(depths: &[usize]) -> Vec<Option<usize>> {
    let mut parents = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    for (r, d) in depths.iter().enumerate() {
        while stack.len() > *d {
            stack.pop();
        }
        parents.push(stack.last().copied());
        stack.push(r);
    }
    parents
}

fn assemble_tree(mut nodes: Vec<Option<Val>>, depths: &[usize], kids: &[usize], key: &str) -> R<Val> {
    let n = nodes.len();
    let parents = tree_parents(depths);
    for r in 0..n {
        if kids[r] != 0 {
            match &mut nodes[r] {
                Some(Val::Dict(d)) => {
                    d.insert(key.to_string(), Val::List(vec![]));
                }
                _ => return Err("TypeError: tree node is not a dict".into()),
            }
        }
    }
    let root = parents.iter().rposition(Option::is_none);
    for r in (0..n).rev() {
        if let Some(p) = parents[r] {
            let child = nodes[r].take().ok_or("missing node")?;
            match &mut nodes[p] {
                Some(Val::Dict(d)) => match d.get_mut(key) {
                    Some(Val::List(l)) => l.insert(0, child),
                    _ => return Err("KeyError: parent has no children list".into()),
                },
                _ => return Err("TypeError".into()),
            }
        }
    }
    root.and_then(|r| nodes[r].take()).ok_or_else(|| "no root".to_string())
}

fn decode_table(header: &str, lines: &[String]) -> R<Val> {
    let n: usize = text::split_ws(header).get(1).and_then(|x| x.parse().ok()).ok_or("bad header")?;
    let is_tree = header.contains("(tree via");
    let mut it = lines.iter();
    let colsline = it.next().ok_or("StopIteration")?;
    let columns = column_specs(colsline, is_tree);
    let (rules, wraps, line) = read_rules(&mut it, columns.numbered)?;
    let meta = json::loads(&line[5..])?;
    let md = meta.as_dict().ok_or("meta not a dict")?;
    let pl = plan_from_json(md.get("plan").ok_or("KeyError plan")?)?;
    let RowCells { mut cols, depths, kids } = read_rows(&mut it, n, is_tree, &columns, &wraps)?;
    for (nm, (tv, exc)) in &rules {
        let mut vals: Vec<Option<Val>> = vec![Some(tv.clone()); n];
        for (i, v) in exc {
            if *i >= n {
                return Err("IndexError".into());
            }
            vals[*i] = v.clone();
        }
        cols.insert(nm.clone(), vals);
    }
    let mut paths = Vec::new();
    leaves(&pl, &mut Vec::new(), &mut paths);
    let mut rows = Vec::new();
    for r in 0..n {
        let mut row: IndexMap<String, Option<Val>> = IndexMap::new();
        for p in &paths {
            let nm = path_name(p);
            let col = cols.get(&nm).ok_or("KeyError column")?;
            row.insert(nm, col.get(r).cloned().ok_or("IndexError")?);
        }
        rows.push(build(&pl, &row, &mut Vec::new())?);
    }
    if is_tree {
        let key = md.get("tree").and_then(Val::as_str).ok_or("tree key")?.to_string();
        return assemble_tree(rows, &depths, &kids, &key);
    }
    rows.into_iter().map(|r| r.ok_or_else(|| "MISSING row".to_string())).collect::<R<Vec<_>>>().map(Val::List)
}

fn decode(text: &str) -> R<Val> {
    if !text.contains(&format!("\n{MARK}1 = table ")) {
        return json::loads(text);
    }
    let lines: Vec<String> = text.split('\n').map(String::from).collect();
    let skel = json::loads(&lines[0])?;
    let mut tables: IndexMap<String, Val> = IndexMap::new();
    let mut i = 1;
    while i < lines.len() {
        if lines[i].starts_with(MARK) && lines[i].contains(" = table ") {
            let (tid, hdr) = lines[i].split_once(" = ").unwrap();
            let n: usize = text::split_ws(hdr).get(1).and_then(|x| x.parse().ok()).ok_or("bad header")?;
            let mut j = i + 1;
            while !lines.get(j).ok_or("IndexError")?.starts_with("meta ") {
                j += 1;
            }
            let end = j + 1 + n;
            let slice: Vec<String> = lines[i + 1..end.min(lines.len())].to_vec();
            tables.insert(tid.to_string(), decode_table(hdr, &slice)?);
            i = end;
        } else {
            i += 1;
        }
    }
    fn fill(x: &Val, tables: &IndexMap<String, Val>) -> Val {
        stacker::maybe_grow(64 * 1024, 2 * 1024 * 1024, || match x {
            Val::Str(s) if tables.contains_key(s) => tables[s].clone(),
            Val::Dict(d) => Val::Dict(d.iter().map(|(k, v)| (k.clone(), fill(v, tables))).collect()),
            Val::List(l) => Val::List(l.iter().map(|e| fill(e, tables)).collect()),
            _ => x.clone(),
        })
    }
    Ok(fill(&skel, &tables))
}

fn deep_eq(a: &Val, b: &Val) -> bool {
    fn inner(a: &Val, b: &Val) -> bool {
        stacker::maybe_grow(64 * 1024, 2 * 1024 * 1024, || match (a, b) {
            (Val::Float(x), Val::Float(y)) if x.is_nan() && y.is_nan() => true,
            (Val::List(x), Val::List(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| inner(p, q)),
            (Val::Dict(x), Val::Dict(y)) => {
                x.len() == y.len() && x.iter().all(|(k, p)| y.get(k).is_some_and(|q| inner(p, q)))
            }
            _ => loose_eq(a, b),
        })
    }
    match (a, b) {
        (Val::List(_), Val::List(_)) | (Val::Dict(_), Val::Dict(_)) => inner(a, b),
        _ => loose_eq(a, b),
    }
}

/// Whether the table encoding of `obj` decodes back to exactly `obj` (`pithio audit`). `encode_reader` checks the same
/// before it uses tables, and falls back to plain JSON when they do not.
/// Whether two JSON values are the same data: object key order does not count, numbers compare by value.
pub fn same_values(a: &Val, b: &Val) -> bool {
    deep_eq(a, b)
}

pub fn round_trips(obj: &Val) -> bool {
    let mut metas = Vec::new();
    decode(&encode_inner(obj, &mut metas)).is_ok_and(|back| deep_eq(&back, obj))
}

fn plan_insert(plan: &mut Plan, parts: &[&str]) -> Option<()> {
    let Some((first, rest)) = parts.split_first() else {
        *plan = Plan::Leaf;
        return Some(());
    };
    if let Ok(i) = first.parse::<usize>() {
        if i > 1 {
            return None;
        }
        if matches!(plan, Plan::Dict(d) if d.is_empty()) {
            *plan = Plan::List(Vec::new());
        }
        let Plan::List(items) = plan else { return None };
        while items.len() <= i {
            items.push(Plan::Dict(Vec::new()));
        }
        return plan_insert(&mut items[i], rest);
    }
    let Plan::Dict(items) = plan else { return None };
    let at = match items.iter().position(|(k, _)| k == first) {
        Some(at) => at,
        None => {
            items.push((first.to_string(), Plan::Dict(Vec::new())));
            items.len() - 1
        }
    };
    plan_insert(&mut items[at].1, rest)
}

/// The JSON text a reader view (`encode_reader`) stands for, rebuilt from the view alone; None if it does not parse.
pub fn audit_decode_reader(view: &str) -> Option<String> {
    let mut src = view.lines().peekable();
    let mut full = vec![src.next()?.to_string()];
    while let Some(line) = src.next() {
        full.push(line.to_string());
        if line.is_empty() {
            continue;
        }
        let (_, header) = line.strip_prefix(MARK)?.split_once(" = table ")?;
        let n: usize = header.split_whitespace().next()?.parse().ok()?;
        if n > view.len() {
            return None;
        }
        let cols = src.next()?;
        let mut paths: Vec<&str> = cols
            .strip_prefix("cols: ")?
            .split('|')
            .filter(|s| !s.is_empty() && *s != "#")
            .map(|c| c.split(':').next().unwrap())
            .collect();
        full.push(cols.into());
        let rules = src.next()?;
        if !rules.starts_with("rules") {
            return None;
        }
        full.push(rules.into());
        while let Some(&rule) = src.peek() {
            if !rule.starts_with("  ") || rule.trim_start().starts_with("except ") && !rule.starts_with("    except ") {
                break;
            }
            if let Some((name, _)) = rule.strip_prefix("  ").and_then(|s| s.split_once(" = ")) {
                paths.push(name);
            } else if !rule.starts_with("    except ") {
                break;
            }
            full.push(src.next()?.into());
        }
        let mut plan = Plan::Dict(Vec::new());
        for path in paths {
            if path.split('.').count() > 4 {
                return None;
            }
            plan_insert(&mut plan, &path.split('.').collect::<Vec<_>>())?;
        }
        let mut meta = format!("{{\"plan\":{}", jd(&plan_to_json(&plan)));
        if let Some((_, rest)) = header.split_once("tree via '") {
            meta.push_str(&format!(",\"tree\":{}", jd(&Val::Str(rest.split_once("', indent")?.0.into()))));
        }
        meta.push('}');
        full.push(format!("meta {meta}"));
        for _ in 0..n {
            full.push(src.next()?.into());
        }
    }
    Some(jd(&decode(&full.join("\n")).ok()?))
}

/// `tabula.encode(obj, legible=True, reader=True)`: verified lossless encoding without decode-only meta lines,
/// or minified JSON (`json.dumps(obj, ensure_ascii=False, separators=(",", ":"))`) when it does not verify.
pub fn encode_reader(obj: &Val) -> String {
    let mut metas = Vec::new();
    let out = encode_inner(obj, &mut metas);
    match decode(&out) {
        Ok(back) if deep_eq(&back, obj) => {
            let mut lines: Vec<&str> = out.split('\n').collect();
            for m in &metas {
                if let Some(pos) = lines.iter().position(|l| l == m) {
                    lines.remove(pos);
                }
            }
            lines.join("\n")
        }
        _ => jd(obj),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(n: usize) -> Val {
        let items: Vec<String> = (0..n).map(|i| format!(
            "{{\"slug\":\"co{i}.com\",\"page_url\":\"https://example.org/spotlight/co{i}.com\",\"sector\":\"{}\",\"n\":{i}}}",
            if i == 6 { "Energy" } else { "Health" })).collect();
        json::loads(&format!("{{\"companies\":[{}]}}", items.join(","))).unwrap()
    }

    #[test]
    fn flat_tables_number_rows_from_one_and_write_values_in_full() {
        let obj = rows(10);
        let out = encode_reader(&obj);
        assert!(out.contains("cols: #|"), "{out}");
        assert!(out.lines().any(|l| l.starts_with("1|co0.com|")), "{out}");
        assert!(out.lines().any(|l| l.starts_with("10|co9.com|")), "{out}");
        assert!(out.contains("https://example.org/spotlight/co8.com"), "values are written in full: {out}");
        assert!(!out.contains("each cell is"), "{out}");
        assert!(out.contains("except {\"7\":\"Energy\"}"), "{out}");
        let mut metas = Vec::new();
        let full = encode_inner(&obj, &mut metas);
        assert!(deep_eq(&decode(&full).unwrap(), &obj), "lossless round trip");
    }

    #[test]
    fn decoder_rejects_a_numbered_row_out_of_order() {
        let obj = rows(6);
        let mut metas = Vec::new();
        let full = encode_inner(&obj, &mut metas);
        let swapped = full.replacen("\n2|", "\n3|", 1);
        assert!(decode(&swapped).is_err(), "row numbers are checked");
    }
}
