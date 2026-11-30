//! Make a half-size copy of a model version: `tobf16 <src dir> <dst dir>`.
//! Weights are stored as bf16 (same range as f32); every other file is
//! copied, and `tells.json` gains `"dtype": "bf16"`. The source folder is
//! only read. Refuses to write into a folder that exists.
fn main() {
    let mut a = std::env::args().skip(1);
    let src = std::path::PathBuf::from(a.next().expect("src dir"));
    let dst = std::path::PathBuf::from(a.next().expect("dst dir"));
    assert!(!dst.exists(), "{} exists; pick a new version name", dst.display());
    std::fs::create_dir_all(&dst).unwrap();
    let tensors = candle_core::safetensors::load(src.join("model.safetensors"), &candle_core::Device::Cpu).unwrap();
    let half: std::collections::HashMap<String, candle_core::Tensor> = tensors
        .into_iter()
        .map(|(k, t)| {
            let t = if t.dtype() == candle_core::DType::F32 { t.to_dtype(candle_core::DType::BF16).unwrap() } else { t };
            (k, t)
        })
        .collect();
    candle_core::safetensors::save(&half, dst.join("model.safetensors")).unwrap();
    for e in std::fs::read_dir(&src).unwrap().flatten() {
        let name = e.file_name();
        if name == "model.safetensors" || name == "tells.json" || e.path().is_dir() {
            continue;
        }
        std::fs::copy(e.path(), dst.join(&name)).unwrap();
    }
    let mut t: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(src.join("tells.json")).unwrap()).unwrap();
    t["dtype"] = "bf16".into();
    let label = t.get("label").and_then(|v| v.as_str()).unwrap_or("").to_string();
    t["label"] = format!("{label} (half size)").trim().to_string().into();
    // The half-size copy of "Tells Base N" is "Tells Mini N".
    if let Some(n) = t.get("name").and_then(|v| v.as_str()).and_then(|n| n.strip_prefix("Tells Base ")) {
        t["name"] = format!("Tells Mini {n}").into();
    }
    std::fs::write(dst.join("tells.json"), serde_json::to_string_pretty(&t).unwrap()).unwrap();
    println!("wrote {}", dst.display());
}
