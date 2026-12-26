//! Diagnostics: the pose network's own uncertainty and the localizer's score
//! on faces and on pictures without a face (gray, noise, a face cut off).
//!
//!     probe_uncertainty <folder with the AFLW .pgm files>

use facetrack::{Gray, Networks, Rect};

fn stds(f: &facetrack::tracker::Face) -> (f64, f64) {
    // rotation: sqrt of the diagonal of L Lᵀ, degrees (largest axis)
    let l = f.rotation_tril;
    let mut worst = 0.0f64;
    for i in 0..3 {
        let v: f64 = (0..=i).map(|k| l[i][k] * l[i][k]).sum();
        worst = worst.max(v.sqrt().to_degrees());
    }
    let p = f.position_scales;
    (worst, p.iter().map(|v| v.abs() as f64).fold(0.0, f64::max))
}

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("folder"));
    let nets = Networks::load().unwrap();
    let canvas = |img: &Gray| {
        let (w, h) = (640usize, 480usize);
        let mut px = vec![90u8; w * h];
        let (ox, oy) = ((w - img.width) / 2, (h - img.height) / 2);
        for y in 0..img.height {
            px[(oy + y) * w + ox..(oy + y) * w + ox + img.width].copy_from_slice(&img.pixels[y * img.width..(y + 1) * img.width]);
        }
        Gray::new(w, h, px)
    };
    let whole = Rect { x: 80.0, y: 0.0, w: 480.0, h: 480.0 };
    let mut rois = Vec::new();
    println!("picture        loc.score  rot.std°  pos.scale");
    for i in 0..16 {
        let name = format!("{i:03}.pgm");
        let Ok(data) = std::fs::read(dir.join(&name)) else { continue };
        let img = canvas(&Gray::from_pgm(&data).unwrap());
        let (score, rect) = nets.localize(&img, whole).unwrap();
        let face = nets.pose(&img, rect).unwrap().unwrap();
        // and once more on its own box (as when tracking)
        let again = nets.pose(&img, face.bbox).unwrap().unwrap();
        let (r, p) = stds(&again);
        println!("{name}        {score:.2}      {r:6.1}    {p:.3}");
        rois.push(face.bbox);
    }
    let gray = Gray::new(640, 480, vec![90u8; 640 * 480]);
    let mut seed = 1u32;
    let noise = Gray::new(
        640,
        480,
        (0..640 * 480)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect(),
    );
    // a smooth gradient (like a wall with light from one side)
    let wall = Gray::new(640, 480, (0..640 * 480).map(|i| (60 + (i % 640) * 120 / 640) as u8).collect());
    for (what, img) in [("gray", &gray), ("noise", &noise), ("wall", &wall)] {
        let (score, _) = nets.localize(img, whole).unwrap();
        let mut worst_r = f64::MAX;
        let mut worst_p = f64::MAX;
        for roi in &rois {
            let f = nets.pose(img, *roi).unwrap().unwrap();
            let f2 = nets.pose(img, f.bbox).unwrap().unwrap();
            let (r, p) = stds(&f2);
            worst_r = worst_r.min(r);
            worst_p = worst_p.min(p);
        }
        println!("{what:<14} {score:.2}      {worst_r:6.1}    {worst_p:.3}   (smallest over the face boxes)");
    }
}
