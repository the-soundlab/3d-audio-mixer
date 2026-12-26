//! Head tracking with a webcam, inside the 3D Audio Mixer: OpenTrack's
//! neuralnet tracker models (built in, run with tract) on grayscale pictures
//! from Media Foundation. Everything stays on this computer, in memory.
//!
//! The models' training data allows non-commercial use only; see
//! `models/LICENSE.txt` (shipped as `webcam-models-LICENSE.txt`).

pub mod camera;
pub mod geometry;
pub mod image;
pub mod tracker;

pub use camera::{cameras, Camera, CameraInfo};
pub use geometry::{Angles, StillZone, STILL_ZONE_DEG};
pub use image::{Gray, Rect};
pub use tracker::{FaceTracker, Networks, Tracked};

#[cfg(test)]
mod tests {
    //! With real faces: the 16 AFLW2000 test pictures of OpenTrack's
    //! training code (`aflw2kmini.h5` unpacked to PGM files + labels.json:
    //! quats x, y, z, w in the picture frame, rois x0, y0, x1, y1). Set
    //! MIXER3D_AFLW_DIR to that folder; without it these tests do nothing.
    use super::geometry::Quat;
    use super::*;
    use std::path::PathBuf;

    struct Sample {
        name: String,
        img: Gray,
        quat: Quat,
        roi: Rect,
    }

    fn samples() -> Option<Vec<Sample>> {
        let dir = PathBuf::from(std::env::var_os("MIXER3D_AFLW_DIR")?);
        let labels = std::fs::read_to_string(dir.join("labels.json")).ok()?;
        // (a tiny reader for this one file: numbers after the keys)
        let mut out = Vec::new();
        for entry in labels.split("\"file\"").skip(1) {
            let name = entry.split('"').nth(1)?.to_string();
            let numbers = |key: &str| -> Option<Vec<f64>> {
                let part = entry.split(&format!("\"{key}\"")).nth(1)?;
                let list = part.split('[').nth(1)?.split(']').next()?;
                list.split(',').map(|v| v.trim().parse().ok()).collect()
            };
            let q = numbers("quats")?;
            let r = numbers("rois")?;
            let img = Gray::from_pgm(&std::fs::read(dir.join(&name)).ok()?)?;
            out.push(Sample {
                name,
                img,
                quat: Quat { w: q[3], x: q[0], y: q[1], z: q[2] }.normalized(),
                roi: Rect { x: r[0] as f32, y: r[1] as f32, w: (r[2] - r[0]) as f32, h: (r[3] - r[1]) as f32 },
            });
        }
        Some(out)
    }

    /// The picture in the middle of a 640 × 480 "camera picture" (the
    /// tracker looks at the middle 4:3 of what it gets).
    fn canvas(img: &Gray) -> Gray {
        let (w, h) = (640usize, 480usize);
        let mut px = vec![90u8; w * h];
        let (ox, oy) = ((w - img.width) / 2, (h - img.height) / 2);
        for y in 0..img.height {
            px[(oy + y) * w + ox..(oy + y) * w + ox + img.width].copy_from_slice(&img.pixels[y * img.width..(y + 1) * img.width]);
        }
        Gray::new(w, h, px)
    }

    fn whole(img: &Gray) -> Rect {
        Rect { x: 0.0, y: 0.0, w: img.width as f32, h: img.height as f32 }
    }

    /// The pose network as ported here meets the labels (the paper reports
    /// about 3-4° mean error per Euler angle on all of AFLW2000).
    #[test]
    fn pose_matches_the_labels() {
        let Some(samples) = samples() else { return };
        let nets = Networks::load().unwrap();
        let mut errors = Vec::new();
        let t = std::time::Instant::now();
        for s in &samples {
            let face = nets.pose(&s.img, s.roi).unwrap().expect("face");
            let e = face.rotation.angle_to(s.quat);
            println!("{} error {:.1}°", s.name, e);
            errors.push(e);
        }
        println!("pose network: {:.1} ms per picture", t.elapsed().as_secs_f64() * 1000.0 / samples.len() as f64);
        errors.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mean = errors.iter().sum::<f64>() / errors.len() as f64;
        let median = errors[errors.len() / 2];
        println!("angle error: mean {mean:.1}°, median {median:.1}°, worst {:.1}°", errors.last().unwrap());
        assert!(median < 8.0 && mean < 12.0, "mean {mean}, median {median}");
    }

    /// The localizer finds the faces.
    #[test]
    fn localizer_finds_the_faces() {
        let Some(samples) = samples() else { return };
        let nets = Networks::load().unwrap();
        let mut found = 0;
        for s in &samples {
            let (score, rect) = nets.localize(&s.img, whole(&s.img)).unwrap();
            let iou = rect.iou(&s.roi);
            println!("{} score {score:.2} iou {iou:.2}", s.name);
            if score > 0.5 && iou > 0.3 {
                found += 1;
            }
        }
        assert!(found * 10 >= samples.len() * 8, "{found} of {}", samples.len());
    }

    fn angles_of(nets: Networks, img: &Gray) -> Angles {
        let mut tracker = FaceTracker::new(nets);
        tracker.track(&canvas(img)).unwrap().expect("face").angles
    }

