//! `rank_bm25.BM25Okapi` (k1=1.5, b=0.75, epsilon=0.25), with the same operation order as its numpy code so scores
//! (and therefore rankings and ties) are bit-identical, plus the pipeline's `_words` tokenizer.

use indexmap::IndexMap;
use regex::Regex;
use std::sync::OnceLock;

/// `pithio.pipeline._words`: ASCII identifiers or digit runs, lowercased, plus their snake/camel parts.
pub fn words(s: &str) -> Vec<String> {
    static TOK: OnceLock<Regex> = OnceLock::new();
    let tok = TOK.get_or_init(|| Regex::new(r"[A-Za-z_][A-Za-z0-9_]*|\d+").unwrap());
    let mut out = Vec::new();
    for m in tok.find_iter(s) {
        let t = m.as_str();
        out.push(t.to_lowercase());
        let parts = split_ident(t);
        if parts.len() > 1 {
            out.extend(parts.iter().map(|p| p.to_lowercase()));
        }
    }
    out
}

fn split_ident(t: &str) -> Vec<String> {
    let cs: Vec<char> = t.chars().collect();
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c == '_' {
            parts.push(std::mem::take(&mut cur));
            while i < cs.len() && cs[i] == '_' {
                i += 1;
            }
            continue;
        }
        if i > 0 && (cs[i - 1].is_ascii_lowercase() || cs[i - 1].is_ascii_digit()) && c.is_ascii_uppercase() {
            parts.push(std::mem::take(&mut cur));
        }
        cur.push(c);
        i += 1;
    }
    parts.push(cur);
    parts.into_iter().filter(|p| !p.is_empty()).collect()
}

pub struct Bm25 {
    doc_freqs: Vec<IndexMap<String, usize>>,
    doc_len: Vec<usize>,
    avgdl: f64,
    idf: IndexMap<String, f64>,
}

impl Bm25 {
    const K1: f64 = 1.5;
    const B: f64 = 0.75;
    const EPS: f64 = 0.25;

    pub fn new(corpus: &[Vec<String>]) -> Bm25 {
        let mut nd: IndexMap<String, usize> = IndexMap::new();
        let mut num_doc = 0usize;
        let mut doc_freqs = Vec::new();
        let mut doc_len = Vec::new();
        for doc in corpus {
            doc_len.push(doc.len());
            num_doc += doc.len();
            let mut f: IndexMap<String, usize> = IndexMap::new();
            for w in doc {
                *f.entry(w.clone()).or_insert(0) += 1;
            }
            for w in f.keys() {
                *nd.entry(w.clone()).or_insert(0) += 1;
            }
            doc_freqs.push(f);
        }
        let n = corpus.len();
        let avgdl = num_doc as f64 / n as f64;
        let mut idf: IndexMap<String, f64> = IndexMap::new();
        let mut idf_sum = 0.0f64;
        let mut negative = Vec::new();
        for (w, &freq) in &nd {
            let v = (n as f64 - freq as f64 + 0.5).ln() - (freq as f64 + 0.5).ln();
            idf.insert(w.clone(), v);
            idf_sum += v;
            if v < 0.0 {
                negative.push(w.clone());
            }
        }
        let average = idf_sum / idf.len() as f64;
        let eps = Self::EPS * average;
        for w in negative {
            idf.insert(w, eps);
        }
        Bm25 { doc_freqs, doc_len, avgdl, idf }
    }

    /// The score of one text (its words) against `query`, with this corpus's word weights and average length.
    pub fn score_words(&self, doc: &[String], query: &[String]) -> f64 {
        let mut f: IndexMap<&str, usize> = IndexMap::new();
        for w in doc {
            *f.entry(w.as_str()).or_insert(0) += 1;
        }
        let dl = doc.len() as f64;
        query
            .iter()
            .map(|q| {
                let idf = self.idf.get(q).copied().unwrap_or(0.0);
                let tf = f.get(q.as_str()).copied().unwrap_or(0) as f64;
                idf * (tf * (Self::K1 + 1.0)
                    / (tf + Self::K1 * ((1.0 - Self::B) + Self::B * dl / self.avgdl.max(1e-9))))
            })
            .sum()
    }

    pub fn scores(&self, query: &[String]) -> Vec<f64> {
        let mut score = vec![0.0f64; self.doc_len.len()];
        for q in query {
            let idf = self.idf.get(q).copied().unwrap_or(0.0);
            for (i, s) in score.iter_mut().enumerate() {
                let f = self.doc_freqs[i].get(q).copied().unwrap_or(0) as f64;
                let dl = self.doc_len[i] as f64;
                let denom = f + Self::K1 * ((1.0 - Self::B) + Self::B * dl / self.avgdl);
                *s += idf * (f * (Self::K1 + 1.0) / denom);
            }
        }
        score
    }
}

/// `sorted(sorted(range(n), key=lambda i: (-scores[i], i))[:k])`
pub fn top_k(scores: &[f64], k: usize) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..scores.len()).collect();
    idx.sort_by(|&a, &b| (-scores[a]).partial_cmp(&-scores[b]).unwrap_or(std::cmp::Ordering::Equal).then(a.cmp(&b)));
    let mut keep: Vec<usize> = idx.into_iter().take(k).collect();
    keep.sort();
    keep
}
