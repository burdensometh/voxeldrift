use super::Header;
use crate::package::wire::{append_digest, put_key, put_u32, put_u64, verified, Cursor};
use crate::tiles::{Box3, TileCodec, TileKey, TileStats};
use crate::{Error, Result};
use std::collections::BTreeMap;
use std::ops::Range;

pub const ENTRY_BYTES: usize = 56;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub key: TileKey,
    pub anchor: u32,
    pub offset: u64,
    pub length: u32,
    pub digest: u32,
    pub stats: TileStats,
    pub runs: u32,
    pub codec: TileCodec,
}

impl Entry {
    pub fn range(&self) -> Range<u64> {
        self.offset..self.offset + u64::from(self.length)
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut output = Vec::with_capacity(ENTRY_BYTES);
        put_key(&mut output, self.key);
        put_u32(&mut output, self.anchor);
        put_u64(&mut output, self.offset);
        put_u32(&mut output, self.length);
        put_u32(&mut output, self.digest);
        put_u32(&mut output, self.stats.measured);
        put_u32(&mut output, self.stats.solid);
        put_u32(&mut output, self.runs);
        output.push(self.codec as u8);
        output.extend_from_slice(&[0; 3]);
        append_digest(&mut output);
        output
    }

    pub fn decode(input: &[u8], header: Header) -> Result<Self> {
        if input.len() != ENTRY_BYTES {
            return Err(Error::format("invalid directory entry length"));
        }
        let mut cursor = Cursor::new(verified(input)?);
        let key = cursor.key()?;
        let tile_box = header.grid.tile_box(key).map_err(|error| Error::format(error.to_string()))?;
        let anchor = cursor.u32()?;
        let offset = cursor.u64()?;
        let length = cursor.u32()?;
        let digest = cursor.u32()?;
        let stats = TileStats { measured: cursor.u32()?, solid: cursor.u32()? };
        let runs = cursor.u32()?;
        let codec = TileCodec::from_byte(cursor.byte()?)?;
        cursor.zeros(3)?;
        cursor.finish()?;
        let end = offset.checked_add(u64::from(length))
            .ok_or_else(|| Error::format("body range endpoint overflow"))?;
        if anchor == 0 || offset < header.body_offset || end > header.declared_end {
            return Err(Error::format(format!("{key}: invalid anchor or body range")));
        }
        if codec.body_len(header.grid.cell_count(), runs)? != length as usize
            || stats.solid > stats.measured || u64::from(stats.measured) > tile_box.count()?
        {
            return Err(Error::format(format!("{key}: impossible tile length or counters")));
        }
        Ok(Self { key, anchor, offset, length, digest, stats, runs, codec })
    }
}

#[derive(Clone, Debug)]
pub struct Directory {
    entries: BTreeMap<TileKey, Entry>,
}

impl Directory {
    pub fn get(&self, key: TileKey) -> Option<&Entry> {
        self.entries.get(&key)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Entry> {
        self.entries.values()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn select(&self, level: u8, tiles: Box3) -> impl Iterator<Item = &Entry> {
        self.entries.values().filter(move |entry| entry.key.level == level && tiles.contains(entry.key.tile))
    }

    pub fn at_level(&self, level: u8) -> impl Iterator<Item = &Entry> {
        self.entries.values().filter(move |entry| entry.key.level == level)
    }

    pub fn physical(&self) -> Vec<&Entry> {
        let mut ordered: Vec<_> = self.entries.values().collect();
        ordered.sort_unstable_by_key(|item| item.offset);
        ordered
    }

    pub fn total_body_bytes(&self) -> u64 {
        self.entries.values().map(|entry| u64::from(entry.length)).sum()
    }
}

pub fn decode_directory(bytes: &[u8], header: Header) -> Result<Directory> {
    if bytes.len() != header.tile_count as usize * ENTRY_BYTES {
        return Err(Error::format("physical directory length disagrees with header"));
    }
    let mut entries = BTreeMap::new();
    let mut max_key = None;
    for row in bytes.chunks_exact(ENTRY_BYTES) {
        let entry = Entry::decode(row, header)?;
        if max_key.is_some_and(|previous| previous >= entry.key) {
            return Err(Error::format(format!("unordered or duplicate directory key {}", entry.key)));
        }
        max_key = Some(entry.key);
        entries.insert(entry.key, entry);
    }
    let directory = Directory { entries };
    let mut next_offset = header.body_offset;
    for entry in directory.physical() {
        if entry.offset != next_offset {
            return Err(Error::format(format!("noncontiguous physical body at {}", entry.key)));
        }
        next_offset = entry.range().end;
    }
    if next_offset != header.declared_end {
        return Err(Error::format("directory does not account for entire declared body"));
    }
    Ok(directory)
}
