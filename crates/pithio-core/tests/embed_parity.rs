use pithio_core::select::embed::{embed, token_ids};

#[test]
fn word_pieces_and_vectors_match_the_original_model() {
    let cases: serde_json::Value = serde_json::from_str(include_str!("data/embed_parity.json")).unwrap();
    let mut checked = 0;
    for case in cases.as_array().unwrap() {
        let text = case["text"].as_str().unwrap();
        let want: Vec<u32> = case["ids"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
        assert_eq!(token_ids(text), want, "word pieces differ for {text:?}");
        if let Some(vec) = case.get("vector") {
            let got = embed(text);
            for (g, w) in got.iter().zip(vec.as_array().unwrap()) {
                assert!((g - w.as_f64().unwrap() as f32).abs() < 2e-5, "vector differs for {text:?}");
            }
            checked += 1;
        }
    }
    assert!(checked >= 50);
}
