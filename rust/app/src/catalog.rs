//! Catalog of free HRTF profiles that can be downloaded on demand (ARI and
//! HUTUBS on sofacoustics.org). The traits were measured once from every
//! file (see rust/app/data/hrtf-catalog.json), so the search can filter by
//! head size, front/back and height before anything is downloaded.

use engine::profile::{HrtfProfile, ProfileInfo, ProfileTraits};
use serde::Deserialize;
use std::io::Read;
use std::path::PathBuf;

#[derive(Clone, Debug, Deserialize)]
pub struct CatalogEntry {
    pub id: String,
    pub name: String,
    pub url: String,
    pub license: String,
    pub size: u64,
    pub itd_us: f64,
    pub front_back_db: f64,
    pub height_db: f64,
}

impl CatalogEntry {
    pub fn traits(&self) -> ProfileTraits {
        ProfileTraits { itd_us: self.itd_us, front_back_db: self.front_back_db, height_db: self.height_db }
    }
}

pub fn entries() -> Vec<CatalogEntry> {
    serde_json::from_str(include_str!("../data/hrtf-catalog.json")).unwrap_or_default()
}

/// Does every word of `query` appear in `text`, allowing typing errors?
/// A word matches when it is part of the text, or when it is within one
/// edit (letters swapped, missing, extra or wrong; two from 7 letters) of
/// a word of the text or of that word's start (the search runs while
/// typing). Words of up to 3 letters must match exactly ("H3", "ARI").
pub fn fuzzy_matches(text: &str, query: &str) -> bool {
    // (German spellings without umlauts count as the same: "gross", "hoehe")
    let fold = |s: &str| s.to_lowercase().replace('ß', "ss").replace('ä', "ae").replace('ö', "oe").replace('ü', "ue");
    let (text, query) = (fold(text), fold(query));
    let words: Vec<Vec<char>> =
        text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(|w| w.chars().collect()).collect();
    query.split_whitespace().all(|q| {
        if text.contains(q) {
            return true;
        }
        let q: Vec<char> = q.chars().filter(|c| c.is_alphanumeric()).collect();
        let allowed = match q.len() {
            0 => return true,
            1..=3 => return false,
            4..=6 => 1,
            _ => 2,
        };
        words.iter().any(|w| edit_distance(&q, w) <= allowed || (w.len() > q.len() && edit_distance(&q, &w[..q.len()]) <= allowed))
    })
}

/// Optimal string alignment distance: insertions, deletions, substitutions
/// and swaps of two neighbouring letters count one each.
fn edit_distance(a: &[char], b: &[char]) -> usize {
    let (n, m) = (a.len(), b.len());
    let mut d = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=m {
        d[0][j] = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[n][m]
}

/// Largest download accepted (the files are 1.6 to 3 MB).
const MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Downloads, converts and stores a catalog profile; returns its name.
pub fn download(entry: &CatalogEntry, target: &PathBuf) -> Result<String, String> {
    let response = ureq::get(&entry.url).timeout(std::time::Duration::from_secs(60)).call().map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    response.into_reader().take(MAX_BYTES).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let info = ProfileInfo {
        name: entry.name.clone(),
        source: entry.url.clone(),
        license: entry.license.clone(),
        traits: None, // computed during the conversion
        zenith: false,
    };
    let profile = HrtfProfile::from_sofa(&bytes, &entry.id, info).map_err(|e| e.to_string())?;
    if let Some(dir) = target.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    profile.save(target).map_err(|e| e.to_string())?;
    Ok(profile.info.name.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_forgives_typing_errors() {
        let text = "HUTUBS – Person 86 (Kopf groß, vorne/hinten mittel, Höhe deutlich) – zum Herunterladen, 1,7 MB HUTUBS Mensch";
        for q in ["hutubs", "HUTBUS", "hutub", "hutbs", "kopf gross", "Kopf groß", "persn 86", "deutlihc", "vorne/hinten", "menschen"] {
            assert!(fuzzy_matches(text, q), "{q}");
        }
        for q in ["sadie", "kunstkopf", "Person 87", "klein", "ari", "hoehe xyz"] {
            assert!(!fuzzy_matches(text, q), "{q}");
        }
        // short words: exactly
        assert!(fuzzy_matches("SADIE II – Person H3", "h3"));
        assert!(!fuzzy_matches("SADIE II – Person H4", "h3"));
        assert!(fuzzy_matches("anything", ""));
        assert_eq!(edit_distance(&['a', 'b'], &['b', 'a']), 1);
    }

    #[test]
    fn the_catalog_reads() {
        let entries = entries();
        assert!(entries.len() > 200);
        assert!(entries.iter().all(|e| e.id.starts_with("ari-") || e.id.starts_with("hutubs-")));
    }
}
