use crate::package::{Archive, IoStats, VerifiedTile};
use crate::tiles::{for_each, morton_encode, Box3, Cell, Grid, Point, TileKey};
use crate::{Error, Result};
use std::collections::BTreeMap;
use std::io::{Read, Seek};

pub const MAX_WINDOW_CELLS: u64 = 2_000_000;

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
}

impl WindowRequest {
    pub fn strict(level: u8, world: Box3) -> Self {
        Self { level, world, budget: None, policy: ReadPolicy::Strict }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Coverage {
    pub empty: u64,
    pub unknown: u64,
    pub solid: u64,
    pub damaged: u64,
    pub materials: BTreeMap<String, u64>,
}

impl Coverage {
    pub fn observe(&mut self, cell: &Cell) {
        match cell {
            Cell::Empty => self.empty += 1,
            Cell::Unknown => self.unknown += 1,
            Cell::Damaged => self.damaged += 1,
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
        self.measured() + self.unknown + self.damaged
    }
}

#[derive(Clone, Debug)]
pub struct TileFailure {
    pub key: TileKey,
    pub reason: String,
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
    pub edge: u16,
    cells: Vec<Cell>,
}

impl Window {
    pub(crate) fn new(level: u8, world: Box3, samples: Box3, edge: u16) -> Result<Self> {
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
            edge,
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

    /// Cells that were confirmed measured before the source stopped being
    /// readable. They keep their measured state in a salvage crop.
    pub fn confirmed(&self) -> u64 {
        self.cells.iter().filter(|cell| cell.is_measured()).count() as u64
    }

    /// Mark every sample not confirmed by a readable payload as damaged. This
    /// is how a tolerant read distinguishes "the source was cut off here" from
    /// "the source never measured this cell": both start out unknown, but only
    /// the first is inside a failed tile's footprint.
    pub fn mark_faults(&mut self) {
        let failed: Vec<TileKey> = self.faults.iter().map(|fault| fault.key).collect();
        let edge = self.edge;
        if failed.is_empty() || edge == 0 {
            return;
        }
        let edge = u32::from(edge);
        for key in failed {
            if key.level != self.level {
                continue;
            }
            let origin = Point(key.tile.0.map(|value| value * edge));
            let Ok(upper) = origin.checked_add(Point([edge; 3])) else { continue };
            let Ok(tile_box) = Box3::new(origin, upper) else { continue };
            let Some(overlap) = tile_box.intersection(self.samples) else { continue };
            for_each(overlap, |point| {
                let index = self.samples.linear(point).expect("overlap lies inside samples");
                if !self.cells[index].is_measured() {
                    self.cells[index] = Cell::Damaged;
                }
                Ok(())
            })
            .expect("damage marking walks a rectangular box");
        }
    }

    pub fn content_digest(&self) -> u64 {
        let mut signature = 0xcbf2_9ce4_8422_2325u64;
        for cell in self.cells() {
            let tag = match cell {
                Cell::Unknown => 0xA1,
                Cell::Empty => 0xA2,
                Cell::Solid(_) => 0xA3,
                Cell::Damaged => 0xA4,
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

pub fn read_window<R: Read + Seek>(archive: &mut Archive<R>, request: WindowRequest) -> Result<Window> {
    let grid = archive.header.grid;
    let clipped = grid.world_box()?.intersection(request.world)
        .ok_or_else(|| Error::contract("window misses the archive extent"))?;
    let samples = grid.samples_for(request.level, clipped)?;
    let mut window = Window::new(request.level, clipped, samples, grid.edge)?;
    let tile_box = grid.tiles_for(request.level, samples)?;
    let keys = archive.tile_keys(request.level, samples)?;
    window.missing_tiles = tile_box.count()? - keys.len() as u64;
    let before = archive.stats();
    let old_budget = archive.remaining_budget();
    archive.set_body_budget(match (old_budget, request.budget) {
        (Some(outer), Some(window_limit)) => Some(outer.min(window_limit)),
        (limit, None) | (None, limit) => limit,
    });
    let execution = read_selected(archive, &mut window, &keys, request.policy);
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
