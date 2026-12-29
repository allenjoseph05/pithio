//! o200k token counting, identical to tiktoken's o200k_base
//! (`tiktoken.get_encoding("o200k_base").encode(text, disallowed_special=())`): special-token text such as
//! `<|endoftext|>` is counted as ordinary text, never as a special token.
//!
//! Own counter instead of `tiktoken_rs::o200k_base()`: that constructor base64-decodes 200k ranks and builds several
//! tables at every process start (~200-260 ms), which was most of a large hook call. Here the ranks come from a
//! precomputed binary table (`assets/o200k_ranks.bin`, built by `tools/make_o200k_bin.py` from the o200k_base rank file
//! published with OpenAI's tiktoken, MIT licence) and only a hash map of borrowed slices is built. The split pattern
//! and the byte-pair merge follow tiktoken's (MIT licence; tiktoken-rs `vendor_tiktoken.rs`), counting instead of
//! collecting ranks. Counts are identical to tiktoken's o200k_base.

use rustc_hash::FxHashMap;
use std::sync::OnceLock;

static RANKS: &[u8] = include_bytes!("../../assets/o200k_ranks.bin");

const PATTERN: &str = concat!(
    r#"[^\r\n\p{L}\p{N}]?[\p{Lu}\p{Lt}\p{Lm}\p{Lo}\p{M}]*[\p{Ll}\p{Lm}\p{Lo}\p{M}]+(?i:'s|'t|'re|'ve|'m|'ll|'d)?"#,
    "|",
    r#"[^\r\n\p{L}\p{N}]?[\p{Lu}\p{Lt}\p{Lm}\p{Lo}\p{M}]+[\p{Ll}\p{Lm}\p{Lo}\p{M}]*(?i:'s|'t|'re|'ve|'m|'ll|'d)?"#,
    "|",
    r#"\p{N}{1,3}"#,
    "|",
    r#" ?[^\s\p{L}\p{N}]+[\r\n/]*"#,
    "|",
    r#"\s*[\r\n]+"#,
    "|",
    r#"\s+(?!\S)"#,
    "|",
    r#"\s+"#
);

struct Bpe {
    ranks: FxHashMap<&'static [u8], u32>,
    split: fancy_regex::Regex,
}

fn bpe() -> &'static Bpe {
    static BPE: OnceLock<Bpe> = OnceLock::new();
    BPE.get_or_init(|| {
        let mut ranks = FxHashMap::with_capacity_and_hasher(200_000, Default::default());
        let (mut pos, mut rank) = (0usize, 0u32);
        while pos < RANKS.len() {
            let len = u16::from_le_bytes([RANKS[pos], RANKS[pos + 1]]) as usize;
            ranks.insert(&RANKS[pos + 2..pos + 2 + len], rank);
            pos += 2 + len;
            rank += 1;
        }
        Bpe { ranks, split: fancy_regex::Regex::new(PATTERN).expect("o200k split pattern") }
    })
}

const LONG_PIECE: usize = 128;

fn merged_len_long(ranks: &FxHashMap<&'static [u8], u32>, piece: &[u8]) -> usize {
    use std::cmp::Reverse;
    let end = piece.len();
    let mut next: Vec<usize> = (1..=end).collect();
    let mut previous: Vec<Option<usize>> = (0..end).map(|i| i.checked_sub(1)).collect();
    let mut alive = vec![true; end];
    let mut pairs = std::collections::BinaryHeap::with_capacity(end);
    let pair = |a: usize, b: usize| ranks.get(&piece[a..b]).map(|&rank| Reverse((rank, a, b)));
    pairs.extend((0..end - 1).filter_map(|i| pair(i, i + 2)));
    let mut parts = end;
    while let Some(Reverse((_, start, stop))) = pairs.pop() {
        let middle = next[start];
        if !alive[start] || middle == end || next[middle] != stop {
            continue;
        }
        alive[middle] = false;
        next[start] = stop;
        parts -= 1;
        if stop < end {
            previous[stop] = Some(start);
            pairs.extend(pair(start, next[stop]));
        }
        if let Some(before) = previous[start] {
            pairs.extend(pair(before, stop));
        }
    }
    parts
}

