//! Rotations: from the network's picture frame (x right, y down, z into the
//! picture) to the head's turn as the 3D Audio Mixer counts it, ported from
//! OpenTrack's neuralnet tracker (ftnoir_tracker_neuralnet.cpp,
//! deadzone_filter.cpp).

/// A unit quaternion w + xi + yj + zk.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quat {
    pub w: f64,
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Quat {
    pub const IDENTITY: Quat = Quat { w: 1.0, x: 0.0, y: 0.0, z: 0.0 };

    pub fn normalized(self) -> Quat {
        let n = (self.w * self.w + self.x * self.x + self.y * self.y + self.z * self.z).sqrt();
        if n > 0.0 && n.is_finite() {
            Quat { w: self.w / n, x: self.x / n, y: self.y / n, z: self.z / n }
        } else {
            Quat::IDENTITY
        }
    }

    pub fn conj(self) -> Quat {
        Quat { w: self.w, x: -self.x, y: -self.y, z: -self.z }
    }

    pub fn mul(self, o: Quat) -> Quat {
        Quat {
            w: self.w * o.w - self.x * o.x - self.y * o.y - self.z * o.z,
            x: self.w * o.x + self.x * o.w + self.y * o.z - self.z * o.y,
            y: self.w * o.y - self.x * o.z + self.y * o.w + self.z * o.x,
            z: self.w * o.z + self.x * o.y - self.y * o.x + self.z * o.w,
        }
    }

    /// From a rotation vector (axis × angle in radians).
    pub fn from_rotvec(v: [f64; 3]) -> Quat {
        let angle = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        if angle < 1e-12 {
            return Quat::IDENTITY;
        }
        let s = (0.5 * angle).sin() / angle;
        Quat { w: (0.5 * angle).cos(), x: v[0] * s, y: v[1] * s, z: v[2] * s }
    }

    /// The rotation vector (axis × angle, the shorter way round).
    pub fn rotvec(self) -> [f64; 3] {
        let q = if self.w < 0.0 { Quat { w: -self.w, x: -self.x, y: -self.y, z: -self.z } } else { self };
        let s = (q.x * q.x + q.y * q.y + q.z * q.z).sqrt();
        if s < 1e-12 {
            return [2.0 * q.x, 2.0 * q.y, 2.0 * q.z];
        }
        let angle = 2.0 * s.atan2(q.w);
        [q.x / s * angle, q.y / s * angle, q.z / s * angle]
    }

    /// Angle between two orientations, degrees.
    pub fn angle_to(self, o: Quat) -> f64 {
        let d = (self.w * o.w + self.x * o.x + self.y * o.y + self.z * o.z).abs().min(1.0);
        2.0 * d.acos().to_degrees()
    }

    /// Rotation matrix, columns = where the x, y, z axes go.
    pub fn matrix(self) -> [[f64; 3]; 3] {
        let Quat { w, x, y, z } = self;
        [
            [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - w * z), 2.0 * (x * z + w * y)],
            [2.0 * (x * y + w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - w * x)],
            [2.0 * (x * z - w * y), 2.0 * (y * z + w * x), 1.0 - 2.0 * (x * x + y * y)],
        ]
    }
}

/// Picture frame (x right, y down, z into the picture) to OpenTrack's world
/// frame (x towards the camera = the face's forward, y up, z to the
/// person's right); its own inverse.
pub fn image_to_world(q: Quat) -> Quat {
    Quat { w: q.w, x: -q.z, y: -q.y, z: -q.x }
}

/// The same axis change for a rotation vector.
fn image_to_world_vec(v: [f64; 3]) -> [f64; 3] {
    [-v[2], -v[1], -v[0]]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// The rotation turning direction `a` into direction `b`.
fn rotation_between(a: [f64; 3], b: [f64; 3]) -> Quat {
    let axis = cross(a, b);
    let dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let len = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
    let angle = len.atan2(dot);
    if !(len > 0.0) || !angle.is_finite() {
        return Quat::IDENTITY;
    }
    Quat::from_rotvec([axis[0] / len * angle, axis[1] / len * angle, axis[2] / len * angle])
}

/// The camera: diagonal field of view (OpenTrack's default 56°).
#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub diagonal_fov_deg: f64,
}

/// Head height OpenTrack assumes (mm; only the direction matters here).
const HEAD_SIZE_MM: f64 = 200.0;

