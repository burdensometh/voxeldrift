use super::{read_window, Coverage, ReadPolicy, WindowRequest};
use crate::package::{Archive, Package};
use crate::palette::Catalog;
use crate::tiles::{for_each, Box3, Cell, Grid, Point, Tile, TileCodec};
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
    /// The level used to fill coarse gaps, or `None` when the crop is copied verbatim.
    pub backfill_level: Option<u8>,
    pub coverage: Coverage,
}

pub fn crop<R: Read + Seek>(
    archive: &mut Archive<R>,
    request: WindowRequest,
    edge: u16,
    serial: u64,
) -> Result<CropSummary> {
    let window = read_window(archive, WindowRequest { policy: ReadPolicy::Strict, ..request })?;
    let coverage = window.coverage();
    let source_digest = window.content_digest();
    let extent = window.samples.dimensions();
    let grid = Grid::new(extent, edge, 1)?;
    let catalog = Catalog::make_flat(1, coverage.materials.keys().cloned())?;
    let root = catalog.get(1)?;
    let mut tiles = BTreeMap::new();
    for_each(window.samples, |sample| {
        let cell = window.get(sample)?;
        if *cell == Cell::Unknown {
            return Ok(());
        }
        let point = Point(std::array::from_fn(|axis| sample.0[axis] - window.samples.lower.0[axis]));
        let (key, slot) = grid.tile_for(0, point)?;
        let target = match tiles.entry(key) {
            Entry::Vacant(entry) => entry.insert(Tile::new(grid, key, 1)?),
            Entry::Occupied(entry) => entry.into_mut(),
        };
        target.set(slot, root.local(cell.name())?)
    })?;
    let mut package = Package::new(grid, serial, catalog);
    for (_, tile) in tiles {
        package.insert(tile, None)?;
    }
    Ok(CropSummary {
        package,
        input_world: window.world,
        source_level: request.level,
        source_digest,
        backfill_level: request.backfill,
        coverage,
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
