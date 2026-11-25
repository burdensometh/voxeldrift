use super::geometry::{for_each, morton_encode, Box3, Grid, Point, TileKey};
use crate::package::wire::{digest, put_key, put_u32, Cursor};
use crate::{Error, Result};
use std::fmt;

pub const BODY_HEAD: usize = 32;
const RAW_MAGIC: &[u8; 4] = b"VXTL";
const RUN_BYTES: usize = 12;
const UNKNOWN_SYMBOL: u8 = 255;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Cell {
    Empty,
    Unknown,
    Solid(String),
}

impl Cell {
    pub fn name(&self) -> &str {
        match self {
            Self::Empty => "empty",
            Self::Unknown => "unknown",
            Self::Solid(name) => name,
        }
    }

    pub fn is_measured(&self) -> bool {
        !matches!(self, Self::Unknown)
    }
}

impl fmt::Display for Cell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Solid(name) => write!(f, "solid:{name}"),
            _ => f.write_str(self.name()),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LocalCell {
    Unknown,
    Empty,
    Material(u8),
}

impl LocalCell {
    pub fn parse(value: u8) -> Self {
        match value {
            0 => Self::Empty,
            UNKNOWN_SYMBOL => Self::Unknown,
            index => Self::Material(index),
        }
    }

    pub fn symbol(self) -> u8 {
        match self {
            Self::Unknown => UNKNOWN_SYMBOL,
            Self::Empty => 0,
            Self::Material(index) => index,
        }
    }

