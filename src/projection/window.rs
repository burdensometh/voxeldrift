use crate::package::{Archive, IoStats, VerifiedTile};
use crate::tiles::{for_each, morton_encode, Box3, Cell, Grid, Point, TileKey};
use crate::{Error, Result};
use std::collections::BTreeMap;
use std::io::{Read, Seek};

pub const MAX_WINDOW_CELLS: u64 = 2_000_000;

/// Upper bound on how many finer-level samples one backfill pass may scan. The
/// requested window is bounded by [`MAX_WINDOW_CELLS`], but a finer source can
/// multiply that volume, so an oversized detail scan is rejected explicitly.
pub const MAX_BACKFILL_CELLS: u64 = 32_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadPolicy {
    Strict,
    Tolerant,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WindowRequest {
    pub level: u8,
    pub world: Box3,
    pub budget: Option<u64>,
    pub policy: ReadPolicy,
    /// Optional finer level used to fill coarse samples left unmeasured by the
    /// stored requested level. `None` reads the level exactly as stored.
    pub backfill: Option<u8>,
}

impl WindowRequest {
    pub fn strict(level: u8, world: Box3) -> Self {
        Self { level, world, budget: None, policy: ReadPolicy::Strict, backfill: None }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Coverage {
    pub empty: u64,
    pub unknown: u64,
    pub solid: u64,
    pub materials: BTreeMap<String, u64>,
}

impl Coverage {
    pub fn observe(&mut self, cell: &Cell) {
        match cell {
            Cell::Empty => self.empty += 1,
            Cell::Unknown => self.unknown += 1,
            Cell::Solid(name) => {
                self.solid += 1;
                *self.materials.entry(name.clone()).or_default() += 1;
            }
        }
    }

    pub fn measured(&self) -> u64 {
        self.empty + self.solid
    }

    pub fn total(&self) -> u64 {
        self.measured() + self.unknown
    }
}

#[derive(Clone, Debug)]
pub struct TileFailure {
    pub key: TileKey,
    pub reason: String,
}

/// What an opt-in backfill pass did for the coarse samples of a window.
///
/// Only coarse samples whose actual in-artifact footprint is completely
/// inside the returned window and completely covered by one measured state at
/// the finer level are promoted. Partial or contradictory finer evidence is
/// counted and left unmeasured rather than guessed.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BackfillReport {
    pub source_level: u8,
    pub tiles: u64,
    pub candidates: u64,
    pub filled: u64,
    pub partial: u64,
    pub conflicting: u64,
}

#[derive(Clone, Debug)]
pub struct Window {
    pub level: u8,
    pub world: Box3,
    pub samples: Box3,
    pub faults: Vec<TileFailure>,
    pub inspected: Vec<TileKey>,
    pub missing_tiles: u64,
    pub costs: IoStats,
    pub backfill: Option<BackfillReport>,
    cells: Vec<Cell>,
}

impl Window {
    pub(crate) fn new(level: u8, world: Box3, samples: Box3) -> Result<Self> {
        let count = samples.count()?;
        if count > MAX_WINDOW_CELLS {
            return Err(Error::contract(format!(
                "request returns {count} samples, above the {MAX_WINDOW_CELLS} limit"
            )));
        }
        Ok(Self {
            level,
            world,
            samples,
            faults: Vec::new(),
            inspected: Vec::new(),
            missing_tiles: 0,
            costs: IoStats::default(),
            backfill: None,
            cells: vec![Cell::Unknown; count as usize],
        })
    }

    pub fn cells(&self) -> &[Cell] {
        &self.cells
    }

    pub fn get(&self, point: Point) -> Result<&Cell> {
        self.samples.linear(point).and_then(|index| self.cells.get(index))
            .ok_or_else(|| Error::contract(format!("point {point} falls outside returned samples")))
    }

    pub(crate) fn set(&mut self, point: Point, cell: Cell) -> Result<()> {
        let target = self.samples.linear(point).and_then(|index| self.cells.get_mut(index))
            .ok_or_else(|| Error::contract("sample setter outside returned window"))?;
        *target = cell;
        Ok(())
    }

    pub fn coverage(&self) -> Coverage {
        let mut summary = Coverage::default();
        for cell in self.cells() {
            summary.observe(cell);
        }
        summary
    }

    pub fn content_digest(&self) -> u64 {
        let mut signature = 0xcbf2_9ce4_8422_2325u64;
        for cell in self.cells() {
            let tag = match cell {
                Cell::Unknown => 0xA1,
                Cell::Empty => 0xA2,
                Cell::Solid(_) => 0xA3,
            };
            signature = (signature ^ tag).wrapping_mul(0x100_0000_01b3);
            if let Cell::Solid(name) = cell {
                for &byte in name.as_bytes() {
                    signature = (signature ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
                }
                signature = (signature ^ 0xFF).wrapping_mul(0x100_0000_01b3);
            }
        }
        signature
    }
}

fn project_tile<R: Read + Seek>(
    archive: &Archive<R>,
    window: &mut Window,
    grid: Grid,
    tile: &VerifiedTile,
) -> Result<()> {
    let tile_box = grid.tile_box(tile.descriptor.key)?;
    let Some(contribution) = tile_box.intersection(window.samples) else { return Ok(()) };
    let origin = tile_box.lower;
    let palette = archive.catalog.get(tile.descriptor.anchor)?;
    for_each(contribution, |point| {
        let local = Point(std::array::from_fn(|axis| point.0[axis] - origin.0[axis]));
        let slot = morton_encode(local, grid.edge)?;
        window.set(point, palette.cell(tile.tile.get(slot)?)?)
    })
}

/// Read one level, optionally filling its unmeasured samples from a finer
/// level stored in the same archive.
///
/// `request.backfill` must be finer than the requested level. Already measured
/// coarse samples are never replaced: stored coarse observations win. A coarse
/// sample is promoted only when the finer level measures its complete
/// in-artifact footprint with a single state; partial coverage, unmeasured
/// finer slots or conflicting materials leave it unmeasured. Coarse samples
/// that the requested window cuts through are not promoted, while samples at
/// the archive edge are judged only on the part that lies inside the artifact.
pub fn read_window<R: Read + Seek>(archive: &mut Archive<R>, request: WindowRequest) -> Result<Window> {
    let source_level = request.backfill;
    let grid = archive.header.grid;
    if let Some(level) = source_level {
        grid.scale(level)?;
        if level >= request.level {
            return Err(Error::contract(format!(
                "backfill level {level} must be finer than window level {}", request.level
            )));
        }
    }
    let clipped = grid.world_box()?.intersection(request.world)
        .ok_or_else(|| Error::contract("window misses the archive extent"))?;
    let samples = grid.samples_for(request.level, clipped)?;
    let mut window = Window::new(request.level, clipped, samples)?;
    let tile_box = grid.tiles_for(request.level, samples)?;
    let keys = archive.tile_keys(request.level, samples)?;
    window.missing_tiles = tile_box.count()? - keys.len() as u64;
    let before = archive.stats();
    let old_budget = archive.remaining_budget();
    archive.set_body_budget(match (old_budget, request.budget) {
        (Some(outer), Some(window_limit)) => Some(outer.min(window_limit)),
        (limit, None) | (None, limit) => limit,
    });
    let mut execution = read_selected(archive, &mut window, &keys, request.policy);
    if execution.is_ok() {
        if let Some(level) = source_level {
            match backfill(archive, &mut window, level, request.policy) {
                Ok(report) => window.backfill = Some(report),
                Err(error) => execution = Err(error),
            }
        }
    }
    let after = archive.stats();
    let used = after.body_bytes - before.body_bytes;
    archive.set_body_budget(old_budget.map(|limit| limit - used));
    execution?;
    window.costs = IoStats {
        metadata_bytes: after.metadata_bytes - before.metadata_bytes,
        body_bytes: used,
        reads: after.reads - before.reads,
        seeks: after.seeks - before.seeks,
        tiles_verified: after.tiles_verified - before.tiles_verified,
    };
    Ok(window)
}

fn read_selected<R: Read + Seek>(
    archive: &mut Archive<R>,
    window: &mut Window,
    keys: &[TileKey],
    policy: ReadPolicy,
) -> Result<()> {
    let grid = archive.header.grid;
    for &key in keys {
        match archive.read_tile(key) {
            Ok(Some(tile)) => {
                project_tile(archive, window, grid, &tile)?;
                window.inspected.push(key);
            }
            Ok(None) => return Err(Error::format("directory changed within a single read")),
            Err(error) if policy == ReadPolicy::Tolerant && error.is_local_damage() => {
                window.faults.push(TileFailure { key, reason: error.to_string() });
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Fill unmeasured coarse samples from a finer level stored in the same archive.
fn backfill<R: Read + Seek>(
    archive: &mut Archive<R>,
    window: &mut Window,
    source_level: u8,
    policy: ReadPolicy,
) -> Result<BackfillReport> {
    let grid = archive.header.grid;
    let target_scale = grid.scale(window.level)?;
    let source_scale = grid.scale(source_level)?;
    let ratio = target_scale / source_scale;
    let mut report = BackfillReport { source_level, ..BackfillReport::default() };
    // Nothing to fill when the stored coarse level already measured every sample.
    if window.cells().iter().all(Cell::is_measured) {
        return Ok(report);
    }
    let detail_samples = grid.samples_for(source_level, window.world)?;
    let detail_count = detail_samples.count()?;
    if detail_count > MAX_BACKFILL_CELLS {
        return Err(Error::contract(format!(
            "backfill level {source_level} needs {detail_count} samples, above the {MAX_BACKFILL_CELLS} limit"
        )));
    }
    let detail_tiles = grid.tiles_for(source_level, detail_samples)?;
    let keys: Vec<TileKey> = archive.directory.select(source_level, detail_tiles)
        .map(|entry| entry.key)
        .collect();
    let mut evidence: BTreeMap<Point, BTreeMap<Cell, u64>> = BTreeMap::new();
    let mut tiles = 0u64;
    for key in keys {
        let verified = match archive.read_tile(key) {
            Ok(Some(tile)) => tile,
            Ok(None) => continue,
            Err(error) if policy == ReadPolicy::Tolerant && error.is_local_damage() => {
                window.faults.push(TileFailure { key, reason: error.to_string() });
                continue;
            }
            Err(error) => return Err(error),
        };
        window.inspected.push(key);
        tiles += 1;
        let anchor = archive.catalog.get(verified.descriptor.anchor)?;
        let tile_box = grid.tile_box(key)?;
        let Some(visit) = tile_box.intersection(detail_samples) else { continue };
        let origin = tile_box.lower;
        for_each(visit, |sample| {
            let coarse = sample.divide(ratio);
            if !window.samples.contains(coarse) || window.get(coarse)? != &Cell::Unknown {
                return Ok(());
            }
            let local = Point(std::array::from_fn(|axis| sample.0[axis] - origin.0[axis]));
            let cell = anchor.cell(verified.tile.get(morton_encode(local, grid.edge)?)?)?;
            if !cell.is_measured() {
                return Ok(());
            }
            let Some(covered) = grid.sample_world(source_level, sample)?.intersection(window.world) else {
                return Ok(());
            };
            *evidence.entry(coarse).or_default().entry(cell).or_default() += covered.count()?;
            Ok(())
        })?;
    }
    report.tiles = tiles;
    let mut fills: Vec<(Point, Cell)> = Vec::new();
    for_each(window.samples, |coarse| {
        if window.get(coarse)? != &Cell::Unknown {
            return Ok(());
        }
        let footprint = grid.sample_world(window.level, coarse)?;
        // The window cuts through this coarse sample; only part was observed here.
        if !window.world.contains_box(footprint) {
            return Ok(());
        }
        report.candidates += 1;
        let Some(cells) = evidence.get(&coarse) else {
            report.partial += 1;
            return Ok(());
        };
        if cells.len() > 1 {
            report.conflicting += 1;
            return Ok(());
        }
        let (cell, &covered) = cells.iter().next().expect("one measured state");
        if covered == footprint.count()? {
            report.filled += 1;
            fills.push((coarse, cell.clone()));
        } else {
            report.partial += 1;
        }
        Ok(())
    })?;
    for (point, cell) in fills {
        window.set(point, cell)?;
    }
    Ok(report)
}