fn merged_len(ranks: &FxHashMap<&'static [u8], u32>, piece: &[u8]) -> usize {
    if piece.len() == 1 {
        return 1;
    }
    let rank_of = |a: usize, b: usize| ranks.get(&piece[a..b]).copied().unwrap_or(u32::MAX);
    let mut parts: Vec<(usize, u32)> = Vec::with_capacity(piece.len() + 1);
    let mut min_rank = (u32::MAX, usize::MAX);
    for i in 0..piece.len() - 1 {
        let r = rank_of(i, i + 2);
        if r < min_rank.0 {
            min_rank = (r, i);
        }
        parts.push((i, r));
    }
    parts.push((piece.len() - 1, u32::MAX));
    parts.push((piece.len(), u32::MAX));
    let get_rank = |parts: &Vec<(usize, u32)>, i: usize| {
        if i + 3 < parts.len() {
            rank_of(parts[i].0, parts[i + 3].0)
        } else {
            u32::MAX
        }
    };
    while min_rank.0 != u32::MAX {
        let i = min_rank.1;
        if i > 0 {
            parts[i - 1].1 = get_rank(&parts, i - 1);
        }
        parts[i].1 = get_rank(&parts, i);
        parts.remove(i + 1);
        min_rank = (u32::MAX, usize::MAX);
        for (k, &(_, r)) in parts[..parts.len() - 1].iter().enumerate() {
            if r < min_rank.0 {
                min_rank = (r, k);
            }
        }
    }
    parts.len() - 1
}

const REMEMBER_FROM: usize = 64 * 1024;

pub fn ntok(text: &str) -> usize {
    if text.len() < REMEMBER_FROM {
        return count(text);
    }
    remembered(text, &COUNTS, count)
}

static COUNTS: std::sync::Mutex<Vec<(u64, usize, usize)>> = std::sync::Mutex::new(Vec::new());

pub(crate) fn remembered<T: Copy>(
    text: &str,
    memo: &std::sync::Mutex<Vec<(u64, usize, T)>>,
    f: impl Fn(&str) -> T,
) -> T {
    use std::hash::{Hash, Hasher};
    let mut h = rustc_hash::FxHasher::default();
    text.hash(&mut h);
    let key = (h.finish(), text.len());
    if let Ok(m) = memo.lock() {
        if let Some(&(_, _, v)) = m.iter().find(|(k, l, _)| (*k, *l) == key) {
            return v;
        }
    }
    let v = f(text);
    if let Ok(mut m) = memo.lock() {
        if m.len() >= 8 {
            m.remove(0);
        }
        m.push((key.0, key.1, v));
    }
    v
}

fn count(text: &str) -> usize {
    let b = bpe();
    let mut n = 0;
    for m in b.split.find_iter(text) {
        let piece = m.expect("o200k split pattern cannot fail on valid UTF-8").as_str().as_bytes();
        n += match piece {
            _ if b.ranks.contains_key(piece) => 1,
            _ if piece.len() >= LONG_PIECE => merged_len_long(&b.ranks, piece),
            _ => merged_len(&b.ranks, piece),
        };
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basics() {
        assert_eq!(ntok(""), 0);
        assert_eq!(ntok("hello world"), 2);
        assert!(ntok("<|endoftext|>") > 1);
        assert_eq!(bpe().ranks.len(), 199_998);
    }

    #[test]
    fn both_ways_of_merging_give_the_same_count() {
        let ranks = &bpe().ranks;
        let mut seed = 7u64;
        let mut random = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        for alphabet in ["a", "ab", "=-", "abcdefghijklmnopqrstuvwxyz", "ACGT", "的是不了人", "éàü "] {
            let letters: Vec<char> = alphabet.chars().collect();
            for size in [2, 3, 5, 17, 64, 127, 128, 400, 1500] {
                let piece: String = (0..size).map(|_| letters[random(letters.len())]).collect();
                let bytes = piece.as_bytes();
                assert_eq!(merged_len_long(ranks, bytes), merged_len(ranks, bytes), "{piece}");
            }
        }
    }

    #[test]
    fn a_long_run_without_spaces_is_counted_quickly() {
        let started = std::time::Instant::now();
        assert!(ntok(&"abcdefghij".repeat(30_000)) > 1000);
        assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    }
}
