use crate::{Error, Result};
use std::fmt;
use std::str::FromStr;

pub const MAX_EXTENT: u32 = 1 << 24;
pub const MAX_LEVELS: u8 = 16;
pub const MAX_EDGE: u16 = 64;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Point(pub [u32; 3]);

impl Point {
    pub const ZERO: Self = Self([0; 3]);

    pub const fn new(x: u32, y: u32, z: u32) -> Self {
        Self([x, y, z])
    }

    pub fn multiply(self, factor: u32) -> Result<Self> {
        let mut result = [0; 3];
        for (target, value) in result.iter_mut().zip(self.0) {
            *target = value.checked_mul(factor)
                .ok_or_else(|| Error::contract("coordinate product overflow"))?;
        }
        Ok(Self(result))
    }

    pub fn divide(self, divisor: u32) -> Self {
        Self(self.0.map(|value| value / divisor))
    }

    pub fn ceil_divide(self, divisor: u32) -> Self {
        Self(self.0.map(|value| value.div_ceil(divisor)))
    }

    pub fn checked_add(self, delta: Self) -> Result<Self> {
        let mut result = [0; 3];
        for axis in 0..3 {
            result[axis] = self.0[axis].checked_add(delta.0[axis])
                .ok_or_else(|| Error::contract("coordinate sum overflow"))?;
        }
        Ok(Self(result))
    }

    pub fn component_min(self, other: Self) -> Self {
        Self(std::array::from_fn(|axis| self.0[axis].min(other.0[axis])))
    }

    pub fn component_max(self, other: Self) -> Self {
        Self(std::array::from_fn(|axis| self.0[axis].max(other.0[axis])))
    }
}

impl fmt::Display for Point {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{},{},{}", self.0[0], self.0[1], self.0[2])
    }
}

impl FromStr for Point {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let mut parts = text.split(',');
        let mut result = [0; 3];
        for value in &mut result {
            *value = parts.next().ok_or_else(|| Error::contract("expected x,y,z"))?
                .parse().map_err(|_| Error::contract("coordinate must be an unsigned integer"))?;
        }
        if parts.next().is_some() {
            return Err(Error::contract("expected three coordinates"));
        }
        Ok(Self(result))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Box3 {
    pub lower: Point,
    pub upper: Point,
}

impl Box3 {
    pub fn new(lower: Point, upper: Point) -> Result<Self> {
        if (0..3).any(|axis| lower.0[axis] >= upper.0[axis]) {
            return Err(Error::contract("window bounds are half open and must enclose a volume"));
        }
        Ok(Self { lower, upper })
    }

    pub fn from_extent(extent: Point) -> Result<Self> {
        Self::new(Point::ZERO, extent)
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        Self::new(
            self.lower.component_max(other.lower),
            self.upper.component_min(other.upper),
        ).ok()
    }

    pub fn dimensions(self) -> Point {
        Point(std::array::from_fn(|axis| self.upper.0[axis] - self.lower.0[axis]))
    }

    pub fn contains(self, point: Point) -> bool {
        (0..3).all(|axis| self.lower.0[axis] <= point.0[axis] && point.0[axis] < self.upper.0[axis])
    }

    pub fn contains_box(self, other: Self) -> bool {
        (0..3).all(|axis| self.lower.0[axis] <= other.lower.0[axis] && other.upper.0[axis] <= self.upper.0[axis])
    }

    pub fn count(self) -> Result<u64> {
        self.dimensions().0.into_iter()
            .try_fold(1u64, |acc, value| acc.checked_mul(u64::from(value)))
            .ok_or_else(|| Error::contract("window volume overflow"))
    }

    pub fn parent_cover(self, scale: u32) -> Result<Self> {
        Self::new(self.lower.divide(scale), self.upper.ceil_divide(scale))
    }

    pub fn scaled(self, scale: u32) -> Result<Self> {
        Self::new(self.lower.multiply(scale)?, self.upper.multiply(scale)?)
    }

    pub fn linear(self, sample: Point) -> Option<usize> {
        if !self.contains(sample) {
            return None;
        }
        let delta: [u32; 3] = std::array::from_fn(|axis| sample.0[axis] - self.lower.0[axis]);
        let dimensions = self.dimensions().0;
        let z_plane = u64::from(delta[2]).checked_mul(u64::from(dimensions[1]))?;
        let row = z_plane.checked_add(u64::from(delta[1]))?;
        let base = row.checked_mul(u64::from(dimensions[0]))?;
        usize::try_from(base.checked_add(u64::from(delta[0]))?).ok()
    }
}

impl fmt::Display for Box3 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.lower, self.upper)
    }
}

impl FromStr for Box3 {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let (lower, upper) = text.split_once(':')
            .ok_or_else(|| Error::contract("expected x0,y0,z0:x1,y1,z1"))?;
        Self::new(lower.parse()?, upper.parse()?)
    }
}

