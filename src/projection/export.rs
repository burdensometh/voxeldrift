use super::{read_window, Coverage, ReadPolicy, Window, WindowRequest};
use crate::package::{Archive, Package};
use crate::palette::Catalog;
use crate::tiles::{for_each, Box3, Cell, Grid, LocalCell, Point, Tile, TileCodec, TileKey};
use crate::{Error, Result};
use std::collections::btree_map::Entry;
use std::collections::BTreeMap;
use std::io::{Read, Seek};

#[derive(Clone, Debug)]
pub struct CropSummary {
    pub package: Package,
    pub input_world: Box3,
    pub source_level: u8,
    pub source_digest: u64,
    pub coverage: Coverage,
    /// Tiles the tolerant read could not verify. Empty for a strict crop.
    pub faults: Vec<TileKey>,
    /// True when the crop records at least one damaged sample.
    pub damaged: bool,
}

impl CropSummary {
    /// Whether opening this crop would ever need to consult a failed region of
    /// its source. Self-contained crops never do.
    pub fn self_contained(&self) -> bool {
        self.faults.is_empty()
    }
}

/// Copy the measured samples of the window into a standalone level-zero
/// archive. A strict request (the default) rejects a damaged source. A
/// tolerant request salvages instead, recording unreadable samples as damaged.
pub fn crop<R: Read + Seek>(
    archive: &mut Archive<R>,
    request: WindowRequest,
    edge: u16,
    serial: u64,
) -> Result<CropSummary> {
    if request.policy == ReadPolicy::Tolerant {
        return salvage_crop(archive, request, edge, serial);
    }
    let window = read_window(archive, WindowRequest { policy: ReadPolicy::Strict, ..request })?;
    build_crop(window, request.level, edge, serial, Vec::new())
}

/// Salvage the readable part of a damaged window. Tiles that fail local
/// verification are skipped by the tolerant read; their unconfirmed samples
/// are recorded as damaged rather than silently dropped, so a reopened crop
/// keeps measured material and empty cells, still reports never-measured cells
/// as unknown, and reports the failed footprint as damaged.
pub fn salvage_crop<R: Read + Seek>(
    archive: &mut Archive<R>,
    request: WindowRequest,
    edge: u16,
    serial: u64,
) -> Result<CropSummary> {
    let mut window = read_window(archive, WindowRequest { policy: ReadPolicy::Tolerant, ..request })?;
    window.mark_faults();
    let faults: Vec<TileKey> = window.faults.iter().map(|fault| fault.key).collect();
    build_crop(window, request.level, edge, serial, faults)
}

fn build_crop(
    window: Window,
    source_level: u8,
    edge: u16,
    serial: u64,
    faults: Vec<TileKey>,
) -> Result<CropSummary> {
    let coverage = window.coverage();
    let source_digest = window.content_digest();
    let damaged = coverage.damaged > 0;
    if damaged && coverage.materials.len() >= usize::from(crate::tiles::DAMAGE_SYMBOL) {
        return Err(Error::contract(
            "salvage region uses every material slot, leaving none for the damage marker",
        ));
    }
    let extent = window.samples.dimensions();
    let grid = Grid::new(extent, edge, 1)?;
    let catalog = Catalog::make_flat(1, coverage.materials.keys().cloned())?;
    let root = catalog.get(1)?;
    let mut tiles = BTreeMap::new();
    for_each(window.samples, |sample| {
        let cell = window.get(sample)?;
        // Unmeasured samples stay unmeasured. Everything else is preserved,
        // including the damage marker for samples the source could not confirm.
        let local = match cell {
            Cell::Unknown => return Ok(()),
            Cell::Damaged => LocalCell::Damaged,
            other => root.local(other.name())?,
        };
        let point = Point(std::array::from_fn(|axis| sample.0[axis] - window.samples.lower.0[axis]));
        let (key, slot) = grid.tile_for(0, point)?;
        let target = match tiles.entry(key) {
            Entry::Vacant(entry) => entry.insert(Tile::new(grid, key, 1)?),
            Entry::Occupied(entry) => entry.into_mut(),
        };
        target.set(slot, local)
    })?;
    let mut package = Package::new(grid, serial, catalog);
    for (_, tile) in tiles {
        package.insert(tile, None)?;
    }
    Ok(CropSummary {
        package,
        input_world: window.world,
        source_level,
        source_digest,
        coverage,
        faults,
        damaged,
    })
}

pub fn transcode<R: Read + Seek>(
    archive: &mut Archive<R>,
    codec: Option<TileCodec>,
    levels: Option<&[u8]>,
) -> Result<Package> {
    let grid = archive.header.grid;
    if let Some(levels) = levels {
        for &level in levels {
            grid.scale(level)?;
        }
    }
    let keys: Vec<_> = archive.directory.iter().filter(|entry| {
        levels.is_none_or(|picks| picks.contains(&entry.key.level))
    }).map(|entry| entry.key).collect();
    let mut new_package = Package::new(grid, archive.header.serial, archive.catalog.clone());
    for key in keys {
        let verified = archive.read_tile(key)?
            .ok_or_else(|| Error::format("source directory changed during transcode"))?;
        new_package.insert(verified.tile, codec)?;
    }
    Ok(new_package)
}
