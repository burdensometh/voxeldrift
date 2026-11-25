use crate::package::Archive;
use crate::tiles::{Box3, TileKey};
use crate::{Error, Result};
use std::io::{Read, Seek};
use std::ops::Range;

const MAX_MERGE_DISTANCE: u64 = 1 << 20;

#[derive(Clone, Copy, Debug)]
pub struct LayoutRequest {
    pub level: Option<u8>,
    pub world: Option<Box3>,
    pub alignment: u64,
    pub max_gap: u64,
}

impl LayoutRequest {
    pub fn new(level: Option<u8>, world: Option<Box3>, alignment: u64, max_gap: u64) -> Result<Self> {
        if !(1..=MAX_MERGE_DISTANCE).contains(&alignment) || !alignment.is_power_of_two()
            || max_gap > MAX_MERGE_DISTANCE
        {
            return Err(Error::contract("range alignment and merge distance outside layout limits"));
        }
        Ok(Self { level, world, alignment, max_gap })
    }
}

#[derive(Clone, Debug)]
pub struct Extent {
    pub range: Range<u64>,
    pub useful: u64,
    pub tile_keys: Vec<TileKey>,
    pub physical: u64,
}

#[derive(Clone, Debug)]
pub struct LayoutReport {
    pub extents: Vec<Extent>,
    pub selected_tiles: usize,
    pub useful_bytes: u64,
    pub planned_bytes: u64,
    pub physically_present: u64,
    pub declared_end: u64,
    pub physical_end: u64,
}

impl LayoutReport {
    pub fn waste_bytes(&self) -> u64 {
        self.planned_bytes - self.useful_bytes
    }

    pub fn missing_bytes(&self) -> u64 {
        self.planned_bytes - self.physically_present
    }
}

fn rounded_range(range: Range<u64>, slab: Range<u64>, alignment: u64) -> Result<Range<u64>> {
    let mask = alignment - 1;
    let lower = (range.start & !mask).max(slab.start);
    let upper = range.end.checked_add(mask)
        .ok_or_else(|| Error::contract("aligned extent endpoint overflow"))?;
    Ok(lower..(upper & !mask).min(slab.end))
}

fn present_bytes(range: &Range<u64>, physical_end: u64) -> u64 {
    range.end.min(physical_end).saturating_sub(range.start)
}

fn extent_add(
    target: &mut Vec<Extent>,
    physical_end: u64,
    candidate: Range<u64>,
    key: TileKey,
    length: u32,
    gap: u64,
) {
    if let Some(previous) = target.last_mut() {
        if candidate.start.saturating_sub(previous.range.end) <= gap {
            previous.range.end = previous.range.end.max(candidate.end);
            previous.tile_keys.push(key);
            previous.useful += u64::from(length);
            previous.physical = present_bytes(&previous.range, physical_end);
            return;
        }
    }
    let physical = present_bytes(&candidate, physical_end);
    target.push(Extent {
        range: candidate,
        useful: u64::from(length),
        tile_keys: vec![key],
        physical,
    });
}

pub fn layout<R: Read + Seek>(archive: &Archive<R>, request: LayoutRequest) -> Result<LayoutReport> {
    let request = LayoutRequest::new(request.level, request.world, request.alignment, request.max_gap)?;
    let grid = archive.header.grid;
    if let Some(level) = request.level {
        grid.scale(level)?;
    }
    let mut extents = Vec::new();
    let mut useful_bytes = 0;
    let mut selected_tiles = 0;
    for entry in archive.directory.physical() {
        if request.level.is_some_and(|level| level != entry.key.level) {
            continue;
        }
        if let Some(world) = request.world {
            if grid.tile_world_box(entry.key)?.intersection(world).is_none() {
                continue;
            }
        }
        selected_tiles += 1;
        useful_bytes += u64::from(entry.length);
        let span = rounded_range(entry.range(), archive.header.body_range(), request.alignment)?;
        extent_add(&mut extents, archive.physical_len, span, entry.key, entry.length, request.max_gap);
    }
    let mut planned_bytes = 0;
    let mut physically_present = 0;
    for extent in &extents {
        let span = extent.range.end - extent.range.start;
        if extent.useful > span {
            return Err(Error::format("range plan accounts for more bytes than covered range"));
        }
        planned_bytes += span;
        physically_present += extent.physical;
    }
    Ok(LayoutReport {
        extents,
        selected_tiles,
        useful_bytes,
        planned_bytes,
        physically_present,
        declared_end: archive.header.declared_end,
        physical_end: archive.physical_len,
    })
}
