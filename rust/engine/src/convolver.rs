//! Uniformly partitioned FFT convolution (overlap-save) for real time:
//! several input channels, each with its own impulse response per output
//! channel, summed per output. The latency is one block. New impulse
//! responses (prepared in another thread) take over with a cross-fade over
//! one block, so a room that changes doesn't click.

use crate::fft::{plan32, C32};
use rustfft::Fft;
use std::sync::Arc;

/// Impulse responses split into partitions and transformed, ready for a
/// Partitioned convolver with the same block size.
pub struct Filters {
    block: usize,
    /// [input][output][partition] -> spectrum (block + 1 bins).
    spectra: Vec<Vec<Vec<Vec<C32>>>>,
    parts: usize,
}

impl Filters {
    /// `irs[input][output]` = impulse response (any length).
    pub fn new(block: usize, irs: &[Vec<Vec<f32>>]) -> Filters {
        let n = 2 * block;
        let fwd = plan32(n, false);
        let parts = irs.iter().flatten().map(|ir| ir.len().div_ceil(block)).max().unwrap_or(1).max(1);
        let mut buf = vec![C32::new(0.0, 0.0); n];
        let spectra = irs
            .iter()
            .map(|outs| {
                outs.iter()
                    .map(|ir| {
                        (0..parts)
                            .map(|p| {
                                buf.iter_mut().for_each(|c| *c = C32::new(0.0, 0.0));
                                let start = p * block;
                                if start < ir.len() {
                                    for (k, &v) in ir[start..ir.len().min(start + block)].iter().enumerate() {
                                        buf[k] = C32::new(v, 0.0);
                                    }
                                }
                                fwd.process(&mut buf);
                                buf[..=block].to_vec()
                            })
                            .collect()
                    })
                    .collect()
            })
            .collect();
        Filters { block, spectra, parts }
    }

    pub fn inputs(&self) -> usize {
        self.spectra.len()
    }

    pub fn outputs(&self) -> usize {
        self.spectra.first().map_or(0, |o| o.len())
    }
}

pub struct Partitioned {
    block: usize,
    fwd: Arc<dyn Fft<f32>>,
    inv: Arc<dyn Fft<f32>>,
    filters: Arc<Filters>,
    /// Taking over from these during the next block.
    previous: Option<Arc<Filters>>,
    /// [input][slot] spectra of the last input blocks (ring, newest at `pos`).
    fdl: Vec<Vec<Vec<C32>>>,
    pos: usize,
    /// Last input block per input (overlap-save).
    last: Vec<Vec<f32>>,
    buf: Vec<C32>,
    acc: Vec<C32>,
    tmp: Vec<f32>,
}

impl Partitioned {
    /// `max_parts`: room for impulse responses up to this many partitions
    /// (later filters may be longer than the first ones only up to this).
    pub fn new(filters: Arc<Filters>, max_parts: usize) -> Partitioned {
        let block = filters.block;
        let n = 2 * block;
        let slots = max_parts.max(filters.parts);
        let inputs = filters.inputs();
        Partitioned {
            block,
            fwd: plan32(n, false),
            inv: plan32(n, true),
            fdl: vec![vec![vec![C32::new(0.0, 0.0); block + 1]; slots]; inputs],
            pos: 0,
            last: vec![vec![0.0; block]; inputs],
            buf: vec![C32::new(0.0, 0.0); n],
            acc: vec![C32::new(0.0, 0.0); block + 1],
            tmp: vec![0.0; block],
            filters,
            previous: None,
        }
    }

    pub fn block(&self) -> usize {
        self.block
    }

    /// New impulse responses (same block size and channel counts); they
    /// fade in over the next block. Partitions beyond the room reserved in
    /// `new` are left out. Nothing is freed here (the audio thread may call
    /// it): the caller keeps the filters.
    pub fn set_filters(&mut self, filters: Arc<Filters>) {
        if filters.block != self.block || filters.inputs() != self.filters.inputs() || filters.outputs() != self.filters.outputs() {
            return;
        }
        if Arc::ptr_eq(&filters, &self.filters) {
            return;
        }
        let old = std::mem::replace(&mut self.filters, filters);
        self.previous = Some(old);
    }

    /// Forgets the input so far (a jump in the input).
    pub fn reset(&mut self) {
        for ring in self.fdl.iter_mut() {
            for slot in ring.iter_mut() {
                slot.iter_mut().for_each(|c| *c = C32::new(0.0, 0.0));
            }
        }
        for l in self.last.iter_mut() {
            l.iter_mut().for_each(|v| *v = 0.0);
        }
        self.previous = None;
    }

