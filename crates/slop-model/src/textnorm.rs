//! Text cleanup some models were trained with ("normalize": "textnorm-v1"
//! in `tells.json`, work1 and later): look-alike letters and invisible
//! characters can't hide text from them. Port of scripts/ml/textnorm.py,
//! with the same tables (data/homoglyphs.json) and test cases.

use std::collections::HashMap;
use std::sync::OnceLock;

use unicode_normalization::UnicodeNormalization;

pub const VERSION: &str = "textnorm-v1";

struct Tables {
    zero_width: Vec<char>,
    homoglyphs: HashMap<char, String>,
}

fn code_point(s: &str) -> Option<char> {
    char::from_u32(u32::from_str_radix(s.strip_prefix("U+")?, 16).ok()?)
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let v: serde_json::Value =
            serde_json::from_str(include_str!("../data/homoglyphs.json")).expect("bundled table");
        let zero_width = v["zero_width"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| code_point(c.as_str()?))
            .collect();
        let homoglyphs = v["homoglyphs"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(k, r)| Some((code_point(k)?, r.as_str()?.to_string())))
            .collect();
        Tables {
            zero_width,
            homoglyphs,
        }
    })
}

fn map_homoglyphs(s: &str, t: &Tables) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match t.homoglyphs.get(&c) {
            Some(r) => out.push_str(r),
            None => out.push(c),
        }
    }
    out
}

/// textnorm-v1: (1) delete zero-width characters, (2) map look-alikes,
/// (3) NFKC, (4) map look-alikes again (NFKC folds some to other letters).
pub fn norm(text: &str) -> String {
    let t = tables();
    let kept: String = text.chars().filter(|c| !t.zero_width.contains(c)).collect();
    let nfkc: String = map_homoglyphs(&kept, t).nfkc().collect();
    map_homoglyphs(&nfkc, t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_python_cases() {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("../data/normalize_cases.json")).unwrap();
        let cases = cases.as_array().unwrap();
        assert_eq!(cases.len(), 22);
        for c in cases {
            let (i, e) = (c["input"].as_str().unwrap(), c["expected"].as_str().unwrap());
            assert_eq!(norm(i), e, "input {i:?}");
        }
    }
}
