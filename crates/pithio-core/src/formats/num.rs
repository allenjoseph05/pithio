//! Number rules the pipeline uses (they follow Python's): `float(str)`, `int(x)` checks, `f"{x:.4g}"`, and the
//! built-in `sum()` of floats, which since Python 3.12 uses Neumaier compensated summation (not plain addition).

use crate::formats::text;
use unicode_general_category::{get_general_category, GeneralCategory as G};

/// Python `float(s)` for a str: strips Python whitespace, maps Unicode decimal digits to ASCII, accepts `_` between
/// digits, `inf`/`infinity`/`nan` (any case, optional sign), and ordinary decimal / exponent literals.
pub fn float_from_str(s: &str) -> Option<f64> {
    let t = text::strip(s);
    if t.is_empty() {
        return None;
    }
    let mut a = String::with_capacity(t.len());
    for c in t.chars() {
        if get_general_category(c) == G::DecimalNumber && !c.is_ascii_digit() {
            let d = c.to_digit(10).or_else(|| unicode_digit(c))?;
            a.push(char::from_digit(d, 10)?);
        } else if text::is_space(c) {
            return None;
        } else {
            a.push(c);
        }
    }
    let low = a.to_ascii_lowercase();
    let (sign, body) = match low.strip_prefix('-') {
        Some(r) => (-1.0, r),
        None => (1.0, low.strip_prefix('+').unwrap_or(&low)),
    };
    if body == "inf" || body == "infinity" {
        return Some(sign * f64::INFINITY);
    }
    if body == "nan" {
        return Some(f64::NAN);
    }
    let b = body.as_bytes();
    let mut i = 0;
    let mut clean = String::new();
    let digits = |i: &mut usize, clean: &mut String| -> bool {
        let start = *i;
        while *i < b.len()
            && (b[*i].is_ascii_digit()
                || (b[*i] == b'_'
                    && *i > start
                    && *i + 1 < b.len()
                    && b[*i + 1].is_ascii_digit()
                    && b[*i - 1].is_ascii_digit()))
        {
            if b[*i] != b'_' {
                clean.push(b[*i] as char);
            }
            *i += 1;
        }
        *i > start
    };
    let int_part = digits(&mut i, &mut clean);
    let mut frac_part = false;
    if i < b.len() && b[i] == b'.' {
        clean.push('.');
        i += 1;
        frac_part = digits(&mut i, &mut clean);
    }
    if !int_part && !frac_part {
        return None;
    }
    if i < b.len() && b[i] == b'e' {
        clean.push('e');
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            clean.push(b[i] as char);
            i += 1;
        }
        if !digits(&mut i, &mut clean) {
            return None;
        }
    }
    if i != b.len() {
        return None;
    }
    clean.parse::<f64>().ok().map(|v| sign * v)
}

fn unicode_digit(c: char) -> Option<u32> {
    let cp = c as u32;
    let mut start = cp;
    while start > 0 && char::from_u32(start - 1).is_some_and(|p| get_general_category(p) == G::DecimalNumber) {
        start -= 1;
    }
    Some((cp - start) % 10)
}

/// Python `sum(floats)` (start 0): Neumaier compensated summation, compensation added at the end if finite.
pub fn compensated_sum(xs: &[f64]) -> f64 {
    let mut it = xs.iter();
    let Some(first) = it.next() else { return 0.0 };
    let mut f = 0.0f64 + *first;
    let mut c = 0.0f64;
    for &x in it {
        let t = f + x;
        if f.abs() >= x.abs() {
            c += (f - t) + x;
        } else {
            c += (x - t) + f;
        }
        f = t;
    }
    if c != 0.0 && c.is_finite() {
        f += c;
    }
    f
}

/// `x == int(x)`; Err like Python when x is NaN (ValueError) or infinite (OverflowError).
pub fn is_integral(x: f64) -> Result<bool, String> {
    if x.is_nan() {
        return Err("cannot convert float NaN to integer".into());
    }
    if x.is_infinite() {
        return Err("cannot convert float infinity to integer".into());
    }
    Ok(x == x.trunc())
}

/// Python `str(int(x))` for a finite integral float (exact decimal digits, e.g. 1e20 → 100000000000000000000).
pub fn int_str(x: f64) -> String {
    let s = format!("{:.0}", x.trunc());
    if s == "-0" {
        "0".into()
    } else {
        s
    }
}

/// Python `f"{x:.4g}"`.
pub fn fmt_4g(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let e = format!("{:.3e}", x);
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    if (-4..4).contains(&exp) {
        let decimals = (3 - exp).max(0) as usize;
        let f = format!("{:.*}", decimals, x);
        strip_zeros(&f)
    } else {
        let m = strip_zeros(mant);
        let es = if exp < 0 { format!("-{:02}", -exp) } else { format!("+{:02}", exp) };
        format!("{m}e{es}")
    }
}

fn strip_zeros(s: &str) -> String {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn python_numbers() {
        for (s, v) in [
            ("1_000", Some(1000.0)),
            (" 12 ", Some(12.0)),
            ("1e3", Some(1000.0)),
            (".5", Some(0.5)),
            ("5.", Some(5.0)),
            ("-Infinity", Some(f64::NEG_INFINITY)),
            ("1__0", None),
            ("_1", None),
            ("1_", None),
            ("abc", None),
            ("", None),
            ("١٢", Some(12.0)),
            ("1 2", None),
            ("+3.5E-2", Some(0.035)),
        ] {
            assert_eq!(float_from_str(s), v, "{s}");
        }
        assert!(float_from_str("nan").unwrap().is_nan());
        for (x, py) in [
            (1234.5, "1234"),
            (12345.0, "1.234e+04"),
            (0.0001234, "0.0001234"),
            (0.00001234, "1.234e-05"),
            (2.5, "2.5"),
            (2.6666666, "2.667"),
            (100.0, "100"),
            (-0.5, "-0.5"),
            (1e20, "1e+20"),
        ] {
            assert_eq!(fmt_4g(x), py, "{x}");
        }
        assert_eq!(compensated_sum(&[0.1, 0.2, 0.3]), 0.6);
        assert_eq!(int_str(1e20), "100000000000000000000");
    }
}
