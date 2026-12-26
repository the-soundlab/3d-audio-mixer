//! The two networks of OpenTrack's neuralnet tracker and its tracking loop
//! (model_adapters.cpp, ftnoir_tracker_neuralnet.cpp): the localizer finds
//! the face in the whole picture, the pose network then follows it in a
//! square crop and gives orientation, position, size and its own
//! uncertainty. The localizer only runs again when the face got lost or
//! moved away from where the localizer last saw it.

use crate::geometry::{self, Angles, Camera, Quat};
use crate::image::{Gray, Rect};
use std::sync::Arc;
use tract_onnx::prelude::*;

static LOCALIZER_ONNX: &[u8] = include_bytes!("../models/head-localizer.onnx");
static POSE_ONNX: &[u8] = include_bytes!("../models/head-pose-0.5-small.onnx");

const LOCALIZER_W: usize = 288;
const LOCALIZER_H: usize = 224;
/// The localizer's score above which a face counts as found.
const FACE_SCORE: f32 = 0.5;
/// Below this overlap of the tracked face with the localizer's last box the
/// localizer runs again.
const RELOCALIZE_IOU: f32 = 0.25;
/// The pose network has no "face or not" output, but its own uncertainty
/// tells: on the 16 AFLW test faces the largest rotation standard deviation
/// was 2.9-8.9° and the position scale 0.024-0.058; on a gray picture, noise
/// and a smooth wall at least 39° and 0.25. Above both limits the face
/// counts as lost (OpenTrack would go on following the empty crop).
const LOST_ROTATION_STD_DEG: f64 = 18.0;
const LOST_POSITION_SCALE: f32 = 0.12;
/// OpenTrack's deadzone filter settings (size in standard deviations).
const DEADZONE_SIZE: f64 = 1.0;
const DEADZONE_HARDNESS: f64 = 1.5;

type Plan = Arc<TypedRunnableModel>;

