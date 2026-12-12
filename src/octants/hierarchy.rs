use crate::package::Archive;
use crate::projection::{read_window, ReadPolicy, Window, WindowRequest};
use crate::tiles::{for_each, Box3, Cell, Grid, Point};
use crate::{Error, Result};
use std::collections::BTreeMap;
use std::io::{Read, Seek};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Support {
    pub solid: BTreeMap<String, u64>,
    pub unknown: u64,
    pub damaged: u64,
    pub empty: u64,
}

impl Support {
    pub fn observe(&mut self, sample: &Cell, weight: u64) {
        match sample {
            Cell::Empty => self.empty += weight,
            Cell::Unknown => self.unknown += weight,
            Cell::Damaged => self.damaged += weight,
            Cell::Solid(material) => *self.solid.entry(material.clone()).or_default() += weight,
        }
    }

    pub fn known(&self) -> u64 {
        self.empty + self.solid.values().sum::<u64>()
    }

    pub fn total(&self) -> u64 {
        self.known() + self.unknown + self.damaged
    }

    pub fn class(&self) -> ParentClass {
        if self.known() == 0 {
            ParentClass::Unmeasured
        } else if self.unknown > 0 || self.damaged > 0 {
            ParentClass::Partial
        } else if self.solid.is_empty() {
            ParentClass::Empty
        } else if self.empty == 0 && self.solid.len() == 1 {
            ParentClass::Uniform
        } else {
            ParentClass::Mixed
        }
    }

    fn supports(&self, existing: &Cell) -> bool {
        match existing {
            Cell::Empty => self.empty > 0,
            Cell::Unknown => self.unknown > 0,
            Cell::Damaged => self.damaged > 0,
            Cell::Solid(material) => self.solid.contains_key(material),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum ParentClass {
    Unmeasured,
    Partial,
    Empty,
    Uniform,
    Mixed,
}

impl ParentClass {
    pub fn name(self) -> &'static str {
        match self {
            Self::Unmeasured => "unmeasured",
            Self::Partial => "partial",
            Self::Empty => "empty",
            Self::Uniform => "uniform",
            Self::Mixed => "mixed",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ParentReport {
    pub point: Point,
    pub level: u8,
    pub support_box: Box3,
    pub parent: Cell,
    pub class: ParentClass,
    pub support: Support,
    pub agrees: bool,
    pub child_cells: usize,
}

pub fn sample_world(grid: Grid, point: Point, level: u8) -> Result<Box3> {
    let next = point.checked_add(Point([1; 3]))?;
    let region = Box3::new(point, next)?.scaled(grid.scale(level)?)?;
    region.intersection(grid.world_box()?)
        .ok_or_else(|| Error::contract("sample has no in-volume support"))
}

fn measure(grid: Grid, window: &Window, region: Box3) -> Result<Support> {
    let mut support = Support::default();
    for_each(window.samples, |point| {
        let within = sample_world(grid, point, window.level)?.intersection(region)
            .ok_or_else(|| Error::contract("child sample has no support inside parent"))?;
        support.observe(window.get(point)?, within.count()?);
        Ok(())
    })?;
    Ok(support)
}

pub fn parent_report<R: Read + Seek>(
    archive: &mut Archive<R>,
    level: u8,
    point: Point,
) -> Result<ParentReport> {
    let child_level = level.checked_sub(1)
        .ok_or_else(|| Error::contract("the finest level has no children"))?;
    let grid = archive.header.grid;
    let support_box = sample_world(grid, point, level)?;
    let parent = archive.locate(level, point)?;
    let children = read_window(archive, WindowRequest {
        level: child_level,
        world: support_box,
        budget: None,
        policy: ReadPolicy::Strict,
    })?;
    let support = measure(grid, &children, support_box)?;
    let class = support.class();
    let agrees = support.supports(&parent);
    Ok(ParentReport { point, level, support_box, parent, class, support, agrees, child_cells: children.cells().len() })
}
