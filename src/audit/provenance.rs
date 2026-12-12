use crate::octants::sample_world;
use crate::package::Archive;
use crate::tiles::{for_each, Box3, LocalCell, TileKey};
use crate::{Error, Result};
use std::collections::BTreeMap;
use std::io::{Read, Seek};

const MAX_PROVENANCE_CELLS: u64 = 2_000_000;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Definition {
    pub material: String,
    pub slot: u8,
    pub declared_by: u32,
}

#[derive(Clone, Debug, Default)]
pub struct DefinitionUse {
    pub cells: u64,
    pub world_volume: u64,
    pub levels: BTreeMap<u8, u64>,
    pub tiles: usize,
}

#[derive(Clone, Debug)]
pub struct MaterialTrace {
    pub serial: u64,
    pub level: u8,
    pub requested: Box3,
    pub covered: Box3,
    pub body_bytes: u64,
    pub verified_tiles: u64,
    pub referenced_anchors: BTreeMap<u32, u64>,
    pub definitions: BTreeMap<Definition, DefinitionUse>,
    pub empty_volume: u64,
    pub unmeasured_volume: u64,
}

impl MaterialTrace {
    fn record(&mut self, definition: Definition, items: DefinitionUse) {
        let summary = self.definitions.entry(definition).or_default();
        summary.cells += items.cells;
        summary.world_volume += items.world_volume;
        summary.tiles += 1;
        *summary.levels.entry(self.level).or_default() += items.cells;
    }

    pub fn occupied_volume(&self) -> u64 {
        self.definitions.values().map(|info| info.world_volume).sum()
    }

    pub fn total_volume(&self) -> u64 {
        self.empty_volume + self.unmeasured_volume + self.occupied_volume()
    }
}

fn charge(prior: u64, additional: u64) -> Result<u64> {
    prior.checked_add(additional).ok_or_else(|| Error::contract("provenance volume overflow"))
}

pub fn material_trace<R: Read + Seek>(archive: &mut Archive<R>, level: u8, requested: Box3) -> Result<MaterialTrace> {
    let grid = archive.header.grid;
    let covered = grid.world_box()?.intersection(requested)
        .ok_or_else(|| Error::contract("provenance request does not intersect the archive"))?;
    let samples = grid.samples_for(level, covered)?;
    let total = covered.count()?;
    if samples.count()? > MAX_PROVENANCE_CELLS {
        return Err(Error::contract("provenance window exceeds sample capacity"));
    }
    let before = archive.stats();
    let mut trace = MaterialTrace {
        serial: archive.header.serial,
        level,
        requested,
        covered,
        body_bytes: 0,
        verified_tiles: 0,
        referenced_anchors: BTreeMap::new(),
        definitions: BTreeMap::new(),
        empty_volume: 0,
        unmeasured_volume: 0,
    };
    for key in archive.tile_keys(level, samples)? {
        let tile = archive.read_tile(key)?.ok_or_else(|| Error::format("provenance tile missing"))?;
        let anchor = archive.catalog.get(tile.descriptor.anchor)?;
        let tile_cells = grid.tile_box(key)?.intersection(samples)
            .ok_or_else(|| Error::format("provenance selection does not intersect its tile"))?;
        let mut definitions = BTreeMap::<Definition, DefinitionUse>::new();
        for_each(tile_cells, |coordinate| {
            let (_, slot) = grid.tile_for(level, coordinate)?;
            let footprint = sample_world(grid, coordinate, level)?.intersection(covered)
                .ok_or_else(|| Error::format("sample footprint lies outside provenance region"))?;
            let volume = footprint.count()?;
            match tile.tile.get(slot)? {
                LocalCell::Empty => trace.empty_volume = charge(trace.empty_volume, volume)?,
                LocalCell::Unknown | LocalCell::Damaged => {}
                LocalCell::Material(slot) => {
                    let def = Definition {
                        material: anchor.name(slot)?.to_owned(),
                        slot,
                        declared_by: anchor.source(slot)?,
                    };
                    let info = definitions.entry(def).or_default();
                    info.world_volume = charge(info.world_volume, volume)?;
                    info.cells += 1;
                    *trace.referenced_anchors.entry(anchor.id).or_default() += 1;
                }
            }
            Ok(())
        })?;
        for (def, usage) in definitions {
            trace.record(def, usage);
        }
    }
    trace.unmeasured_volume = total.checked_sub(trace.empty_volume + trace.occupied_volume())
        .ok_or_else(|| Error::format("provenance area exceeds the requested volume"))?;
    let after = archive.stats();
    trace.body_bytes = after.body_bytes - before.body_bytes;
    trace.verified_tiles = after.tiles_verified - before.tiles_verified;
    Ok(trace)
}

#[derive(Clone, Debug)]
pub struct AnchorLineage {
    pub anchor_id: u32,
    pub reaches: Vec<u32>,
    pub tiles: Vec<TileKey>,
    pub direct: bool,
}

pub fn propagated_anchors<R: Read + Seek>(
    archive: &Archive<R>,
    root: u32,
    level: Option<u8>,
) -> Result<Vec<AnchorLineage>> {
    archive.catalog.get(root)?;
    if let Some(level) = level {
        archive.header.grid.scale(level)?;
    }
    let mut traces = BTreeMap::new();
    for descriptor in archive.catalog.descriptors() {
        let anchor = archive.catalog.get(descriptor.id)?;
        let Some(start) = anchor.chain().iter().position(|&anchor| anchor == root) else { continue };
        traces.insert(anchor.id, AnchorLineage {
            anchor_id: anchor.id,
            reaches: anchor.chain()[start..].to_vec(),
            tiles: Vec::new(),
            direct: anchor.id == root,
        });
    }
    for entry in archive.directory.iter() {
        if level.is_some_and(|level| entry.key.level != level) {
            continue;
        }
        if let Some(trace) = traces.get_mut(&entry.anchor) {
            trace.tiles.push(entry.key);
        }
    }
    Ok(traces.into_values().collect())
}
