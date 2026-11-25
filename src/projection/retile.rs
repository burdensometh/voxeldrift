use crate::package::{Archive, Package};
use crate::tiles::{for_each, Box3, Grid, LocalCell, Point, Tile, TileCodec, TileKey};
use crate::{Error, Result};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek};

const MAX_OUTPUT_TILES: usize = 100_000;
const MAX_BUFFER_CELLS: usize = 32_000_000;

#[derive(Clone, Copy, Debug)]
pub struct RetileRequest {
    pub edge: u16,
    pub level: Option<u8>,
    pub codec: Option<TileCodec>,
}

#[derive(Clone, Debug)]
pub struct RetileReport {
    pub package: Package,
    pub source_tiles: usize,
    pub measured: u64,
    pub borrowed_anchors: usize,
}

struct Builder {
    grid: Grid,
    tiles: BTreeMap<TileKey, Tile>,
    known: u64,
    anchors: BTreeSet<u32>,
}

impl Builder {
    fn new(grid: Grid) -> Self {
        Self { grid, tiles: BTreeMap::new(), known: 0, anchors: BTreeSet::new() }
    }

    fn record(&mut self, level: u8, sample: Point, anchor: u32, state: LocalCell) -> Result<()> {
        if state == LocalCell::Unknown {
            return Ok(());
        }
        let (key, slot) = self.grid.tile_for(level, sample)?;
        let existing = self.tiles.len();
        let tile = match self.tiles.entry(key) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                if existing + 1 > MAX_OUTPUT_TILES
                    || (existing + 1).saturating_mul(self.grid.cell_count() as usize) > MAX_BUFFER_CELLS
                {
                    return Err(Error::contract("retile exceeds in-memory tile capacity"));
                }
                entry.insert(Tile::new(self.grid, key, anchor)?)
            }
        };
        if tile.anchor != anchor {
            return Err(Error::contract(format!(
                "output tile {key} intersects two anchors with measured material"
            )));
        }
        tile.set(slot, state)?;
        self.known += 1;
        self.anchors.insert(anchor);
        Ok(())
    }
}

fn remap(builder: &mut Builder, grid: Grid, key: TileKey, bounds: Box3, tile: &Tile) -> Result<()> {
    for_each(bounds, |point| {
        let (original, slot) = grid.tile_for(key.level, point)?;
        if original != key {
            return Err(Error::format("retile coverage left the source tile"));
        }
        builder.record(key.level, point, tile.anchor, tile.get(slot)?)
    })
}

pub fn retile<R: Read + Seek>(input: &mut Archive<R>, request: RetileRequest) -> Result<RetileReport> {
    let grid = input.header.grid;
    if let Some(level) = request.level {
        grid.scale(level)?;
    }
    let target_grid = Grid::new(grid.extent, request.edge, grid.levels)?;
    let mut builder = Builder::new(target_grid);
    let keys: Vec<_> = input.directory.iter()
        .filter(|item| request.level.is_none_or(|level| level == item.key.level))
        .map(|item| item.key)
        .collect();
    for &key in &keys {
        let verified = input.read_tile(key)?
            .ok_or_else(|| Error::format("retile lost a selected directory entry"))?;
        remap(&mut builder, grid, key, grid.tile_box(key)?, &verified.tile)?;
    }
    let mut package = Package::new(target_grid, input.header.serial, input.catalog.clone());
    for (_, item) in builder.tiles {
        package.insert(item, request.codec)?;
    }
    Ok(RetileReport {
        package, source_tiles: keys.len(), measured: builder.known, borrowed_anchors: builder.anchors.len(),
    })
}
