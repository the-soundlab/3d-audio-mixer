//! Writes the listening test's profile features (app/data/hrtf-features.json):
//! Standard, the bundled profiles and every SOFA file given (catalog
//! downloads, converted exactly as the program converts them).
//!
//! cargo run --release -p mixer3d-engine --example hrtf_features -- <out.json> <profiles dir> <sofa dir>
//! (a SOFA file's name without .sofa is the catalog id)

use engine::profile::{HrtfProfile, ProfileFeatures, ProfileInfo};
use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn json(id: &str, f: &ProfileFeatures) -> String {
    let sig: Vec<String> = f.signature.iter().map(|v| format!("{v:.1}")).collect();
    format!(
        "  \"{id}\": {{\"itd_us\": {}, \"ild_db\": {:.1}, \"front_back_db\": {:.1}, \"height_db\": {:.1}, \"notch_hz\": {}, \"signature\": [{}]}}",
        f.traits.itd_us,
        f.ild_db,
        f.traits.front_back_db,
        f.traits.height_db,
        f.notch_hz,
        sig.join(", ")
    )
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = PathBuf::from(&args[0]);
    let mut jobs: Vec<(String, PathBuf, bool)> = Vec::new();
    for dir in &args[1..] {
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir).expect("dir").filter_map(|e| e.ok().map(|e| e.path())).collect();
        files.sort();
        for f in files {
            let ext = f.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
            let id = f.file_stem().unwrap().to_string_lossy().to_string();
            if ext == "m3dhrtf" || ext == "sofa" {
                jobs.push((id, f.clone(), ext == "sofa"));
            }
        }
    }
    let mut rows = vec![("standard".to_string(), HrtfProfile::standard().features())];
    let done: Vec<(String, ProfileFeatures)> = jobs
        .par_iter()
        .with_max_len(1)
        .map(|(id, path, sofa)| {
            let profile = if *sofa {
                let bytes = std::fs::read(path).expect("read");
                HrtfProfile::from_sofa(&bytes, id, ProfileInfo { name: id.clone(), ..Default::default() }).expect("convert")
            } else {
                HrtfProfile::load(Path::new(path), id).expect("load")
            };
            let f = Arc::new(profile).features();
            eprintln!("{id}: {f:?}");
            (id.clone(), f)
        })
        .collect();
    rows.extend(done);
    let body: Vec<String> = rows.iter().map(|(id, f)| json(id, f)).collect();
    std::fs::write(&out, format!("{{\n{}\n}}\n", body.join(",\n"))).expect("write");
    eprintln!("{} profiles -> {}", rows.len(), out.display());
}
