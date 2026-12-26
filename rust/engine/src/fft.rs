//! Unscaled complex FFT (forward e^-i, inverse e^+i, no 1/n scaling).

use rustfft::num_complex::{Complex32, Complex64};
use rustfft::{Fft, FftPlanner};
use std::cell::RefCell;
use std::sync::Arc;

pub type C64 = Complex64;
pub type C32 = Complex32;

thread_local! {
    static PLANNER: RefCell<FftPlanner<f64>> = RefCell::new(FftPlanner::new());
    static PLANNER32: RefCell<FftPlanner<f32>> = RefCell::new(FftPlanner::new());
}

pub fn plan(n: usize, inverse: bool) -> Arc<dyn Fft<f64>> {
    PLANNER.with(|p| {
        let mut p = p.borrow_mut();
        if inverse { p.plan_fft_inverse(n) } else { p.plan_fft_forward(n) }
    })
}

/// Single precision.
pub fn plan32(n: usize, inverse: bool) -> Arc<dyn Fft<f32>> {
    PLANNER32.with(|p| {
        let mut p = p.borrow_mut();
        if inverse { p.plan_fft_inverse(n) } else { p.plan_fft_forward(n) }
    })
}

pub fn fft(buf: &mut [C64], inverse: bool) {
    plan(buf.len(), inverse).process(buf);
}
