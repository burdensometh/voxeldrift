use crate::package::wire::{append_digest, put_point, put_u16, put_u32, put_u64, verified, Cursor};
use crate::palette::{MAX_ANCHORS, MAX_PALETTE_BYTES};
use crate::tiles::Grid;
use crate::{Error, Result};
use super::directory::ENTRY_BYTES;
use std::ops::Range;

const MAGIC: &[u8; 8] = b"VOXELD01";
pub const HEADER_BYTES: usize = 80;
pub const MAX_TILES: usize = 500_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Header {
    pub grid: Grid,
    pub anchor_count: u32,
    pub tile_count: u32,
    pub palette_offset: u64,
    pub directory_offset: u64,
    pub body_offset: u64,
    pub declared_end: u64,
    pub serial: u64,
    /// Local material symbol reserved for unreadable samples in a salvage
    /// crop. Zero in an ordinary archive. When set, that symbol is decoded as
    /// damaged rather than as a material, and no anchor may define it.
    pub damage_symbol: u8,
}

impl Header {
    pub fn new(grid: Grid, anchor_count: usize, tile_count: usize, palette_len: usize, serial: u64) -> Result<Self> {
        if anchor_count > MAX_ANCHORS || tile_count > MAX_TILES || palette_len > MAX_PALETTE_BYTES {
            return Err(Error::contract("too many archive records"));
        }
        let palette_offset = HEADER_BYTES as u64;
        let directory_offset = palette_offset + palette_len as u64;
        let body_offset = directory_offset + (tile_count * ENTRY_BYTES) as u64;
        Ok(Self {
            grid,
            anchor_count: anchor_count as u32,
            tile_count: tile_count as u32,
            palette_offset,
            directory_offset,
            body_offset,
            declared_end: body_offset,
            serial,
            damage_symbol: 0,
        })
    }

    pub fn has_damage(self) -> bool {
        self.damage_symbol != 0
    }

    pub fn palette_range(self) -> Range<u64> {
        self.palette_offset..self.directory_offset
    }

    pub fn directory_range(self) -> Range<u64> {
        self.directory_offset..self.body_offset
    }

    pub fn body_range(self) -> Range<u64> {
        self.body_offset..self.declared_end
    }

    pub fn encode(self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(HEADER_BYTES);
        bytes.extend_from_slice(MAGIC);
        put_u16(&mut bytes, 1);
        put_u16(&mut bytes, self.grid.edge);
        bytes.push(self.grid.levels);
        bytes.push(self.damage_symbol);
        bytes.extend_from_slice(&[0; 2]);
        put_point(&mut bytes, self.grid.extent);
        put_u32(&mut bytes, self.anchor_count);
        put_u32(&mut bytes, self.tile_count);
        put_u64(&mut bytes, self.palette_offset);
        put_u64(&mut bytes, self.directory_offset);
        put_u64(&mut bytes, self.body_offset);
        put_u64(&mut bytes, self.declared_end);
        put_u64(&mut bytes, self.serial);
        append_digest(&mut bytes);
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != HEADER_BYTES {
            return Err(Error::format("incorrect archive header length"));
        }
        let mut cursor = Cursor::new(verified(bytes)?);
        cursor.magic(MAGIC)?;
        if cursor.u16()? != 1 {
            return Err(Error::format("unsupported archive version"));
        }
        let edge = cursor.u16()?;
        let levels = cursor.byte()?;
        let damage_symbol = cursor.byte()?;
        cursor.zeros(2)?;
        let extent = cursor.point()?;
        let grid = Grid::new(extent, edge, levels).map_err(|error| Error::format(error.to_string()))?;
        let header = Self {
            grid,
            anchor_count: cursor.u32()?,
            tile_count: cursor.u32()?,
            palette_offset: cursor.u64()?,
            directory_offset: cursor.u64()?,
            body_offset: cursor.u64()?,
            declared_end: cursor.u64()?,
            serial: cursor.u64()?,
            damage_symbol,
        };
        cursor.finish()?;
        header.validate()?;
        Ok(header)
    }

    fn validate(self) -> Result<()> {
        if self.anchor_count as usize > MAX_ANCHORS || self.tile_count as usize > MAX_TILES {
            return Err(Error::format("archive record count exceeds limits"));
        }
        if self.palette_offset != HEADER_BYTES as u64 {
            return Err(Error::format("material table does not start after header"));
        }
        let Some(palette_len) = self.directory_offset.checked_sub(self.palette_offset) else {
            return Err(Error::format("material table offsets are reversed"));
        };
        if !(12..=MAX_PALETTE_BYTES as u64).contains(&palette_len) {
            return Err(Error::format("invalid material table span"));
        }
        if self.damage_symbol != 0 && self.damage_symbol != crate::tiles::DAMAGE_SYMBOL {
            return Err(Error::format("unsupported damage marker symbol"));
        }
        let directory_len = u64::from(self.tile_count) * ENTRY_BYTES as u64;
        if self.directory_offset.checked_add(directory_len) != Some(self.body_offset)
            || self.body_offset > self.declared_end
        {
            return Err(Error::format("directory or body range disagrees with header"));
        }
        Ok(())
    }
}
