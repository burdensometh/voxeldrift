use super::{read_window, Coverage, ReadPolicy, WindowRequest};
use crate::package::{Archive, Package};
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
}

/// A crop keeps the source archive's grid, extent, level numbering and anchor
/// table. Every measured sample is written back at its original level
/// coordinate, so a reopened crop answers the same world coordinates as the
/// source. Slots that the cut does not cover stay unknown, including the parts
/// of a coarse tile that fall outside the cut.
pub fn crop<R: Read + Seek>(
    archive: &mut Archive<R>,
    request: WindowRequest,
    edge: u16,
    serial: u64,
) -> Result<CropSummary> {
    let source_grid = archive.header.grid;
    source_grid.scale(request.level)?;
    let grid = Grid::new(source_grid.extent, edge, source_grid.levels)?;
    let window = read_window(archive, WindowRequest { policy: ReadPolicy::Strict, ..request })?;
    let coverage = window.coverage();
    let source_digest = window.content_digest();

    let mut tiles: BTreeMap<TileKey, Tile> = BTreeMap::new();
    for_each(window.samples, |sample| {
        let cell = window.get(sample)?;
        if *cell == Cell::Unknown {
            return Ok(());
        }
        let (key, slot) = grid.tile_for(request.level, sample)?;
        // A measured window sample is backed by a stored source tile; that
        // tile's descriptor names the anchor which interprets its symbols.
        let anchor = source_anchor(archive, window.level, sample)?;
        let target = match tiles.entry(key) {
            Entry::Vacant(entry) => entry.insert(Tile::new(grid, key, anchor)?),
            Entry::Occupied(entry) => entry.into_mut(),
        };
        if target.anchor != anchor {
            return Err(Error::contract(format!(
                "crop tile {key} intersects two anchors with measured material"
            )));
        }
        let local = match cell {
            Cell::Empty => LocalCell::Empty,
            Cell::Solid(name) => archive.catalog.get(anchor)?.local(name)?,
            // Unreachable: unknown window samples are skipped above.
            Cell::Unknown => LocalCell::Unknown,
        };
        target.set(slot, local)
    })?;

    let mut package = Package::new(grid, serial, archive.catalog.clone());
    for (_, tile) in tiles {
        package.insert(tile, None)?;
    }
    Ok(CropSummary {
        package,
        input_world: window.world,
        source_level: request.level,
        source_digest,
        coverage,
    })
}

fn source_anchor<R: Read + Seek>(
    archive: &Archive<R>,
    level: u8,
    sample: Point,
) -> Result<u32> {
    let (key, _slot) = archive.header.grid.tile_for(level, sample)?;
    Ok(archive.directory.get(key)
        .ok_or_else(|| Error::format(format!("measured sample at {sample} has no source tile {key}")))?
        .anchor)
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
