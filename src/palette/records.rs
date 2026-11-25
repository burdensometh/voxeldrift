use super::table::{Anchor, Catalog};
use crate::package::wire::{append_digest, put_u16, put_u32, verified, Cursor};
use crate::{Error, Result};

const MAGIC: &[u8; 4] = b"VXAP";
pub const MAX_PALETTE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_ANCHORS: usize = 4096;

pub fn encode_anchors(catalog: &Catalog) -> Result<Vec<u8>> {
    if catalog.len() > MAX_ANCHORS {
        return Err(Error::contract("too many material anchors"));
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(MAGIC);
    put_u32(&mut bytes, catalog.len() as u32);
    for anchor in catalog.descriptors() {
        let mut record = Vec::new();
        put_u32(&mut record, anchor.id);
        put_u32(&mut record, anchor.parent.unwrap_or(0));
        put_u16(&mut record, anchor.edits().len() as u16);
        put_u16(&mut record, 0);
        for (&slot, material) in anchor.edits() {
            record.push(slot);
            record.push(material.len() as u8);
            record.extend_from_slice(material.as_bytes());
        }
        append_digest(&mut record);
        put_u32(&mut bytes, record.len() as u32);
        bytes.extend_from_slice(&record);
        if bytes.len() > MAX_PALETTE_BYTES - 4 {
            return Err(Error::contract("material table exceeds v1 capacity"));
        }
    }
    append_digest(&mut bytes);
    Ok(bytes)
}

pub fn decode_anchors(bytes: &[u8], expected_count: u32) -> Result<Catalog> {
    if bytes.len() > MAX_PALETTE_BYTES {
        return Err(Error::format("material table exceeds v1 capacity"));
    }
    let mut table = Cursor::new(verified(bytes)?);
    table.magic(MAGIC)?;
    let count = table.u32()?;
    if count != expected_count || count as usize > MAX_ANCHORS {
        return Err(Error::format("material table anchor count disagrees with header"));
    }
    let mut anchors = Vec::with_capacity(count as usize);
    let mut previous = 0;
    for _ in 0..count {
        let length = table.u32()? as usize;
        let mut record = Cursor::new(verified(table.take(length)?)?);
        let id = record.u32()?;
        if id <= previous {
            return Err(Error::format("material anchors must be ordered by unique increasing identifiers"));
        }
        previous = id;
        let parent_id = record.u32()?;
        let parent = if parent_id == 0 { None } else { Some(parent_id) };
        let count = record.u16()?;
        record.zeros(2)?;
        let mut anchor = Anchor::new(id, parent).map_err(as_format)?;
        for _ in 0..count {
            let slot = record.byte()?;
            let length = usize::from(record.byte()?);
            let material = std::str::from_utf8(record.take(length)?)
                .map_err(|_| Error::format("invalid UTF-8 in material name"))?;
            anchor.put(slot, material).map_err(as_format)?;
        }
        record.finish()?;
        anchors.push(anchor);
    }
    table.finish()?;
    Catalog::new(anchors).map_err(as_format)
}

fn as_format(error: Error) -> Error {
    Error::format(error.to_string())
}
