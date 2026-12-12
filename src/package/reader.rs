use super::meter::{IoStats, Meter, ReadCost};
use super::wire::digest;
use crate::index::{decode_directory, Directory, Entry, Header, HEADER_BYTES};
use crate::palette::{decode_anchors, Catalog};
use crate::tiles::{Box3, Cell, Point, Tile, TileKey};
use crate::{Error, Result};
use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;

pub struct Archive<R> {
    reader: Meter<R>,
    pub header: Header,
    pub directory: Directory,
    pub catalog: Catalog,
    pub physical_len: u64,
}

#[derive(Clone, Debug)]
pub struct VerifiedTile {
    pub descriptor: Entry,
    pub tile: Tile,
}

impl Archive<File> {
    pub fn open_path(path: impl AsRef<Path>) -> Result<Self> {
        Self::open(File::open(path)?)
    }
}

impl<R: Read + Seek> Archive<R> {
    pub fn open(reader: R) -> Result<Self> {
        let (mut source, physical_len) = Meter::new(reader)?;
        let bytes = source.read_at(0..HEADER_BYTES as u64, ReadCost::Metadata)?;
        let header = Header::decode(&bytes)?;
        if physical_len < header.body_offset {
            return Err(Error::format("physical file ends inside archive metadata"));
        }
        if physical_len > header.declared_end {
            return Err(Error::format("physical file extends beyond declared archive"));
        }
        let palette = source.read_at(header.palette_range(), ReadCost::Metadata)?;
        let catalog = decode_anchors(&palette, header.anchor_count)?;
        let directory = source.read_at(header.directory_range(), ReadCost::Metadata)?;
        let directory = decode_directory(&directory, header)?;
        for entry in directory.iter() {
            let anchor = catalog.get(entry.anchor)?;
            if header.has_damage() && anchor.len() >= usize::from(crate::tiles::DAMAGE_SYMBOL) {
                return Err(Error::format(format!(
                    "tile {} uses anchor {} with a material slot reserved for damage",
                    entry.key, entry.anchor
                )));
            }
        }
        Ok(Self { reader: source, header, directory, catalog, physical_len })
    }

    pub fn into_inner(self) -> R {
        self.reader.inner()
    }

    pub fn stats(&self) -> IoStats {
        self.reader.stats
    }

    pub fn set_body_budget(&mut self, limit: Option<u64>) {
        self.reader.remaining = limit;
    }

    pub fn remaining_budget(&self) -> Option<u64> {
        self.reader.remaining
    }

    pub fn is_complete(&self) -> bool {
        self.header.declared_end == self.physical_len
    }

    /// True when this archive records samples whose payload could not be
    /// verified at the time it was written (a salvage crop).
    pub fn has_damage(&self) -> bool {
        self.header.has_damage()
    }

    pub fn tile_keys(&self, level: u8, samples: Box3) -> Result<Vec<TileKey>> {
        let tiles = self.header.grid.tiles_for(level, samples)?;
        Ok(self.directory.select(level, tiles).map(|entry| entry.key).collect())
    }

    pub fn read_tile(&mut self, key: TileKey) -> Result<Option<VerifiedTile>> {
        let Some(descriptor) = self.directory.get(key).cloned() else { return Ok(None) };
        let data = self.reader.read_at(descriptor.range(), ReadCost::Body)?;
        if digest(&data) != descriptor.digest {
            return Err(Error::format(format!("tile {key} payload checksum mismatch")));
        }
        let resolved = self.catalog.get(descriptor.anchor)?;
        let tile = Tile::decode_with_damage(
            self.header.grid,
            key,
            descriptor.anchor,
            descriptor.codec,
            descriptor.runs,
            resolved.len(),
            self.header.has_damage(),
            &data,
        )?;
        if tile.stats() != descriptor.stats {
            return Err(Error::format(format!("tile {key} counters disagree with payload")));
        }
        self.reader.stats.tiles_verified += 1;
        Ok(Some(VerifiedTile { descriptor, tile }))
    }

    pub fn locate(&mut self, level: u8, sample: Point) -> Result<Cell> {
        let (key, slot) = self.header.grid.tile_for(level, sample)?;
        let Some(tile) = self.read_tile(key)? else { return Ok(Cell::Unknown) };
        let local = tile.tile.get(slot)?;
        self.catalog.get(tile.descriptor.anchor)?.cell(local)
    }
}