    /// One block: `input[i]` and `output[o]` have `block` samples; the
    /// output is overwritten.
    pub fn process(&mut self, input: &[&[f32]], output: &mut [Vec<f32>]) {
        let b = self.block;
        let n = 2 * b;
        let slots = self.fdl.first().map_or(1, |f| f.len());
        self.pos = (self.pos + 1) % slots;
        for (i, x) in input.iter().enumerate() {
            for k in 0..b {
                self.buf[k] = C32::new(self.last[i][k], 0.0);
                self.buf[b + k] = C32::new(x[k], 0.0);
            }
            self.last[i].copy_from_slice(&x[..b]);
            self.fwd.process(&mut self.buf);
            self.fdl[i][self.pos].copy_from_slice(&self.buf[..=b]);
        }
        let scale = 1.0 / n as f32;
        let fading = self.previous.take();
        for (o, out) in output.iter_mut().enumerate() {
            Self::convolve(&self.fdl, self.pos, &self.filters, o, &mut self.acc);
            Self::inverse(&self.inv, &self.acc, &mut self.buf, b);
            for k in 0..b {
                out[k] = self.buf[b + k].re * scale;
            }
            if let Some(old) = &fading {
                Self::convolve(&self.fdl, self.pos, old, o, &mut self.acc);
                Self::inverse(&self.inv, &self.acc, &mut self.buf, b);
                for k in 0..b {
                    self.tmp[k] = self.buf[b + k].re * scale;
                }
                for k in 0..b {
                    let u = (k as f32 + 0.5) / b as f32;
                    out[k] = out[k] * u + self.tmp[k] * (1.0 - u);
                }
            }
        }
    }

    fn convolve(fdl: &[Vec<Vec<C32>>], pos: usize, filters: &Filters, o: usize, acc: &mut [C32]) {
        acc.iter_mut().for_each(|c| *c = C32::new(0.0, 0.0));
        let slots = fdl.first().map_or(1, |f| f.len());
        for (i, ring) in fdl.iter().enumerate() {
            for (p, h) in filters.spectra[i][o].iter().take(slots).enumerate() {
                let x = &ring[(pos + slots - p) % slots];
                for ((a, xv), hv) in acc.iter_mut().zip(x).zip(h) {
                    *a += xv * hv;
                }
            }
        }
    }

    /// Hermitian spectrum (bins 0..=b) back to the time domain in `buf`.
    fn inverse(inv: &Arc<dyn Fft<f32>>, acc: &[C32], buf: &mut [C32], b: usize) {
        let n = 2 * b;
        buf[..=b].copy_from_slice(acc);
        for k in 1..b {
            buf[n - k] = acc[k].conj();
        }
        inv.process(buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Same result as a direct convolution, across block boundaries and
    /// with two inputs summed into one output.
    #[test]
    fn matches_direct_convolution() {
        let b = 64;
        let mut seed = 7u32;
        let mut rnd = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed as f64 / 4294967296.0 - 0.5) as f32
        };
        let x0: Vec<f32> = (0..b * 10).map(|_| rnd()).collect();
        let x1: Vec<f32> = (0..b * 10).map(|_| rnd()).collect();
        let h0: Vec<f32> = (0..300).map(|_| rnd()).collect();
        let h1: Vec<f32> = (0..90).map(|_| rnd()).collect();
        let mut conv = Partitioned::new(Arc::new(Filters::new(b, &[vec![h0.clone()], vec![h1.clone()]])), 1);
        let mut got = Vec::new();
        let mut out = vec![vec![0.0f32; b]];
        for k in 0..10 {
            conv.process(&[&x0[k * b..(k + 1) * b], &x1[k * b..(k + 1) * b]], &mut out);
            got.extend_from_slice(&out[0]);
        }
        for n in 0..got.len() {
            let mut want = 0.0f64;
            for (j, &h) in h0.iter().enumerate() {
                if n >= j {
                    want += h as f64 * x0[n - j] as f64;
                }
            }
            for (j, &h) in h1.iter().enumerate() {
                if n >= j {
                    want += h as f64 * x1[n - j] as f64;
                }
            }
            assert!((got[n] as f64 - want).abs() < 1e-4, "sample {n}: {} vs {want}", got[n]);
        }
    }
}
