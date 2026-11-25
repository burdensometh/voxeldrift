use crate::index::Entry;
use crate::package::Archive;
use crate::palette::Catalog;
use crate::tiles::{Box3, TileKey};
use crate::{Error, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Change {
    Added,
    Removed,
    Exact,
    Relocated,
    Encoded,
    Anchor,
    Observations,
    Unverified,
}

impl Change {
    pub fn name(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Removed => "removed",
            Self::Exact => "exact",
            Self::Relocated => "relocated",
            Self::Encoded => "encoded",
            Self::Anchor => "anchor",
            Self::Observations => "observations",
            Self::Unverified => "unverified",
        }
    }
}

#[derive(Clone, Debug)]
pub struct DeltaTile {
    pub key: TileKey,
    pub change: Change,
    pub original_anchor: Option<u32>,
    pub replacement_anchor: Option<u32>,
    pub original_bytes: Option<u32>,
    pub replacement_bytes: Option<u32>,
    pub original_digest: Option<u32>,
    pub replacement_digest: Option<u32>,
    pub detail: Option<String>,
}

#[derive(Clone, Debug)]
pub struct DeltaReport {
    pub original_serial: u64,
    pub replacement_serial: u64,
    pub known_before: u64,
    pub known_after: u64,
    pub physical_before: u64,
    pub physical_after: u64,
    pub classes: BTreeMap<Change, usize>,
    pub tiles: Vec<DeltaTile>,
}

fn same_material_names(
    original: &Catalog, replacement: &Catalog, before: u32, after: u32,
) -> Result<bool> {
    let original = original.get(before)?;
    let replacement = replacement.get(after)?;
    Ok(original.entries().map(|(_, name, _)| name).eq(replacement.entries().map(|(_, name, _)| name)))
}

fn selected<R: Read + Seek>(archive: &Archive<R>, world: Option<Box3>) -> Result<BTreeSet<TileKey>> {
    let mut out = BTreeSet::new();
    for item in archive.directory.iter() {
        if let Some(world) = world {
            if archive.header.grid.tile_world_box(item.key)?.intersection(world).is_none() {
                continue;
            }
        }
        out.insert(item.key);
    }
    Ok(out)
}

fn compare_metadata<L: Read + Seek, R: Read + Seek>(
    original: &Archive<L>,
    replacement: &Archive<R>,
    before: &Entry,
    after: &Entry,
) -> Result<Change> {
    let anchors_changed = !same_material_names(&original.catalog, &replacement.catalog, before.anchor, after.anchor)?;
    let physically_incomplete = before.range().end > original.physical_len
        || after.range().end > replacement.physical_len;
    if physically_incomplete {
        return Ok(Change::Unverified);
    }
    if before.digest == after.digest && before.length == after.length && !anchors_changed {
        if before.offset == after.offset {
            return Ok(Change::Exact);
        }
        return Ok(Change::Relocated);
    }
    if anchors_changed {
        return Ok(Change::Anchor);
    }
    if before.stats != after.stats {
        return Ok(Change::Observations);
    }
    Ok(Change::Encoded)
}

fn compare_payload<L: Read + Seek, R: Read + Seek>(
    original: &mut Archive<L>,
    replacement: &mut Archive<R>,
    first: &Entry,
    second: &Entry,
    preliminary: Change,
) -> Result<(Change, Option<String>)> {
    let a = original.read_tile(first.key);
    let b = replacement.read_tile(second.key);
    let (before, after) = match (a, b) {
        (Ok(Some(a)), Ok(Some(b))) => (a, b),
        (Err(error), _) if error.is_local_damage() || error.is_budget() => {
            return Ok((Change::Unverified, Some(format!("original: {error}"))));
        }
        (_, Err(error)) if error.is_local_damage() || error.is_budget() => {
            return Ok((Change::Unverified, Some(format!("replacement: {error}"))));
        }
        (Err(error), _) | (_, Err(error)) => return Err(error),
        _ => return Err(Error::format("tile disappeared during archive comparison")),
    };
    let anchor_a = original.catalog.get(first.anchor)?;
    let anchor_b = replacement.catalog.get(second.anchor)?;
    for (slot, (&a, &b)) in before.tile.cells().iter().zip(after.tile.cells()).enumerate() {
        if anchor_a.cell(a)? != anchor_b.cell(b)? {
            let point = original.header.grid.point_for(first.key, slot as u32)?;
            return Ok((Change::Observations, Some(format!("sample={point} slot={slot}"))));
        }
    }
    let state = match preliminary {
        Change::Exact | Change::Relocated | Change::Anchor => preliminary,
        _ => Change::Encoded,
    };
    Ok((state, None))
}

pub fn delta<L: Read + Seek, R: Read + Seek>(
    original: &mut Archive<L>,
    replacement: &mut Archive<R>,
    world: Option<Box3>,
    verify: bool,
) -> Result<DeltaReport> {
    if original.header.grid != replacement.header.grid {
        return Err(Error::contract("physical delta compares archives on the same tile grid"));
    }
    let left = selected(original, world)?;
    let right = selected(replacement, world)?;
    let mut report = DeltaReport {
        original_serial: original.header.serial,
        replacement_serial: replacement.header.serial,
        known_before: 0,
        known_after: 0,
        physical_before: original.physical_len,
        physical_after: replacement.physical_len,
        classes: BTreeMap::new(),
        tiles: Vec::new(),
    };
    for &key in left.union(&right) {
        let a = original.directory.get(key).cloned();
        let b = replacement.directory.get(key).cloned();
        report.known_before += a.as_ref().map_or(0, |row| u64::from(row.stats.measured));
        report.known_after += b.as_ref().map_or(0, |row| u64::from(row.stats.measured));
        let (change, detail) = match (a.as_ref(), b.as_ref()) {
            (None, Some(_)) => (Change::Added, None),
            (Some(_), None) => (Change::Removed, None),
            (Some(a), Some(b)) => {
                let estimate = compare_metadata(original, replacement, a, b)?;
                if verify && estimate != Change::Unverified {
                    compare_payload(original, replacement, a, b, estimate)?
                } else {
                    (estimate, None)
                }
            }
            (None, None) => return Err(Error::format("delta selected an unknown key")),
        };
        *report.classes.entry(change).or_default() += 1;
        report.tiles.push(DeltaTile {
            key,
            change,
            original_anchor: a.as_ref().map(|item| item.anchor),
            replacement_anchor: b.as_ref().map(|item| item.anchor),
            original_bytes: a.as_ref().map(|item| item.length),
            replacement_bytes: b.as_ref().map(|item| item.length),
            original_digest: a.as_ref().map(|item| item.digest),
            replacement_digest: b.as_ref().map(|item| item.digest),
            detail,
        });
    }
    Ok(report)
}
