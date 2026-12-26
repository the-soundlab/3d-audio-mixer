//! Head tracking: receives the head orientation from OpenTrack ("UDP over
//! network" output: 6 little-endian doubles x, y, z, yaw, pitch, roll per
//! packet, default port 4242). Only on this computer (127.0.0.1): a tracker
//! on a phone goes through OpenTrack, which forwards to here. Nothing is
//! sent anywhere.
//!
//! Or with a webcam, without OpenTrack (`Webcam`, the facetrack crate): one
//! thread takes the camera's pictures and keeps only the newest, a second
//! one finds the face in it and writes the head's turn into the same
//! `HeadPose`. The pictures stay in memory.

use engine::virtualize::HeadPose;
use facetrack::{Camera, FaceTracker, Gray, Networks};
use std::net::UdpSocket;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

pub const DEFAULT_PORT: u16 = 4242;

pub struct Tracker {
    pub port: u16,
    /// A packet has arrived (the pose may also come from the webcam).
    pub received: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl Tracker {
    /// Listens on 127.0.0.1:`port` and writes into `pose`. `invert`: yaw
    /// the other way round (some trackers count turning left as positive).
    pub fn start(port: u16, invert: Arc<AtomicBool>, pose: Arc<HeadPose>) -> Result<Tracker, String> {
        let socket = UdpSocket::bind(("127.0.0.1", port)).map_err(|e| e.to_string())?;
        socket.set_read_timeout(Some(Duration::from_millis(200))).map_err(|e| e.to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let received = Arc::new(AtomicBool::new(false));
        let (p, s, r) = (pose, stop.clone(), received.clone());
        std::thread::spawn(move || {
            let mut buf = [0u8; 256];
            while !s.load(Ordering::Relaxed) {
                let Ok(n) = socket.recv(&mut buf) else { continue };
                if let Some((yaw, pitch, roll)) = parse_opentrack(&buf[..n]) {
                    let sign = if invert.load(Ordering::Relaxed) { -1.0 } else { 1.0 };
                    p.set(yaw * sign, pitch, roll * sign);
                    r.store(true, Ordering::Relaxed);
                }
            }
        });
        Ok(Tracker { port, received, stop })
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Where the webcam's pictures come from.
#[derive(Clone, Debug, PartialEq)]
pub enum WebcamSource {
    /// A camera (its symbolic link from `facetrack::cameras`).
    Camera(String),
    /// A video file, played in a loop at 30 pictures per second (tests:
    /// MIXER3D_WEBCAM_TEST, the real camera is never touched).
    File(PathBuf),
}

/// What the webcam is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebcamState {
    Starting = 0,
    Face = 1,
    NoFace = 2,
    Error = 3,
}

/// The cameras to offer as (name, source); with MIXER3D_WEBCAM_TEST=<video
/// file> only that file (the cameras are then not even listed).
pub fn webcam_sources() -> Result<Vec<(String, WebcamSource)>, String> {
    if let Some(file) = std::env::var_os("MIXER3D_WEBCAM_TEST") {
        let path = PathBuf::from(file);
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        return Ok(vec![(format!("Test: {name}"), WebcamSource::File(path))]);
    }
    // (on a thread of its own: Media Foundation wants COM in the
    // multithreaded apartment, the UI thread has its own)
    let list = std::thread::spawn(facetrack::cameras).join().map_err(|_| "camera list failed".to_string())??;
    Ok(list.into_iter().map(|c| (c.name, WebcamSource::Camera(c.id))).collect())
}

pub struct Webcam {
    pub source: WebcamSource,
    state: Arc<AtomicU8>,
    error: Arc<Mutex<String>>,
    stop: Arc<AtomicBool>,
}

/// Pause between the pictures of a test video (30 per second).
const FILE_FRAME: Duration = Duration::from_millis(33);

impl Webcam {
    /// Switches the camera on; the head's turn goes into `pose` (yaw and
    /// roll the other way round with `invert`).
    pub fn start(source: WebcamSource, pose: Arc<HeadPose>, invert: Arc<AtomicBool>) -> Webcam {
        let state = Arc::new(AtomicU8::new(WebcamState::Starting as u8));
        let error = Arc::new(Mutex::new(String::new()));
        let stop = Arc::new(AtomicBool::new(false));
        // the newest picture (None once the camera thread has ended) and
        // whether it is new
        let latest: Arc<(Mutex<(Option<Gray>, bool)>, Condvar)> = Arc::new((Mutex::new((None, true)), Condvar::new()));
        let fail = {
            let (state, error) = (state.clone(), error.clone());
            move |e: String| {
                let mut text = error.lock().unwrap();
                if text.is_empty() {
                    *text = e;
                }
                state.store(WebcamState::Error as u8, Ordering::Relaxed);
            }
        };
        {
            let (source, stop, latest, fail) = (source.clone(), stop.clone(), latest.clone(), fail.clone());
            std::thread::spawn(move || {
                crate::lower_thread_priority();
                let open = || match &source {
                    WebcamSource::Camera(id) => Camera::open(id),
                    WebcamSource::File(path) => Camera::open_file(path),
                };
                let file = matches!(source, WebcamSource::File(_));
                let mut cam = match open() {
                    Ok(c) => Some(c),
                    Err(e) => {
                        fail(e);
                        None
                    }
                };
                while let Some(c) = cam.as_mut() {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    match c.frame() {
                        Ok(Some(img)) => {
                            let (lock, wake) = &*latest;
                            *lock.lock().unwrap() = (Some(img), true);
                            wake.notify_one();
                            if file {
                                std::thread::sleep(FILE_FRAME);
                            }
                        }
                        Ok(None) if file => {
                            cam = None;
                            match open() {
                                Ok(c) => cam = Some(c),
                                Err(e) => fail(e),
                            }
                        }
                        Ok(None) => {
                            fail("camera stopped".into());
                            break;
                        }
                        Err(e) => {
                            fail(e);
                            break;
                        }
                    }
                }
                // (the camera switches off here)
                drop(cam);
                let (lock, wake) = &*latest;
                *lock.lock().unwrap() = (None, false);
                wake.notify_one();
            });
        }
        {
            let (state, stop) = (state.clone(), stop.clone());
            std::thread::spawn(move || {
                crate::lower_thread_priority();
                // (a head that keeps still gives no jitter at all)
                let mut still = facetrack::StillZone::default();
                let mut tracker = match Networks::load() {
                    Ok(n) => FaceTracker::new(n),
                    Err(e) => {
                        fail(e);
                        stop.store(true, Ordering::Relaxed);
                        return;
                    }
                };
                loop {
                    let img = {
                        let (lock, wake) = &*latest;
                        let mut slot = lock.lock().unwrap();
                        loop {
                            if stop.load(Ordering::Relaxed) {
                                return;
                            }
                            match &mut *slot {
                                (None, false) => return,
                                (Some(img), fresh @ true) => {
                                    *fresh = false;
                                    break img.clone();
                                }
                                _ => slot = wake.wait_timeout(slot, Duration::from_millis(200)).unwrap().0,
                            }
                        }
                    };
                    match tracker.track(&img) {
                        Ok(Some(r)) => {
                            let a = still.apply(r.angles, facetrack::STILL_ZONE_DEG);
                            let sign = if invert.load(Ordering::Relaxed) { -1.0 } else { 1.0 };
                            pose.set(a.yaw * sign, a.pitch, a.roll * sign);
                            let _ = state.compare_exchange(WebcamState::Starting as u8, 1, Ordering::Relaxed, Ordering::Relaxed);
                            let _ = state.compare_exchange(WebcamState::NoFace as u8, 1, Ordering::Relaxed, Ordering::Relaxed);
                        }
                        Ok(None) => {
                            let _ = state.compare_exchange(WebcamState::Starting as u8, 2, Ordering::Relaxed, Ordering::Relaxed);
                            let _ = state.compare_exchange(WebcamState::Face as u8, 2, Ordering::Relaxed, Ordering::Relaxed);
                        }
                        Err(e) => {
                            fail(e);
                            stop.store(true, Ordering::Relaxed);
                            return;
                        }
                    }
                }
            });
        }
        Webcam { source, state, error, stop }
    }

    pub fn state(&self) -> WebcamState {
        match self.state.load(Ordering::Relaxed) {
            1 => WebcamState::Face,
            2 => WebcamState::NoFace,
            3 => WebcamState::Error,
            _ => WebcamState::Starting,
        }
    }

    pub fn error(&self) -> String {
        self.error.lock().unwrap().clone()
    }
}

impl Drop for Webcam {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Yaw, pitch, roll (deg) of an OpenTrack UDP packet; None for anything else.
pub fn parse_opentrack(packet: &[u8]) -> Option<(f64, f64, f64)> {
    if packet.len() != 48 {
        return None;
    }
    let v = |i: usize| f64::from_le_bytes(packet[i * 8..i * 8 + 8].try_into().unwrap());
    let (yaw, pitch, roll) = (v(3), v(4), v(5));
    [yaw, pitch, roll].iter().all(|x| x.is_finite() && x.abs() <= 360.0).then_some((yaw, pitch, roll))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_opentrack_packets() {
        let mut p = Vec::new();
        for v in [1.0f64, 2.0, 3.0, 30.0, -10.0, 5.0] {
            p.extend_from_slice(&v.to_le_bytes());
        }
        assert_eq!(parse_opentrack(&p), Some((30.0, -10.0, 5.0)));
        assert_eq!(parse_opentrack(&p[..40]), None);
        let mut bad = p.clone();
        bad[24..32].copy_from_slice(&f64::NAN.to_le_bytes());
        assert_eq!(parse_opentrack(&bad), None);
    }

    /// A packet sent to the port arrives as head orientation.
    #[test]
    fn receives_over_udp() {
        let port = 47_000 + (std::process::id() % 1000) as u16;
        let pose = HeadPose::new();
        let tracker = Tracker::start(port, Arc::new(AtomicBool::new(false)), pose.clone()).expect("bind");
        let sender = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let mut p = Vec::new();
        for v in [0.0f64, 0.0, 0.0, 45.0, 0.0, 0.0] {
            p.extend_from_slice(&v.to_le_bytes());
        }
        for _ in 0..20 {
            sender.send_to(&p, ("127.0.0.1", port)).unwrap();
            std::thread::sleep(Duration::from_millis(20));
            if pose.active.load(Ordering::Relaxed) {
                break;
            }
        }
        assert!(pose.active.load(Ordering::Relaxed) && tracker.received.load(Ordering::Relaxed));
        assert!((pose.get().0 - 45.0).abs() < 1e-9);
        pose.recentre();
        assert!(pose.get().0.abs() < 1e-9);
    }

    /// The webcam with a video instead of a camera (AFLW faces, see the
    /// facetrack crate; MIXER3D_AFLW_DIR): the head's turn arrives, the
    /// inverted direction too, and stopping ends the threads.
    #[test]
    fn webcam_from_a_video() {
        let Some(dir) = std::env::var_os("MIXER3D_AFLW_DIR").map(PathBuf::from) else { return };
        let read = |n: &str| Gray::from_pgm(&std::fs::read(dir.join(n)).unwrap()).unwrap();
        // 006: turned to the right; 640 x 480 like a camera picture
        let face = read("006.pgm");
        let (w, h) = (640usize, 480usize);
        let mut px = vec![90u8; w * h];
        let (ox, oy) = ((w - face.width) / 2, (h - face.height) / 2);
        for y in 0..face.height {
            px[(oy + y) * w + ox..(oy + y) * w + ox + face.width].copy_from_slice(&face.pixels[y * face.width..(y + 1) * face.width]);
        }
        let frames = vec![Gray::new(w, h, px); 15];
        let video = std::env::temp_dir().join(format!("mixer3d-webcam-test-{}.mp4", std::process::id()));
        facetrack::camera::write_test_video(&video, &frames, 30).unwrap();
        for invert in [false, true] {
            let pose = HeadPose::new();
            let cam = Webcam::start(WebcamSource::File(video.clone()), pose.clone(), Arc::new(AtomicBool::new(invert)));
            let t = std::time::Instant::now();
            while cam.state() != WebcamState::Face && t.elapsed() < Duration::from_secs(20) {
                assert_ne!(cam.state(), WebcamState::Error, "{}", cam.error());
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(cam.state(), WebcamState::Face);
            // more than one picture (the video goes round)
            let first = pose.packets.load(Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(1500));
            let (yaw, _, _) = pose.get();
            assert!(pose.packets.load(Ordering::Relaxed) > first + 5);
            assert!(if invert { yaw < -25.0 } else { yaw > 25.0 }, "invert {invert}: yaw {yaw}");
            drop(cam);
            std::thread::sleep(Duration::from_millis(400));
            let stopped = pose.packets.load(Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(400));
            assert_eq!(pose.packets.load(Ordering::Relaxed), stopped, "still running");
        }
        let _ = std::fs::remove_file(&video);
        // a missing file is an error, not a hang
        let cam = Webcam::start(WebcamSource::File(dir.join("missing.mp4")), HeadPose::new(), Arc::new(AtomicBool::new(false)));
        let t = std::time::Instant::now();
        while cam.state() != WebcamState::Error && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(cam.state(), WebcamState::Error);
        assert!(!cam.error().is_empty());
    }
}
