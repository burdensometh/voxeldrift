use crate::tiles::{Point, TileKey};
use crate::{Error, Result};

pub fn digest(bytes: &[u8]) -> u32 {
    let mut value = 2_166_136_261u32;
    for &byte in bytes {
        value = (value ^ u32::from(byte)).wrapping_mul(16_777_619);
    }
    value
}

pub fn append_digest(bytes: &mut Vec<u8>) {
    let checksum = digest(bytes);
    put_u32(bytes, checksum);
}

pub fn verified(bytes: &[u8]) -> Result<&[u8]> {
    let end = bytes.len().checked_sub(4)
        .ok_or_else(|| Error::format("missing checksum"))?;
    let (payload, tail) = bytes.split_at(end);
    let checksum = Cursor::new(tail).u32()?;
    if digest(payload) != checksum {
        return Err(Error::format("record checksum mismatch"));
    }
    Ok(payload)
}

pub fn put_u16(bytes: &mut Vec<u8>, value: u16) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

pub fn put_u32(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

pub fn put_u64(bytes: &mut Vec<u8>, value: u64) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

pub fn put_point(bytes: &mut Vec<u8>, point: Point) {
    for value in point.0 {
        put_u32(bytes, value);
    }
}

pub fn put_key(bytes: &mut Vec<u8>, key: TileKey) {
    bytes.push(key.level);
    bytes.extend_from_slice(&[0; 3]);
    put_point(bytes, key.tile);
}

pub struct Cursor<'a> {
    data: &'a [u8],
    remaining: &'a [u8],
}

impl<'a> Cursor<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, remaining: data }
    }

    pub fn take(&mut self, length: usize) -> Result<&'a [u8]> {
        let (head, tail) = self.remaining.split_at_checked(length)
            .ok_or_else(|| Error::format(format!("short record at byte {}", self.position())))?;
        self.remaining = tail;
        Ok(head)
    }

    pub fn position(&self) -> usize {
        self.data.len() - self.remaining.len()
    }

    pub fn remaining_len(&self) -> usize {
        self.remaining.len()
    }

    pub fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }

    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    pub fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    pub fn point(&mut self) -> Result<Point> {
        Ok(Point::new(self.u32()?, self.u32()?, self.u32()?))
    }

    pub fn key(&mut self) -> Result<TileKey> {
        let level = self.byte()?;
        self.zeros(3)?;
        Ok(TileKey::new(level, self.point()?))
    }

    pub fn zeros(&mut self, length: usize) -> Result<()> {
        if self.take(length)?.iter().any(|&item| item != 0) {
            return Err(Error::format("reserved bytes must be zero"));
        }
        Ok(())
    }

    pub fn magic(&mut self, expected: &[u8]) -> Result<()> {
        if self.take(expected.len())? != expected {
            return Err(Error::format("record magic mismatch"));
        }
        Ok(())
    }

    pub fn finish(self) -> Result<()> {
        if !self.remaining.is_empty() {
            return Err(Error::format(format!("{} trailing record bytes", self.remaining.len())));
        }
        Ok(())
    }
}