    /// Directions from real faces, as the program counts them (the camera
    /// picture is not mirrored: its right is the person's left).
    #[test]
    fn directions_of_real_faces() {
        let Some(samples) = samples() else { return };
        let get = |n: &str| &samples.iter().find(|s| s.name == n).unwrap().img;
        let a = |img: &Gray| angles_of(Networks::load().unwrap(), img);
        // 008: profile, nose to the picture's right = turned to her left
        let left = a(get("008.pgm"));
        let left_mirrored = a(&get("008.pgm").mirrored());
        // 006: nose to the picture's left = turned to the right
        let right = a(get("006.pgm"));
        // 001: nose up in the picture = looking up
        let up = a(get("001.pgm"));
        // 003: top of the head to the picture's left = tilted to the right
        let tilt = a(get("003.pgm"));
        let tilt_mirrored = a(&get("003.pgm").mirrored());
        println!("008 {left:?}\n008 mirrored {left_mirrored:?}\n006 {right:?}\n001 {up:?}\n003 {tilt:?}\n003 mirrored {tilt_mirrored:?}");
        assert!(left.yaw < -45.0, "{left:?}");
        assert!(left_mirrored.yaw > 45.0, "{left_mirrored:?}");
        assert!(right.yaw > 30.0, "{right:?}");
        assert!(up.pitch > 20.0, "{up:?}");
        assert!(tilt.roll > 15.0 && tilt_mirrored.roll < -15.0, "{tilt:?} {tilt_mirrored:?}");
        // mirroring keeps the pitch
        assert!((tilt.pitch - tilt_mirrored.pitch).abs() < 8.0, "{tilt:?} {tilt_mirrored:?}");
    }

    /// A picture without a face is "no face" at once (not the old face
    /// followed into an empty crop), and the face is found again.
    #[test]
    fn face_lost_and_found_again() {
        let Some(samples) = samples() else { return };
        let mut tracker = FaceTracker::new(Networks::load().unwrap());
        let face = canvas(&samples[6].img);
        let gray = Gray::new(640, 480, vec![90u8; 640 * 480]);
        let wall = Gray::new(640, 480, (0..640 * 480).map(|i| (60 + (i % 640) * 120 / 640) as u8).collect());
        let mut seen = Vec::new();
        for img in [&face, &face, &gray, &gray, &face, &face, &wall, &face] {
            seen.push(tracker.track(img).unwrap().is_some());
        }
        assert_eq!(seen, [true, true, false, false, true, true, false, true]);
        // every test face counts as a face on its own box
        let nets = Networks::load().unwrap();
        for s in &samples {
            let f = nets.pose(&s.img, s.roi).unwrap().unwrap();
            let again = nets.pose(&s.img, f.bbox).unwrap().unwrap();
            assert!(again.is_face(), "{}: {:.1}° {:.3}", s.name, again.rotation_std_deg(), again.position_scale());
        }
    }

    /// The whole way of a camera picture: the faces as an H.264 video (640 ×
    /// 480, each face 8 pictures long) read back through Media Foundation
    /// like a camera; the tracker gives the same angles as on the original
    /// pictures (up to what the deadzone filter holds back of a small
    /// change from the face before).
    #[test]
    fn video_through_media_foundation() {
        let Some(samples) = samples() else { return };
        let pictures: Vec<Gray> = samples.iter().map(|s| canvas(&s.img)).collect();
        let per_face = 8;
        let frames: Vec<Gray> = pictures.iter().flat_map(|p| std::iter::repeat_n(p.clone(), per_face)).collect();
        let path = std::env::temp_dir().join(format!("mixer3d-facetrack-test-{}.mp4", std::process::id()));
        camera::write_test_video(&path, &frames, 30).unwrap();
        let mut cam = Camera::open_file(&path).unwrap();
        assert_eq!((cam.width, cam.height), (640, 480));
        let mut tracker = FaceTracker::new(Networks::load().unwrap());
        let mut got = Vec::new();
        let t = std::time::Instant::now();
        while let Some(f) = cam.frame().unwrap() {
            assert_eq!((f.width, f.height), (640, 480));
            got.push(tracker.track(&f).unwrap().map(|r| r.angles));
        }
        let per_frame = t.elapsed().as_secs_f64() * 1000.0 / got.len().max(1) as f64;
        drop(cam);
        let _ = std::fs::remove_file(&path);
        println!("{} pictures read, {per_frame:.1} ms each (decoding + tracking)", got.len());
        assert!(got.len() >= frames.len() - 2, "{} of {}", got.len(), frames.len());
        let mut worst = 0.0f64;
        let mut tracked = 0;
        for (i, p) in pictures.iter().enumerate() {
            // the face's last picture in the video against the original
            let Some(Some(v)) = got.get((i + 1) * per_face - 1) else { continue };
            tracked += 1;
            let still = angles_of(Networks::load().unwrap(), &samples[i].img);
            let _ = p;
            let d = (v.yaw - still.yaw).abs().max((v.pitch - still.pitch).abs()).max((v.roll - still.roll).abs());
            println!("{} video {:+.0} {:+.0} {:+.0}  still {:+.0} {:+.0} {:+.0}", samples[i].name, v.yaw, v.pitch, v.roll, still.yaw, still.pitch, still.roll);
            worst = worst.max(d);
        }
        assert!(tracked * 10 >= pictures.len() * 8, "{tracked} of {}", pictures.len());
        assert!(worst < 9.0, "worst difference {worst}°");
    }
}
