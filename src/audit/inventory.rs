use crate::package::Archive;
use crate::{Error, Result};
use std::collections::BTreeMap;
use std::io::{Read, Seek};

#[derive(Clone, Debug, Default)]
pub struct LevelUse {
    pub tiles: u64,
    pub dense: u64,
    pub runs: u64,
    pub measured: u64,
    pub solid: u64,
    pub body_bytes: u64,
    pub missing_body_bytes: u64,
}

#[derive(Clone, Debug, Default)]
pub struct AnchorUse {
    pub direct_tiles: u64,
    pub chain_memberships: u64,
    pub materials: usize,
    pub definitions: usize,
    pub earliest_level: Option<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct Inventory {
    pub levels: BTreeMap<u8, LevelUse>,
    pub anchors: BTreeMap<u32, AnchorUse>,
    pub declared_body_bytes: u64,
    pub complete: bool,
}

pub fn inventory<R: Read + Seek>(archive: &Archive<R>) -> Result<Inventory> {
    let mut inventory = Inventory {
        complete: archive.is_complete(),
        declared_body_bytes: archive.directory.total_body_bytes(),
        ..Inventory::default()
    };
    for level in 0..archive.header.grid.levels {
        inventory.levels.insert(level, LevelUse::default());
    }
    for descriptor in archive.catalog.descriptors() {
        let resolved = archive.catalog.get(descriptor.id)?;
        inventory.anchors.insert(descriptor.id, AnchorUse {
            materials: resolved.len(),
            definitions: descriptor.edits().len(),
            ..AnchorUse::default()
        });
    }
    for record in archive.directory.iter() {
        let level = inventory.levels.get_mut(&record.key.level)
            .ok_or_else(|| Error::format("directory level outside inventory"))?;
        level.tiles += 1;
        match record.codec {
            crate::tiles::TileCodec::Runs => level.runs += 1,
            crate::tiles::TileCodec::Dense => level.dense += 1,
        }
        level.measured += u64::from(record.stats.measured);
        level.solid += u64::from(record.stats.solid);
        level.body_bytes += u64::from(record.length);
        let range = record.range();
        level.missing_body_bytes += range.end - range.start.max(archive.physical_len).min(range.end);
        let direct = inventory.anchors.get_mut(&record.anchor)
            .ok_or_else(|| Error::format("directory anchor outside inventory"))?;
        direct.direct_tiles += 1;
        direct.earliest_level = Some(direct.earliest_level.map_or(record.key.level, |level| level.min(record.key.level)));
        for ancestor in archive.catalog.get(record.anchor)?.chain() {
            let member = inventory.anchors.get_mut(ancestor)
                .ok_or_else(|| Error::format("anchor ancestry outside inventory"))?;
            member.chain_memberships += 1;
        }
    }
    Ok(inventory)
}
