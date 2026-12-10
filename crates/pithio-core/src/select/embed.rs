//! Built-in static text embeddings (potion-base-8M, MIT; see `assets/potion-base-8M/LICENSE.md`): a text's vector is
//! the mean of its word-piece vectors, scaled to length 1. Word pieces follow the BERT uncased tokenizer the model was
//! made with; the first 512 pieces are used and unknown pieces are left out, as the model's own encoder does.

use std::collections::HashMap;
use std::sync::OnceLock;
use unicode_general_category::{get_general_category, GeneralCategory as G};
use unicode_normalization::UnicodeNormalization;

const VOCAB: &str = include_str!("../../assets/potion-base-8M/vocab.txt");
const VECTORS: &[u8] = include_bytes!("../../assets/potion-base-8M/embeddings.f16");
pub const DIM: usize = 256;
const UNK: u32 = 1;
const MAX_PIECES: usize = 512;
const MAX_WORD_CHARS: usize = 100;

fn vocab() -> &'static HashMap<&'static str, u32> {
    static V: OnceLock<HashMap<&'static str, u32>> = OnceLock::new();
    V.get_or_init(|| {
        let rows = VECTORS.len() / (2 * DIM);
        VOCAB.split('\n').take(rows).enumerate().map(|(i, t)| (t, i as u32)).collect()
    })
}

fn half(b: u16) -> f32 {
    let sign = ((b >> 15) as u32) << 31;
    let exp = ((b >> 10) & 0x1f) as u32;
    let frac = (b & 0x3ff) as u32;
    let bits = match exp {
        0 if frac == 0 => sign,
        0 => {
            let (mut e, mut f) = (113u32, frac);
            while f & 0x400 == 0 {
                f <<= 1;
                e -= 1;
            }
            sign | (e << 23) | ((f & 0x3ff) << 13)
        }
        31 => sign | 0x7f80_0000 | (frac << 13),
        _ => sign | ((exp + 112) << 23) | (frac << 13),
    };
    f32::from_bits(bits)
}

fn is_control(c: char) -> bool {
    !matches!(c, '\t' | '\n' | '\r')
        && matches!(get_general_category(c), G::Control | G::Format | G::Unassigned | G::PrivateUse | G::Surrogate)
}

fn is_chinese(c: char) -> bool {
    matches!(c as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x20000..=0x2A6DF | 0x2A700..=0x2B73F | 0x2B740..=0x2B81F
        | 0x2B920..=0x2CEAF | 0xF900..=0xFAFF | 0x2F800..=0x2FA1F)
}

fn is_punctuation(c: char) -> bool {
    c.is_ascii_punctuation()
        || matches!(
            get_general_category(c),
            G::ConnectorPunctuation
                | G::DashPunctuation
                | G::ClosePunctuation
                | G::FinalPunctuation
                | G::InitialPunctuation
                | G::OtherPunctuation
                | G::OpenPunctuation
        )
}

fn normalize(text: &str) -> String {
    let mut clean = String::with_capacity(text.len());
    for c in text.chars() {
        if c == '\0' || c == '\u{fffd}' || is_control(c) {
            continue;
        }
        let c = if matches!(c, '\t' | '\n' | '\r') || c.is_whitespace() { ' ' } else { c };
        if is_chinese(c) {
            clean.push(' ');
            clean.push(c);
            clean.push(' ');
        } else {
            clean.push(c);
        }
    }
    clean.nfd().filter(|&c| get_general_category(c) != G::NonspacingMark).flat_map(char::to_lowercase).collect()
}

fn words(norm: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in norm.char_indices() {
        if c.is_whitespace() || is_punctuation(c) {
            if let Some(s) = start.take() {
                out.push(&norm[s..i]);
            }
            if !c.is_whitespace() {
                out.push(&norm[i..i + c.len_utf8()]);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        out.push(&norm[s..]);
    }
    out
}

fn pieces(word: &str, v: &HashMap<&str, u32>, out: &mut Vec<u32>) {
    if word.chars().count() > MAX_WORD_CHARS {
        out.push(UNK);
        return;
    }
    let mark = out.len();
    let mut start = 0;
    let mut buf = String::new();
    while start < word.len() {
        let mut end = word.len();
        let mut found = None;
        while start < end {
            buf.clear();
            if start > 0 {
                buf.push_str("##");
            }
            buf.push_str(&word[start..end]);
            if let Some(&id) = v.get(buf.as_str()) {
                found = Some(id);
                break;
            }
            end = word[..end].char_indices().next_back().map_or(0, |(i, _)| i);
        }
        match found {
            Some(id) => {
                out.push(id);
                start = end;
            }
            None => {
                out.truncate(mark);
                out.push(UNK);
                return;
            }
        }
    }
}

pub fn token_ids(text: &str) -> Vec<u32> {
    let v = vocab();
    let norm = normalize(text);
    let mut out = Vec::new();
    for w in words(&norm) {
        pieces(w, v, &mut out);
    }
    out
}

pub fn embed(text: &str) -> Vec<f32> {
    let mut acc = vec![0f32; DIM];
    let ids: Vec<u32> = token_ids(text).into_iter().take(MAX_PIECES).filter(|&i| i != UNK).collect();
    if ids.is_empty() {
        return acc;
    }
    for &id in &ids {
        let row = &VECTORS[id as usize * 2 * DIM..(id as usize + 1) * 2 * DIM];
        let (pairs, _) = row.as_chunks::<2>();
        for (a, b) in acc.iter_mut().zip(pairs) {
            *a += half(u16::from_le_bytes(*b));
        }
    }
    let n = ids.len() as f32;
    acc.iter_mut().for_each(|a| *a /= n);
    let norm = acc.iter().map(|a| a * a).sum::<f32>().sqrt();
    if norm > 0.0 {
        acc.iter_mut().for_each(|a| *a /= norm);
    }
    acc
}

pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[cfg(test)]
mod tests {
    use super::{embed, half, token_ids, DIM};

    #[test]
    fn half_floats_decode_like_ieee() {
        assert_eq!(half(0x3c00), 1.0);
        assert_eq!(half(0xc000), -2.0);
        assert_eq!(half(0x0001), 2f32.powi(-24));
        assert_eq!(half(0x7bff), 65504.0);
        assert_eq!(half(0x0000), 0.0);
    }

    #[test]
    fn same_text_same_vector_and_unit_length() {
        let a = embed("How do I set the HTTPS proxy?");
        assert_eq!(a, embed("How do I set the HTTPS proxy?"));
        assert_eq!(a.len(), DIM);
        assert!((a.iter().map(|x| x * x).sum::<f32>() - 1.0).abs() < 1e-4);
        assert!(embed("").iter().all(|x| *x == 0.0));
        assert!(token_ids("hello world").len() == 2);
    }
}