    pub fn validate(self, material_count: usize) -> Result<()> {
        if let Self::Material(id) = self {
            if id == 0 || id == UNKNOWN_SYMBOL || usize::from(id) > material_count {
                return Err(Error::format(format!("local material {id} is not in the anchor")));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TileStats {
    pub measured: u32,
    pub solid: u32,
}

impl TileStats {
    pub fn observe(&mut self, local: LocalCell, count: u32) {
        match local {
            LocalCell::Unknown => {}
            LocalCell::Empty => self.measured += count,
            LocalCell::Material(_) => {
                self.measured += count;
                self.solid += count;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum TileCodec {
    Runs = 1,
    Dense = 2,
}

impl TileCodec {
    pub fn from_byte(value: u8) -> Result<Self> {
        match value {
            1 => Ok(Self::Runs),
            2 => Ok(Self::Dense),
            _ => Err(Error::format(format!("unknown tile codec {value}"))),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Runs => "runs",
            Self::Dense => "dense",
        }
    }

    pub fn body_len(self, cells: u32, runs: u32) -> Result<usize> {
        let cells = cells as usize;
        let runs = runs as usize;
        match self {
            Self::Dense if runs == 0 => Ok(BODY_HEAD + cells),
            Self::Runs if runs <= cells => Ok(BODY_HEAD + runs * RUN_BYTES),
            _ => Err(Error::format("run count is invalid for codec")),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Run {
    pub start: u32,
    pub count: u32,
    pub cell: LocalCell,
}

impl Run {
    pub fn end(self) -> Result<u32> {
        self.start.checked_add(self.count)
            .ok_or_else(|| Error::format("tile run endpoint overflow"))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Tile {
    pub key: TileKey,
    pub anchor: u32,
    cells: Vec<LocalCell>,
}

#[derive(Clone, Debug)]
pub struct EncodedTile {
    pub codec: TileCodec,
    pub stats: TileStats,
    pub runs: u32,
    pub digest: u32,
    pub bytes: Vec<u8>,
}

impl Tile {
    pub fn new(grid: Grid, key: TileKey, anchor: u32) -> Result<Self> {
        grid.tile_box(key)?;
        Ok(Self {
            key,
            anchor,
            cells: vec![LocalCell::Unknown; grid.cell_count() as usize],
        })
    }

    pub fn cells(&self) -> &[LocalCell] {
        &self.cells
    }

    pub fn get(&self, slot: u32) -> Result<LocalCell> {
        self.cells.get(slot as usize).copied()
            .ok_or_else(|| Error::contract(format!("slot {slot} is outside tile {}", self.key)))
    }

    pub fn set(&mut self, slot: u32, cell: LocalCell) -> Result<()> {
        let target = self.cells.get_mut(slot as usize)
            .ok_or_else(|| Error::contract(format!("slot {slot} is outside tile {}", self.key)))?;
        *target = cell;
        Ok(())
    }

    pub fn set_point(&mut self, grid: Grid, sample: Point, cell: LocalCell) -> Result<()> {
        let (key, slot) = grid.tile_for(self.key.level, sample)?;
        if key != self.key {
            return Err(Error::contract("sample belongs to another tile"));
        }
        self.set(slot, cell)
    }

    pub fn fill(&mut self, grid: Grid, bounds: Box3, cell: LocalCell) -> Result<()> {
        let tile_bounds = grid.tile_box(self.key)?;
        let Some(visit) = tile_bounds.intersection(bounds) else { return Ok(()) };
        let origin = tile_bounds.lower;
        for_each(visit, |sample| {
            let local = Point(std::array::from_fn(|axis| sample.0[axis] - origin.0[axis]));
            self.set(morton_encode(local, grid.edge)?, cell)
        })
    }

    pub fn apply_run(&mut self, run: Run) -> Result<()> {
        let end = run.end()? as usize;
        let start = run.start as usize;
        if start >= end || end > self.cells.len() {
            return Err(Error::format("tile run lies outside the Morton slots"));
        }
        self.cells[start..end].fill(run.cell);
        Ok(())
    }

    pub fn stats(&self) -> TileStats {
        let mut counts = TileStats::default();
        for &cell in &self.cells {
            counts.observe(cell, 1);
        }
        counts
    }

    pub fn validate(&self, grid: Grid, material_count: usize) -> Result<()> {
        let bounds = grid.tile_box(self.key)?;
        if self.cells.len() != grid.cell_count() as usize {
            return Err(Error::format("tile slot count disagrees with grid"));
        }
        let regular = bounds.dimensions() == Point([u32::from(grid.edge); 3]);
        for (slot, &cell) in self.cells.iter().enumerate() {
            cell.validate(material_count)?;
            if cell != LocalCell::Unknown && !regular && !bounds.contains(grid.point_for(self.key, slot as u32)?) {
                return Err(Error::format(format!("known sample outside extent at Morton slot {slot}")));
            }
        }
        Ok(())
    }

    pub fn runs(&self) -> Vec<Run> {
        let mut runs: Vec<Run> = Vec::new();
        for (index, &cell) in self.cells.iter().enumerate() {
            if cell == LocalCell::Unknown {
                continue;
            }
            let start = index as u32;
            if let Some(last) = runs.last_mut() {
                if last.cell == cell && last.start + last.count == start {
                    last.count += 1;
                    continue;
                }
            }
            runs.push(Run { start, count: 1, cell });
        }
        runs
    }

    pub fn encode(&self, grid: Grid, material_count: usize, preferred: Option<TileCodec>) -> Result<EncodedTile> {
        self.validate(grid, material_count)?;
        let runs = self.runs();
        let chosen = preferred.unwrap_or_else(|| {
            if runs.len() * RUN_BYTES <= self.cells.len() { TileCodec::Runs } else { TileCodec::Dense }
        });
        let run_count = if chosen == TileCodec::Runs { runs.len() as u32 } else { 0 };
        let mut bytes = Vec::with_capacity(chosen.body_len(grid.cell_count(), run_count)?);
        bytes.extend_from_slice(RAW_MAGIC);
        put_key(&mut bytes, self.key);
        put_u32(&mut bytes, self.anchor);
        put_u32(&mut bytes, run_count);
        put_u32(&mut bytes, grid.cell_count());
        match chosen {
            TileCodec::Runs => {
                for run in runs {
                    put_u32(&mut bytes, run.start);
                    put_u32(&mut bytes, run.count);
                    bytes.push(run.cell.symbol());
                    bytes.extend_from_slice(&[0; 3]);
                }
            }
            TileCodec::Dense => bytes.extend(self.cells.iter().map(|&cell| cell.symbol())),
        }
        Ok(EncodedTile {
            codec: chosen,
            stats: self.stats(),
            runs: run_count,
            digest: digest(&bytes),
            bytes,
        })
    }

    pub fn decode(
        grid: Grid,
        key: TileKey,
        anchor: u32,
        codec: TileCodec,
        runs: u32,
        material_count: usize,
        bytes: &[u8],
    ) -> Result<Self> {
        if bytes.len() != codec.body_len(grid.cell_count(), runs)? {
            return Err(Error::format("tile body has unexpected length"));
        }
        let mut cursor = Cursor::new(bytes);
        cursor.magic(RAW_MAGIC)?;
        if cursor.key()? != key || cursor.u32()? != anchor {
            return Err(Error::format("tile identity disagrees with directory"));
        }
        if cursor.u32()? != runs || cursor.u32()? != grid.cell_count() {
            return Err(Error::format("tile layout disagrees with directory"));
        }
        let mut output = Self::new(grid, key, anchor)?;
        match codec {
            TileCodec::Runs => {
                let mut previous_end = 0;
                for _ in 0..runs {
                    let run = Run {
                        start: cursor.u32()?,
                        count: cursor.u32()?,
                        cell: LocalCell::parse(cursor.byte()?),
                    };
                    cursor.zeros(3)?;
                    if run.start < previous_end || run.cell == LocalCell::Unknown {
                        return Err(Error::format("tile runs overlap or encode implicit unknown"));
                    }
                    output.apply_run(run)?;
                    previous_end = run.end()?;
                }
            }
            TileCodec::Dense => {
                for (target, &value) in output.cells.iter_mut().zip(cursor.take(grid.cell_count() as usize)?) {
                    *target = LocalCell::parse(value);
                }
            }
        }
        cursor.finish()?;
        output.validate(grid, material_count)?;
        Ok(output)
    }
}
