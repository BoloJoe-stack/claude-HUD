//! 内部几何与颜色类型（替代 egui 的基础类型）。
//!
//! 挂件不再依赖 egui：界面层只需要点、向量、矩形与 RGBA 颜色这几种纯数据，
//! 以及 `window` / `cursor` / `screen` 模块用到的少量运算（加减、缩放、包含、外扩）。
//! 语义与原先 egui 的同名类型保持一致，单位仍是**逻辑点**（像素换算只在边界做）。

use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub};

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Pos2 {
    pub x: f32,
    pub y: f32,
}

impl Pos2 {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub fn to_vec2(self) -> Vec2 {
        Vec2::new(self.x, self.y)
    }
}

pub const fn pos2(x: f32, y: f32) -> Pos2 {
    Pos2::new(x, y)
}

impl Add<Vec2> for Pos2 {
    type Output = Pos2;
    fn add(self, rhs: Vec2) -> Pos2 {
        Pos2::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl AddAssign<Vec2> for Pos2 {
    fn add_assign(&mut self, rhs: Vec2) {
        self.x += rhs.x;
        self.y += rhs.y;
    }
}

impl Sub<Vec2> for Pos2 {
    type Output = Pos2;
    fn sub(self, rhs: Vec2) -> Pos2 {
        Pos2::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl Sub<Pos2> for Pos2 {
    type Output = Vec2;
    fn sub(self, rhs: Pos2) -> Vec2 {
        Vec2::new(self.x - rhs.x, self.y - rhs.y)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

pub const fn vec2(x: f32, y: f32) -> Vec2 {
    Vec2::new(x, y)
}

impl Add<Vec2> for Vec2 {
    type Output = Vec2;
    fn add(self, rhs: Vec2) -> Vec2 {
        Vec2::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl Sub<Vec2> for Vec2 {
    type Output = Vec2;
    fn sub(self, rhs: Vec2) -> Vec2 {
        Vec2::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl Mul<f32> for Vec2 {
    type Output = Vec2;
    fn mul(self, rhs: f32) -> Vec2 {
        Vec2::new(self.x * rhs, self.y * rhs)
    }
}

impl Mul<Vec2> for f32 {
    type Output = Vec2;
    fn mul(self, rhs: Vec2) -> Vec2 {
        Vec2::new(self * rhs.x, self * rhs.y)
    }
}

impl Div<f32> for Vec2 {
    type Output = Vec2;
    fn div(self, rhs: f32) -> Vec2 {
        Vec2::new(self.x / rhs, self.y / rhs)
    }
}

impl Neg for Vec2 {
    type Output = Vec2;
    fn neg(self) -> Vec2 {
        Vec2::new(-self.x, -self.y)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub min: Pos2,
    pub max: Pos2,
}

impl Rect {
    pub const fn from_min_max(min: Pos2, max: Pos2) -> Self {
        Self { min, max }
    }

    pub fn from_min_size(min: Pos2, size: Vec2) -> Self {
        Self {
            min,
            max: Pos2::new(min.x + size.x, min.y + size.y),
        }
    }

    pub fn from_center_size(center: Pos2, size: Vec2) -> Self {
        let half = size / 2.0;
        Self {
            min: Pos2::new(center.x - half.x, center.y - half.y),
            max: Pos2::new(center.x + half.x, center.y + half.y),
        }
    }

    pub fn width(&self) -> f32 {
        self.max.x - self.min.x
    }

    pub fn height(&self) -> f32 {
        self.max.y - self.min.y
    }

    pub fn size(&self) -> Vec2 {
        Vec2::new(self.width(), self.height())
    }

    pub fn center(&self) -> Pos2 {
        Pos2::new((self.min.x + self.max.x) / 2.0, (self.min.y + self.max.y) / 2.0)
    }

    pub fn left(&self) -> f32 {
        self.min.x
    }

    pub fn right(&self) -> f32 {
        self.max.x
    }

    pub fn top(&self) -> f32 {
        self.min.y
    }

    pub fn bottom(&self) -> f32 {
        self.max.y
    }

    pub fn expand(&self, amount: f32) -> Self {
        Self {
            min: Pos2::new(self.min.x - amount, self.min.y - amount),
            max: Pos2::new(self.max.x + amount, self.max.y + amount),
        }
    }

    pub fn shrink(&self, amount: f32) -> Self {
        self.expand(-amount)
    }

    pub fn contains(&self, p: Pos2) -> bool {
        self.min.x <= p.x && p.x <= self.max.x && self.min.y <= p.y && p.y <= self.max.y
    }
}

/// RGBA 颜色（未预乘）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Color32 {
    r: u8,
    g: u8,
    b: u8,
    a: u8,
}

impl Color32 {
    pub const WHITE: Self = Self::from_rgb(255, 255, 255);
    pub const BLACK: Self = Self::from_rgb(0, 0, 0);

    pub const fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn from_rgba_unmultiplied(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn r(self) -> u8 {
        self.r
    }

    pub const fn g(self) -> u8 {
        self.g
    }

    pub const fn b(self) -> u8 {
        self.b
    }

    pub const fn a(self) -> u8 {
        self.a
    }
}

/// 拖动方向（原先借用 `egui::viewport::ResizeDirection`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeDirection {
    North,
    South,
    East,
    West,
    NorthWest,
    NorthEast,
    SouthWest,
    SouthEast,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_basics_match_the_old_semantics() {
        let r = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(320.0, 380.0));
        assert_eq!(r.width(), 320.0);
        assert_eq!(r.height(), 380.0);
        assert_eq!(r.center(), Pos2::new(170.0, 210.0));
        assert!(r.contains(Pos2::new(10.0, 20.0)));
        assert!(!r.contains(Pos2::new(330.1, 20.0)));
        let expanded = r.expand(8.0);
        assert_eq!(expanded.min, Pos2::new(2.0, 12.0));
        assert_eq!(expanded.max, Pos2::new(338.0, 408.0));
        assert_eq!(r.shrink(8.0), Rect::from_min_size(Pos2::new(18.0, 28.0), Vec2::new(304.0, 364.0)));
    }

    #[test]
    fn vector_arithmetic_is_component_wise() {
        let a = Vec2::new(1.0, 2.0);
        let b = Vec2::new(3.0, 4.0);
        assert_eq!(a + b, Vec2::new(4.0, 6.0));
        assert_eq!(b - a, Vec2::new(2.0, 2.0));
        assert_eq!(b / 2.0, Vec2::new(1.5, 2.0));
        assert_eq!(2.0 * a, Vec2::new(2.0, 4.0));
        assert_eq!(Pos2::new(10.0, 10.0) + a, Pos2::new(11.0, 12.0));
        assert_eq!(Pos2::new(10.0, 10.0) - Pos2::new(1.0, 2.0), Vec2::new(9.0, 8.0));
    }
}
