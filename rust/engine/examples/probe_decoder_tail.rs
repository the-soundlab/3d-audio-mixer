//! Where the energy of the binaural Ambisonics decoder lies in time: per
//! 256-sample window, summed over all channels and both ears (dB relative to
//! the loudest window). A late hump is a copy of the sound heard as an echo
//! in the tracked playback ("Mit Kopfbewegung anhören").
//!
//!   probe_decoder_tail [order]

use engine::profile::HrtfChoice;
use engine::virtualize::ambisonic_filters;

fn main() {
    let order: usize = std::env::args().nth(1).map_or(3, |v| v.parse().unwrap());
    let filters = ambisonic_filters(&HrtfChoice::standard(), order, 48000);
    let len = filters[0][0].len();
    let w = 256;
    let mut e = vec![0.0f64; len.div_ceil(w)];
    for ears in &filters {
        for h in ears {
            for (t, &v) in h.iter().enumerate() {
                e[t / w] += v as f64 * v as f64;
            }
        }
    }
    let top = e.iter().cloned().fold(0.0, f64::max);
    println!("filter length {len} samples ({:.1} ms)", len as f64 / 48.0);
    for (i, v) in e.iter().enumerate() {
        println!("{:5.1} ms {:7.1} dB", (i * w) as f64 / 48.0, 10.0 * (v / top).max(1e-20).log10());
    }
}