pub fn for_each(bounds: Box3, mut visit: impl FnMut(Point) -> Result<()>) -> Result<()> {
    for z in bounds.lower.0[2]..bounds.upper.0[2] {
        for y in bounds.lower.0[1]..bounds.upper.0[1] {
            for x in bounds.lower.0[0]..bounds.upper.0[0] {
                visit(Point::new(x, y, z))?;
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct TileKey {
    pub level: u8,
    pub tile: Point,
}

impl TileKey {
    pub const fn new(level: u8, tile: Point) -> Self {
        Self { level, tile }
    }
}

impl fmt::Display for TileKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.level, self.tile)
    }
}

impl FromStr for TileKey {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let (level, point) = text.split_once('@')
            .ok_or_else(|| Error::contract("expected level@x,y,z"))?;
        Ok(Self::new(
            level.parse().map_err(|_| Error::contract("invalid level"))?,
            point.parse()?,
        ))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Grid {
    pub extent: Point,
    pub edge: u16,
    pub levels: u8,
}

impl Grid {
    pub fn new(extent: Point, edge: u16, levels: u8) -> Result<Self> {
        if extent.0.iter().any(|&value| value == 0 || value > MAX_EXTENT) {
            return Err(Error::contract("extent is outside the v1 coordinate domain"));
        }
        if !edge.is_power_of_two() || !(2..=MAX_EDGE).contains(&edge) {
            return Err(Error::contract("tile edge must be a power of two from 2 to 64"));
        }
        if !(1..=MAX_LEVELS).contains(&levels) {
            return Err(Error::contract("level count must be from 1 to 16"));
        }
        Ok(Self { extent, edge, levels })
    }

    pub fn scale(self, level: u8) -> Result<u32> {
        if level >= self.levels {
            return Err(Error::contract(format!("level {level} is outside the archive")));
        }
        Ok(1 << level)
    }

    pub fn level_extent(self, level: u8) -> Result<Point> {
        Ok(self.extent.ceil_divide(self.scale(level)?))
    }

    pub fn level_box(self, level: u8) -> Result<Box3> {
        Box3::from_extent(self.level_extent(level)?)
    }

    pub fn world_box(self) -> Result<Box3> {
        Box3::from_extent(self.extent)
    }

    pub fn samples_for(self, level: u8, requested: Box3) -> Result<Box3> {
        let inside = self.world_box()?.intersection(requested)
            .ok_or_else(|| Error::contract("window misses the archive extent"))?;
        inside.parent_cover(self.scale(level)?)
    }

    pub fn tile_for(self, level: u8, sample: Point) -> Result<(TileKey, u32)> {
        if !self.level_box(level)?.contains(sample) {
            return Err(Error::contract("sample is outside the level"));
        }
        let edge = u32::from(self.edge);
        let local = Point(sample.0.map(|value| value % edge));
        let key = TileKey::new(level, sample.divide(edge));
        Ok((key, morton_encode(local, self.edge)?))
    }

    pub fn tiles_for(self, level: u8, samples: Box3) -> Result<Box3> {
        if !self.level_box(level)?.contains_box(samples) {
            return Err(Error::contract("sample window is outside the level"));
        }
        samples.parent_cover(u32::from(self.edge))
    }

    pub fn tile_origin(self, key: TileKey) -> Result<Point> {
        self.scale(key.level)?;
        let origin = key.tile.multiply(u32::from(self.edge))?;
        if !self.level_box(key.level)?.contains(origin) {
            return Err(Error::contract(format!("tile {key} is outside the level")));
        }
        Ok(origin)
    }

    pub fn tile_box(self, key: TileKey) -> Result<Box3> {
        let origin = self.tile_origin(key)?;
        let edge = u32::from(self.edge);
        let upper = origin.checked_add(Point([edge; 3]))?.component_min(self.level_extent(key.level)?);
        Box3::new(origin, upper)
    }

    pub fn tile_world_box(self, key: TileKey) -> Result<Box3> {
        let samples = self.tile_box(key)?.scaled(self.scale(key.level)?)?;
        samples.intersection(self.world_box()?)
            .ok_or_else(|| Error::contract("tile has no world support"))
    }

    /// World footprint of one sample at `level`, clipped to the archive extent.
    /// Boundary samples therefore report only the part that exists in the artifact.
    pub fn sample_world(self, level: u8, sample: Point) -> Result<Box3> {
        let next = sample.checked_add(Point([1; 3]))?;
        let region = Box3::new(sample, next)?.scaled(self.scale(level)?)?;
        region.intersection(self.world_box()?)
            .ok_or_else(|| Error::contract("sample has no in-volume support"))
    }

    pub fn cell_count(self) -> u32 {
        u32::from(self.edge).pow(3)
    }

    pub fn point_for(self, key: TileKey, slot: u32) -> Result<Point> {
        self.tile_origin(key)?.checked_add(morton_decode(slot, self.edge)?)
    }
}

pub fn morton_encode(point: Point, edge: u16) -> Result<u32> {
    if !(2..=MAX_EDGE).contains(&edge) || !edge.is_power_of_two()
        || point.0.iter().any(|&axis| axis >= u32::from(edge))
    {
        return Err(Error::contract("invalid Morton coordinate or edge"));
    }
    let mut result = 0;
    for bit in 0..edge.trailing_zeros() {
        for axis in 0..3 {
            result |= ((point.0[axis] >> bit) & 1) << (3 * bit + axis as u32);
        }
    }
    Ok(result)
}

pub fn morton_decode(slot: u32, edge: u16) -> Result<Point> {
    if !(2..=MAX_EDGE).contains(&edge) || !edge.is_power_of_two()
        || slot >= u32::from(edge).pow(3)
    {
        return Err(Error::contract("invalid Morton slot or edge"));
    }
    let mut coords = [0; 3];
    for bit in 0..edge.trailing_zeros() {
        for (axis, value) in coords.iter_mut().enumerate() {
            *value |= ((slot >> (3 * bit + axis as u32)) & 1) << bit;
        }
    }
    Ok(Point(coords))
}