impl Camera {
    /// The face's orientation in the world: `rotation` from the network
    /// (picture frame), face centre and size in a picture of `width` ×
    /// `height`. A face off the picture's centre is seen from the side; the
    /// correction turns that back (OpenTrack's compute_rotation_correction).
    pub fn to_world(&self, rotation: Quat, centre: (f64, f64), size: f64, width: f64, height: f64) -> Quat {
        let aspect = width / height;
        let diag = self.diagonal_fov_deg.to_radians();
        let fov_w = 2.0 * ((0.5 * diag).tan() / (1.0 + 1.0 / (aspect * aspect)).sqrt()).atan();
        let fov_h = 2.0 * ((0.5 * diag).tan() / (1.0 + aspect * aspect).sqrt()).atan();
        let (fw, fh) = (1.0 / (0.5 * fov_w).tan(), 1.0 / (0.5 * fov_h).tan());
        let head = 2.0 * size.max(1e-3);
        let xpos = -(fw * width * 0.5) / head * HEAD_SIZE_MM;
        let zpos = (centre.0 / width * 2.0 - 1.0) * xpos / fw;
        let ypos = (centre.1 / height * 2.0 - 1.0) * xpos / fh;
        let correction = rotation_between([-1.0, 0.0, 0.0], [xpos, ypos, zpos]);
        correction.mul(image_to_world(rotation)).normalized()
    }
}

/// The head's turn in degrees as the 3D Audio Mixer counts it: yaw to the
/// right, pitch up, roll to the right (OpenTrack's roll the other way round).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Angles {
    pub yaw: f64,
    pub pitch: f64,
    pub roll: f64,
}

pub fn angles(world: Quat) -> Angles {
    let m = world.matrix();
    let (mx, my, mz) = ([m[0][0], m[1][0], m[2][0]], [m[0][1], m[1][1], m[2][1]], [m[0][2], m[1][2], m[2][2]]);
    let yaw = mx[2].atan2(mx[0]);
    let pitch = -(-mx[1]).atan2((mx[2] * mx[2] + mx[0] * mx[0]).sqrt());
    let roll = (-mz[1]).atan2(my[1]);
    Angles { yaw: yaw.to_degrees(), pitch: pitch.to_degrees(), roll: roll.to_degrees() }
}

/// OpenTrack's deadzone filter, for the rotation: a change within the
/// network's own uncertainty is mostly held back (no jitter while the head is
/// still), a clear one goes through. `tril` = lower-triangular factor of the
/// rotation uncertainty (picture frame, radians), as the network gives it.
pub fn deadzone(previous: Quat, measured: Quat, tril: [[f64; 3]; 3], size: f64, hardness: f64) -> Quat {
    let offset = previous.conj().mul(measured).rotvec();
    // the uncertainty in the world frame is M L Lᵀ Mᵀ; the distance in
    // standard deviations |L⁻¹ M offset| (M is its own inverse)
    let y = image_to_world_vec(offset);
    let mut z = [0.0f64; 3];
    let mut ok = true;
    for i in 0..3 {
        let mut s = y[i];
        for (j, zj) in z.iter().enumerate().take(i) {
            s -= tril[i][j] * zj;
        }
        if tril[i][i].abs() < 1e-9 {
            ok = false;
            break;
        }
        z[i] = s / tril[i][i];
    }
    let attenuation = if ok {
        let d = (z[0] * z[0] + z[1] * z[1] + z[2] * z[2]).sqrt();
        1.0 / (1.0 + (-(d - size) * hardness).exp())
    } else {
        1.0
    };
    previous.mul(Quat::from_rotvec([offset[0] * attenuation, offset[1] * attenuation, offset[2] * attenuation])).normalized()
}

/// Size of the still zone (degrees). Even behind the deadzone filter the
/// angles of a head that keeps still wobble by some tenths of a degree, with
/// a noisy picture (a dim room) by more: examples/probe_still_head measured
/// a range of 0.2° (sensor noise sigma 3) up to 2.3° yaw / 3.3° pitch (sigma
/// 35). That was enough to make the live renderer's room flip between two
/// directions (user report: the music sounded doubled with the webcam).
pub const STILL_ZONE_DEG: f64 = 2.0;

/// Holds each angle completely still while it stays within `size` degrees
/// of the held value; a larger change is taken over in full at once (so a
/// turn arrives without lag and without a remaining offset).
#[derive(Clone, Copy, Debug, Default)]
pub struct StillZone {
    held: Option<Angles>,
}