fn load(bytes: &[u8]) -> TractResult<(Plan, Vec<String>, Vec<usize>)> {
    let model = tract_onnx::onnx().model_for_read(&mut std::io::Cursor::new(bytes))?;
    let names = model.output_outlets()?.iter().map(|o| model.outlet_label(*o).unwrap_or("").to_string()).collect();
    let typed = model.into_typed()?;
    let shape = typed
        .outlet_fact(typed.input_outlets()?[0])?
        .shape
        .as_concrete()
        .map(|s| s.to_vec())
        .ok_or_else(|| anyhow::anyhow!("input shape not fixed"))?;
    Ok((typed.into_optimized()?.into_runnable()?, names, shape))
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

fn first(out: &TVec<TValue>, i: usize) -> TractResult<Vec<f32>> {
    Ok(out[i].try_as_plain_ram()?.as_slice::<f32>()?.to_vec())
}

impl Face {
    /// The largest standard deviation of the rotation, degrees.
    pub fn rotation_std_deg(&self) -> f64 {
        let l = self.rotation_tril;
        (0..3).map(|i| (0..=i).map(|k| l[i][k] * l[i][k]).sum::<f64>().sqrt().to_degrees()).fold(0.0, f64::max)
    }

    /// The largest position uncertainty (relative to half the crop).
    pub fn position_scale(&self) -> f32 {
        self.position_scales.iter().map(|v| v.abs()).fold(0.0, f32::max)
    }

    /// Is there a face in the crop at all (see LOST_ROTATION_STD_DEG)?
    pub fn is_face(&self) -> bool {
        !(self.rotation_std_deg() > LOST_ROTATION_STD_DEG && self.position_scale() > LOST_POSITION_SCALE)
    }
}

/// What the pose network says about one face (picture coordinates).
#[derive(Clone, Debug)]
pub struct Face {
    /// Orientation in the picture frame (x right, y down, z into the picture).
    pub rotation: Quat,
    /// Lower-triangular factor of the rotation uncertainty (radians).
    pub rotation_tril: [[f64; 3]; 3],
    /// Uncertainty of centre x, y and size, relative to half the crop.
    pub position_scales: [f32; 3],
    pub centre: (f32, f32),
    /// About half the head's height, pixels.
    pub size: f32,
    /// The face's box, used to crop the next picture.
    pub bbox: Rect,
}

pub struct Networks {
    localizer: Plan,
    pose: Plan,
    pose_size: (usize, usize),
    /// Output index of pos_size, quat, box, rotaxis_scales_tril, pos_size_scales.
    pose_outputs: [usize; 5],
}

impl Networks {
    /// Loads the built-in models (about a quarter of a second).
    pub fn load() -> Result<Networks, String> {
        let inner = || -> TractResult<Networks> {
            let (localizer, _, lshape) = load(LOCALIZER_ONNX)?;
            anyhow::ensure!(lshape == [1, 1, LOCALIZER_H, LOCALIZER_W], "localizer input {lshape:?}");
            let (pose, names, pshape) = load(POSE_ONNX)?;
            anyhow::ensure!(pshape.len() == 4 && pshape[0] == 1 && pshape[1] == 1, "pose input {pshape:?}");
            let find = |n: &str| names.iter().position(|x| x == n).ok_or_else(|| anyhow::anyhow!("pose output {n} missing"));
            let pose_outputs =
                [find("pos_size")?, find("quat")?, find("box")?, find("rotaxis_scales_tril")?, find("pos_size_scales")?];
            Ok(Networks { localizer, pose, pose_size: (pshape[3], pshape[2]), pose_outputs })
        };
        inner().map_err(|e| format!("{e:#}"))
    }

    /// The localizer on `region` of the picture: (score 0..1, face box).
    pub fn localize(&self, img: &Gray, region: Rect) -> TractResult<(f32, Rect)> {
        let px = img.resample(region, LOCALIZER_W, LOCALIZER_H);
        // (OpenCV resizes into 8 bit, then scales to -0.5..0.5)
        let data: Vec<f32> = px.iter().map(|v| v.round().clamp(0.0, 255.0) / 255.0 - 0.5).collect();
        let input = Tensor::from_shape(&[1, 1, LOCALIZER_H, LOCALIZER_W], &data)?;
        let out = self.localizer.run(tvec!(input.into()))?;
        let o = first(&out, 0)?;
        anyhow::ensure!(o.len() >= 5, "localizer output {}", o.len());
        let un = |v: f32, offset: f32, len: f32| offset + 0.5 * (v + 1.0) * len;
        let (x0, y0) = (un(o[1], region.x, region.w), un(o[2], region.y, region.h));
        let (x1, y1) = (un(o[3], region.x, region.w), un(o[4], region.y, region.h));
        Ok((sigmoid(o[0]), Rect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }))
    }

    /// The pose network on the square around `roi`.
    pub fn pose(&self, img: &Gray, roi: Rect) -> TractResult<Option<Face>> {
        let patch = roi.w.max(roi.h).round();
        if patch < 2.0 {
            return Ok(None);
        }
        let (cx, cy) = roi.centre();
        let (cx, cy) = (cx.clamp(0.0, img.width as f32), cy.clamp(0.0, img.height as f32));
        let (pw, ph) = self.pose_size;
        let px = img.resample(Rect { x: cx - 0.5 * patch, y: cy - 0.5 * patch, w: patch, h: patch }, pw, ph);
        let px: Vec<f32> = px.iter().map(|v| v.round().clamp(0.0, 255.0)).collect();
        // brightness: the 90 % quantile scaled to about 0.5 (normalize_brightness)
        let mut hist = [0usize; 256];
        for v in &px {
            hist[*v as usize] += 1;
        }
        let quantile = (px.len() as f32 * 0.9) as usize;
        let mut acc = 0;
        let mut level = 0usize;
        for (i, n) in hist.iter().enumerate() {
            acc += n;
            if acc > quantile {
                level = i;
                break;
            }
        }
        let alpha = if level < 127 { 0.9 * 0.5 / level.max(5) as f32 } else { 1.0 / 255.0 };
        let data: Vec<f32> = px.iter().map(|v| v * alpha - 0.5).collect();
        let input = Tensor::from_shape(&[1, 1, ph, pw], &data)?;
        let out = self.pose.run(tvec!(input.into()))?;
        let [i_pos, i_quat, i_box, i_tril, i_scales] = self.pose_outputs;
        let (pos, q, b, tril) = (first(&out, i_pos)?, first(&out, i_quat)?, first(&out, i_box)?, first(&out, i_tril)?);
        let scales = first(&out, i_scales)?;
        anyhow::ensure!(pos.len() >= 3 && q.len() >= 4 && b.len() >= 4 && tril.len() >= 9 && scales.len() >= 3, "pose outputs");
        let half = 0.5 * patch;
        let rotation = Quat { w: q[3] as f64, x: q[0] as f64, y: q[1] as f64, z: q[2] as f64 }.normalized();
        let t = |r: usize, c: usize| tril[r * 3 + c] as f64;
        Ok(Some(Face {
            rotation,
            rotation_tril: [[t(0, 0), 0.0, 0.0], [t(1, 0), t(1, 1), 0.0], [t(2, 0), t(2, 1), t(2, 2)]],
            position_scales: [scales[0], scales[1], scales[2]],
            centre: (cx + half * pos[0], cy + half * pos[1]),
            size: half * pos[2],
            bbox: Rect { x: cx + half * b[0], y: cy + half * b[1], w: half * (b[2] - b[0]), h: half * (b[3] - b[1]) },
        }))
    }
}

