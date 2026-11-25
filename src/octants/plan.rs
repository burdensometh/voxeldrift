use crate::package::Archive;
use crate::projection::MAX_WINDOW_CELLS;
use crate::tiles::{Box3, TileKey};
use crate::{Error, Result};
use std::io::{Read, Seek};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LevelPreference {
    Finest,
    Cheapest,
    MostCovered,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LevelGrade {
    pub requested_samples: u64,
    pub indexed_samples: u64,
    pub full_tiles: u64,
    pub partial_tiles: u64,
    pub body_bytes: u64,
    pub measured_min: u64,
    pub measured_max: u64,
}

#[derive(Clone, Debug)]
pub struct LevelChoice {
    pub level: u8,
    pub scale: u32,
    pub samples: Box3,
    pub grade: LevelGrade,
    pub keys: Vec<TileKey>,
}

#[derive(Clone, Debug)]
pub struct WindowPlan {
    pub requested: Box3,
    pub body_budget: u64,
    pub preference: LevelPreference,
    pub choices: Vec<LevelChoice>,
    pub selected: Option<u8>,
}

pub fn grade<R: Read + Seek>(archive: &Archive<R>, level: u8, world: Box3) -> Result<LevelChoice> {
    let grid = archive.header.grid;
    let samples = grid.samples_for(level, world)?;
    let requested_samples = samples.count()?;
    let tile_bounds = grid.tiles_for(level, samples)?;
    let mut grade = LevelGrade { requested_samples, ..LevelGrade::default() };
    let mut keys = Vec::new();
    for entry in archive.directory.select(level, tile_bounds) {
        let block = grid.tile_box(entry.key)?;
        let overlap = block.intersection(samples)
            .ok_or_else(|| Error::format("indexed tile did not intersect planned samples"))?;
        let block_cells = block.count()?;
        let covered_cells = overlap.count()?;
        let measured_cells = u64::from(entry.stats.measured);
        grade.body_bytes += u64::from(entry.length);
        grade.indexed_samples += covered_cells;
        grade.measured_min += measured_cells.saturating_sub(block_cells - covered_cells);
        grade.measured_max += measured_cells.min(covered_cells);
        if overlap == block {
            grade.full_tiles += 1;
        } else {
            grade.partial_tiles += 1;
        }
        keys.push(entry.key);
    }
    Ok(LevelChoice { level, scale: grid.scale(level)?, samples, grade, keys })
}

fn more_covered(a: &LevelChoice, b: &LevelChoice) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let cross = |x: u64, y: u64| u128::from(x) * u128::from(y);
    let ag = a.grade;
    let bg = b.grade;
    let minimum_a = cross(ag.measured_min, bg.requested_samples);
    let minimum_b = cross(bg.measured_min, ag.requested_samples);
    let maximum_a = cross(ag.measured_max, bg.requested_samples);
    let maximum_b = cross(bg.measured_max, ag.requested_samples);
    match minimum_b.cmp(&minimum_a) {
        Ordering::Equal => maximum_b.cmp(&maximum_a).then(a.level.cmp(&b.level)),
        difference => difference,
    }
}

pub fn choose<R: Read + Seek>(
    archive: &Archive<R>,
    requested: Box3,
    body_budget: u64,
    preference: LevelPreference,
) -> Result<WindowPlan> {
    let mut choices = Vec::new();
    for level in 0..archive.header.grid.levels {
        choices.push(grade(archive, level, requested)?);
    }
    let selected = choices.iter()
        .filter(|choice| {
            choice.grade.body_bytes <= body_budget
                && choice.grade.requested_samples <= MAX_WINDOW_CELLS
                && choice.grade.indexed_samples > 0
        })
        .min_by(|a, b| match preference {
            LevelPreference::Finest => a.level.cmp(&b.level),
            LevelPreference::Cheapest => (a.grade.body_bytes, a.level).cmp(&(b.grade.body_bytes, b.level)),
            LevelPreference::MostCovered => more_covered(a, b),
        })
        .map(|choice| choice.level);
    Ok(WindowPlan { requested, body_budget, preference, choices, selected })
}
