//! Points and frames in double precision for the exact geometry, after
//! Caly.Rendering.Scene3D's `PrcVector` and `PrcBrepMath` (MIT).

use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};

use crate::prc::generated::{Transformation3D, Vector3D};

/// A point or a vector.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct P3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

pub const fn p3(x: f64, y: f64, z: f64) -> P3 {
    P3 { x, y, z }
}

impl P3 {
    pub const ZERO: P3 = p3(0.0, 0.0, 0.0);
    pub const X: P3 = p3(1.0, 0.0, 0.0);
    pub const Y: P3 = p3(0.0, 1.0, 0.0);
    pub const Z: P3 = p3(0.0, 0.0, 1.0);

    pub fn dot(self, o: P3) -> f64 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    pub fn cross(self, o: P3) -> P3 {
        p3(self.y * o.z - self.z * o.y, self.z * o.x - self.x * o.z, self.x * o.y - self.y * o.x)
    }

    pub fn length_squared(self) -> f64 {
        self.dot(self)
    }

    pub fn length(self) -> f64 {
        self.dot(self).sqrt()
    }

    /// The unit vector along it, or itself when it has no length.
    pub fn normalized(self) -> P3 {
        let l = self.length();
        if l > 0.0 { self / l } else { self }
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }

    pub fn of(v: &Vector3D) -> P3 {
        p3(v.x, v.y, v.z)
    }

    pub fn of_array(v: [f64; 3]) -> P3 {
        p3(v[0], v[1], v[2])
    }

    pub fn to_f32(self) -> [f32; 3] {
        [self.x as f32, self.y as f32, self.z as f32]
    }
}

impl Add for P3 {
    type Output = P3;
    fn add(self, o: P3) -> P3 {
        p3(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}

impl AddAssign for P3 {
    fn add_assign(&mut self, o: P3) {
        *self = *self + o;
    }
}

impl Sub for P3 {
    type Output = P3;
    fn sub(self, o: P3) -> P3 {
        p3(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}

impl SubAssign for P3 {
    fn sub_assign(&mut self, o: P3) {
        *self = *self - o;
    }
}

impl Mul<f64> for P3 {
    type Output = P3;
    fn mul(self, s: f64) -> P3 {
        p3(self.x * s, self.y * s, self.z * s)
    }
}

impl Div<f64> for P3 {
    type Output = P3;
    fn div(self, s: f64) -> P3 {
        p3(self.x / s, self.y / s, self.z / s)
    }
}

impl Neg for P3 {
    type Output = P3;
    fn neg(self) -> P3 {
        p3(-self.x, -self.y, -self.z)
    }
}

/// A placement: an origin and three axes (the frames of PRC's analytic
/// surfaces), their scale included.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub origin: P3,
    pub x: P3,
    pub y: P3,
    pub z: P3,
}

impl Frame {
    pub const IDENTITY: Frame = Frame { origin: P3::ZERO, x: P3::X, y: P3::Y, z: P3::Z };

    pub fn transform(&self, p: P3) -> P3 {
        self.origin + self.x * p.x + self.y * p.y + self.z * p.z
    }

    pub fn transform_direction(&self, d: P3) -> P3 {
        self.x * d.x + self.y * d.y + self.z * d.z
    }

    /// The frame a transformation stands for: the axes with their scale,
    /// the origin, as its behaviour bits say; none is the identity.
    pub fn of(t: Option<&Transformation3D>) -> Frame {
        const TRANSLATE: u8 = 0x01;
        const ROTATE: u8 = 0x02;
        const MIRROR: u8 = 0x04;
        const SCALE: u8 = 0x08;
        const NON_UNIFORM_SCALE: u8 = 0x10;
        const NON_ORTHO: u8 = 0x20;
        let Some(t) = t else { return Frame::IDENTITY };
        let behavior = t.behavior as u8;
        let (mut x, mut y, mut z) = (P3::X, P3::Y, P3::Z);
        if behavior & NON_ORTHO != 0 && t.non_ortho_matrix.len() >= 3 {
            x = P3::of(&t.non_ortho_matrix[0]);
            y = P3::of(&t.non_ortho_matrix[1]);
            z = P3::of(&t.non_ortho_matrix[2]);
        } else if behavior & ROTATE != 0 && t.rotation.len() >= 2 {
            x = P3::of(&t.rotation[0]);
            y = P3::of(&t.rotation[1]);
            z = if behavior & MIRROR != 0 { y.cross(x) } else { x.cross(y) };
        } else if behavior & MIRROR != 0 {
            z = -z;
        }
        if behavior & NON_UNIFORM_SCALE != 0 {
            x = x * t.non_uniform_scale.x;
            y = y * t.non_uniform_scale.y;
            z = z * t.non_uniform_scale.z;
        } else if behavior & SCALE != 0 {
            x = x * t.scale;
            y = y * t.scale;
            z = z * t.scale;
        }
        let origin = if behavior & TRANSLATE != 0 { P3::of(&t.translation) } else { P3::ZERO };
        Frame { origin, x, y, z }
    }
}