/// Follows a face from picture to picture.
pub struct FaceTracker {
    nets: Networks,
    pub camera: Camera,
    roi: Option<Rect>,
    localizer_roi: Option<Rect>,
    last: Option<Quat>,
}

/// The result for one picture.
#[derive(Clone, Debug)]
pub struct Tracked {
    pub angles: Angles,
    pub face: Face,
}

impl FaceTracker {
    pub fn new(nets: Networks) -> FaceTracker {
        FaceTracker { nets, camera: Camera { diagonal_fov_deg: 56.0 }, roi: None, localizer_roi: None, last: None }
    }

    pub fn networks(&self) -> &Networks {
        &self.nets
    }

    /// Forgets the face (the next picture searches it again).
    pub fn reset(&mut self) {
        self.roi = None;
        self.localizer_roi = None;
        self.last = None;
    }

    /// The middle of the picture at 4:3 (OpenTrack crops other shapes; the
    /// field of view refers to it).
    pub fn region(img: &Gray) -> Rect {
        let (w, h) = (img.width as f32, img.height as f32);
        if w * 3.0 > h * 4.0 {
            let cw = (h * 4.0 / 3.0).round();
            Rect { x: ((w - cw) / 2.0).floor(), y: 0.0, w: cw, h }
        } else {
            let ch = (w * 3.0 / 4.0).round();
            Rect { x: 0.0, y: ((h - ch) / 2.0).floor(), w, h: ch }
        }
    }

    /// One picture: the head's angles, or None if no face is seen.
    pub fn track(&mut self, img: &Gray) -> Result<Option<Tracked>, String> {
        self.track_inner(img).map_err(|e| format!("{e:#}"))
    }

    fn track_inner(&mut self, img: &Gray) -> TractResult<Option<Tracked>> {
        let region = Self::region(img);
        let relocalize = match (self.localizer_roi, self.roi) {
            (Some(l), Some(r)) => l.iou(&r) < RELOCALIZE_IOU,
            _ => true,
        };
        if relocalize {
            let (mut score, rect) = self.nets.localize(img, region)?;
            // (OpenTrack: 16 pixels in a picture about 320 wide)
            let tiny = 16.0 * region.w / 320.0;
            if rect.w < tiny && rect.h < tiny {
                score = 0.0;
            }
            if score > FACE_SCORE {
                if !self.roi.is_some_and(|r| rect.iou(&r) >= RELOCALIZE_IOU) {
                    // lost or new: take the localizer's box
                    self.roi = Some(rect);
                }
                self.localizer_roi = Some(rect);
            } else if self.roi.is_some() {
                // unsure: keep following with the pose network
                self.localizer_roi = None;
            } else {
                self.localizer_roi = None;
                return Ok(None);
            }
        }
        let Some(roi) = self.roi else { return Ok(None) };
        let face = match self.nets.pose(img, roi)? {
            Some(f) if f.is_face() => f,
            _ => {
                // lost: the localizer searches again in the next picture
                self.roi = None;
                self.localizer_roi = None;
                return Ok(None);
            }
        };
        self.roi = Some(face.bbox);
        let world = self.camera.to_world(
            face.rotation,
            ((face.centre.0 - region.x) as f64, (face.centre.1 - region.y) as f64),
            face.size as f64,
            region.w as f64,
            region.h as f64,
        );
        let filtered = match self.last {
            Some(prev) => geometry::deadzone(prev, world, face.rotation_tril, DEADZONE_SIZE, DEADZONE_HARDNESS),
            None => world,
        };
        self.last = Some(filtered);
        Ok(Some(Tracked { angles: geometry::angles(filtered), face }))
    }
}
