use crate::package::Archive;
use crate::projection::{read_window, ReadPolicy, WindowRequest};
use crate::tiles::{for_each, Box3, Cell, Grid, Point, TileKey};
use crate::{Error, Result};
use std::io::{Read, Seek};

#[derive(Clone, Debug)]
pub struct DamageReport {
    /// True when the archive header reserves a symbol for damaged samples,
    /// i.e. it is a salvage crop that may store unreadable cells.
    pub declared: bool,
    /// Cells reported as damaged inside the requested window.
    pub damaged: u64,
    /// Cells the source never measured inside the window.
    pub unknown: u64,
    /// Cells confirmed measured (empty or material) inside the window.
    pub measured: u64,
    /// Smallest half-open world box enclosing every damaged cell and every
    /// failed source tile that intersects the window. None when clean.
    pub footprint: Option<Box3>,
    /// Source tiles whose payload could not be read with a tolerant policy.
    /// Empty means reading this window never consults a failed region.
    pub faults: Vec<TileKey>,
}

impl DamageReport {
    /// True when this window touches no damaged sample and no failed tile, so
    /// it can be read without approaching the failure.
    pub fn clean(&self) -> bool {
        self.damaged == 0 && self.faults.is_empty()
    }
}

pub fn damage<R: Read + Seek>(
    archive: &mut Archive<R>,
    request: WindowRequest,
) -> Result<DamageReport> {
    let declared = archive.has_damage();
    let window = read_window(archive, WindowRequest { policy: ReadPolicy::Tolerant, ..request })?;
    let grid = archive.header.grid;
    let scale = grid.scale(window.level)?;
    let mut damaged = 0u64;
    let mut unknown = 0u64;
    let mut measured = 0u64;
    let mut footprint: Option<Box3> = None;
    for_each(window.samples, |point| {
        let index = window.samples.linear(point).expect("box walk stays inside samples");
        match &window.cells()[index] {
            Cell::Damaged => {
                damaged += 1;
                include(&mut footprint, point, scale)?;
            }
            Cell::Unknown => unknown += 1,
            _ => measured += 1,
        }
        Ok(())
    })?;
    let faults: Vec<TileKey> = window.faults.iter().map(|fault| fault.key).collect();
    for key in &faults {
        let samples = grid.tile_box(*key)?;
        let Some(overlap) = samples.intersection(window.samples) else { continue };
        include(&mut footprint, overlap.lower, scale)?;
        include(&mut footprint, Point(overlap.upper.0.map(|value| value - 1)), scale)?;
    }
    Ok(DamageReport { declared, damaged, unknown, measured, footprint, faults })
}

fn include(footprint: &mut Option<Box3>, sample: Point, scale: u32) -> Result<()> {
    let lower = sample.multiply(scale)?;
    let next = sample.checked_add(Point([1; 3]))?.multiply(scale)?;
    let cell = Box3::new(lower, next).map_err(|_| Error::format("damage footprint overflow"))?;
    *footprint = Some(match footprint.take() {
        Some(existing) => existing.union(cell)?,
        None => cell,
    });
    Ok(())
}

/// Map a world box onto the archive's level grid, for callers that want to
/// ask whether a read overlaps the known damage footprint.
pub fn overlaps_damage(grid: Grid, level: u8, footprint: Option<Box3>, world: Box3) -> Result<bool> {
    let Some(footprint) = footprint else { return Ok(false) };
    let samples = grid.samples_for(level, world)?;
    let scaled = samples.scaled(grid.scale(level)?)?;
    Ok(scaled.intersection(footprint).is_some())
}
