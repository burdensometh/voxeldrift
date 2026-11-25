use super::{ReadPolicy, TileFailure};
use crate::package::Archive;
use crate::tiles::{Cell, Point, TileKey};
use crate::{Error, Result};
use std::collections::BTreeMap;
use std::io::{Read, Seek};

const MAX_POINTS: usize = 500_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObservationAddress {
    pub level: u8,
    pub point: Point,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PointState {
    Found(Cell),
    Absent,
    Failed,
}

#[derive(Clone, Debug)]
pub struct PointResult {
    pub input: ObservationAddress,
    pub tile: TileKey,
    pub slot: u32,
    pub state: PointState,
}

#[derive(Clone, Debug)]
pub struct BatchRead {
    pub results: Vec<PointResult>,
    pub faults: Vec<TileFailure>,
    pub selected_tiles: usize,
    pub verified_tiles: u64,
    pub body_bytes: u64,
}

impl BatchRead {
    pub fn observed(&self) -> usize {
        self.results.iter().filter(|item| {
            matches!(&item.state, PointState::Found(cell) if cell.is_measured())
        }).count()
    }

    pub fn absent(&self) -> usize {
        self.results.iter().filter(|item| item.state == PointState::Absent).count()
    }

    pub fn unconfirmed(&self) -> usize {
        self.results.iter().filter(|item| item.state == PointState::Failed).count()
    }
}

fn fetch_groups<R: Read + Seek>(
    archive: &mut Archive<R>,
    groups: BTreeMap<TileKey, Vec<usize>>,
    results: &mut [PointResult],
    policy: ReadPolicy,
) -> Result<Vec<TileFailure>> {
    let mut faults = Vec::new();
    for (key, members) in groups {
        match archive.read_tile(key) {
            Ok(Some(tile)) => {
                let anchor = archive.catalog.get(tile.descriptor.anchor)?;
                for index in members {
                    let result = &mut results[index];
                    let local = tile.tile.get(result.slot)?;
                    result.state = PointState::Found(anchor.cell(local)?);
                }
            }
            Ok(None) => {}
            Err(error) if policy == ReadPolicy::Tolerant && error.is_local_damage() => {
                for index in members {
                    results[index].state = PointState::Failed;
                }
                faults.push(TileFailure { key, reason: error.to_string() });
            }
            Err(error) => return Err(error),
        }
    }
    Ok(faults)
}

pub fn read_points<R: Read + Seek>(
    archive: &mut Archive<R>,
    addresses: &[ObservationAddress],
    policy: ReadPolicy,
    budget: Option<u64>,
) -> Result<BatchRead> {
    if addresses.len() > MAX_POINTS {
        return Err(Error::contract("batch contains too many point addresses"));
    }
    let mut groups: BTreeMap<TileKey, Vec<usize>> = BTreeMap::new();
    let mut results = Vec::with_capacity(addresses.len());
    let grid = archive.header.grid;
    for (position, &input) in addresses.iter().enumerate() {
        let (tile, slot) = grid.tile_for(input.level, input.point)?;
        groups.entry(tile).or_default().push(position);
        results.push(PointResult { input, tile, slot, state: PointState::Absent });
    }
    let selected_tiles = groups.len();
    let before = archive.stats();
    let previous = archive.remaining_budget();
    let active = match (previous, budget) {
        (Some(outer), Some(inner)) => Some(outer.min(inner)),
        (limit, None) | (None, limit) => limit,
    };
    archive.set_body_budget(active);
    let faults = fetch_groups(archive, groups, &mut results, policy);
    let after = archive.stats();
    let body_bytes = after.body_bytes - before.body_bytes;
    archive.set_body_budget(previous.map(|value| value - body_bytes));
    Ok(BatchRead {
        results,
        faults: faults?,
        selected_tiles,
        verified_tiles: after.tiles_verified - before.tiles_verified,
        body_bytes,
    })
}