impl StillZone {
    pub fn apply(&mut self, a: Angles, size: f64) -> Angles {
        let held = match self.held {
            None => a,
            Some(h) => {
                let yaw_moved = ((a.yaw - h.yaw + 180.0).rem_euclid(360.0) - 180.0).abs() > size;
                Angles {
                    yaw: if yaw_moved { a.yaw } else { h.yaw },
                    pitch: if (a.pitch - h.pitch).abs() > size { a.pitch } else { h.pitch },
                    roll: if (a.roll - h.roll).abs() > size { a.roll } else { h.roll },
                }
            }
        };
        self.held = Some(held);
        held
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn about(axis: [f64; 3], deg: f64) -> Quat {
        let r = deg.to_radians();
        Quat::from_rotvec([axis[0] * r, axis[1] * r, axis[2] * r])
    }

    #[test]
    fn rotvec_round_trip_and_matrix() {
        let q = about([0.0, 1.0, 0.0], 30.0).mul(about([1.0, 0.0, 0.0], -20.0));
        let back = Quat::from_rotvec(q.rotvec());
        assert!(q.angle_to(back) < 1e-9);
        // 90° about z takes x to y
        let m = about([0.0, 0.0, 1.0], 90.0).matrix();
        assert!((m[1][0] - 1.0).abs() < 1e-12 && m[0][0].abs() < 1e-12);
    }

    /// The world frame is x forward, y up, z right: turning right, looking
    /// up and tilting right give positive angles.
    #[test]
    fn angle_directions() {
        // yaw: forward (x) towards the right (z) = rotation about -y
        let a = angles(about([0.0, -1.0, 0.0], 30.0));
        assert!((a.yaw - 30.0).abs() < 1e-9 && a.pitch.abs() < 1e-9 && a.roll.abs() < 1e-9, "{a:?}");
        // pitch: forward towards up = about +z
        let a = angles(about([0.0, 0.0, 1.0], 20.0));
        assert!((a.pitch - 20.0).abs() < 1e-9 && a.yaw.abs() < 1e-9, "{a:?}");
        // roll: up towards the right = about +x
        let a = angles(about([1.0, 0.0, 0.0], 15.0));
        assert!((a.roll - 15.0).abs() < 1e-9 && a.yaw.abs() < 1e-9 && a.pitch.abs() < 1e-9, "{a:?}");
    }

    /// A face in the middle of the picture needs no correction; looking
    /// straight at the camera is straight ahead.
    #[test]
    fn centred_face_is_straight() {
        let cam = Camera { diagonal_fov_deg: 56.0 };
        let w = cam.to_world(Quat::IDENTITY, (320.0, 240.0), 100.0, 640.0, 480.0);
        let a = angles(w);
        assert!(a.yaw.abs() < 1e-6 && a.pitch.abs() < 1e-6 && a.roll.abs() < 1e-6, "{a:?}");
        // a face at the picture's right edge looking at the camera is turned
        // towards the camera: seen from the person, to the right (the
        // picture is not mirrored - its right is the person's left)
        let edge = angles(cam.to_world(Quat::IDENTITY, (620.0, 240.0), 100.0, 640.0, 480.0));
        assert!(edge.yaw > 10.0 && edge.yaw < 30.0, "{edge:?}");
    }

    #[test]
    fn deadzone_holds_small_and_passes_large_changes() {
        let tril = [[0.05, 0.0, 0.0], [0.0, 0.05, 0.0], [0.0, 0.0, 0.05]]; // about 3°
        let prev = Quat::IDENTITY;
        let small = deadzone(prev, about([0.0, 1.0, 0.0], 1.0), tril, 1.0, 1.5);
        assert!(prev.angle_to(small) < 0.5, "{}", prev.angle_to(small));
        let big_target = about([0.0, 1.0, 0.0], 30.0);
        let big = deadzone(prev, big_target, tril, 1.0, 1.5);
        assert!(big.angle_to(big_target) < 0.1, "{}", big.angle_to(big_target));
    }

    #[test]
    fn still_zone_holds_jitter_and_passes_turns() {
        let at = |yaw: f64, pitch: f64, roll: f64| Angles { yaw, pitch, roll };
        let mut z = StillZone::default();
        assert_eq!(z.apply(at(10.0, 0.0, 0.0), 2.0), at(10.0, 0.0, 0.0));
        // jitter within the zone: nothing moves
        for (y, p) in [(11.5, -1.0), (8.6, 1.9), (10.3, 0.4)] {
            assert_eq!(z.apply(at(y, p, 0.5), 2.0), at(10.0, 0.0, 0.0));
        }
        // a turn: taken over in full, only on its own axis
        assert_eq!(z.apply(at(25.0, 0.5, 0.0), 2.0), at(25.0, 0.0, 0.0));
        // across ±180°
        let mut z = StillZone::default();
        z.apply(at(179.5, 0.0, 0.0), 2.0);
        assert_eq!(z.apply(at(-179.0, 0.0, 0.0), 2.0).yaw, 179.5);
        assert_eq!(z.apply(at(-170.0, 0.0, 0.0), 2.0).yaw, -170.0);
    }
}
