use crate::package::Archive;
use crate::tiles::TileKey;
use crate::{Error, Result};
use std::io::{Read, Seek};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PrefixMismatch {
    Header,
    MaterialCatalog,
    Directory(TileKey),
    Payload(TileKey, String),
}

#[derive(Clone, Debug)]
pub struct PrefixCheck {
    pub physical_len: u64,
    pub complete_tiles: u64,
    pub first_incomplete: Option<TileKey>,
    pub earliest_unverified: u64,
    pub mismatch: Option<PrefixMismatch>,
}

pub fn check_prefix<S: Read + Seek, D: Read + Seek>(
    source: &Archive<S>,
    possible_prefix: &mut Archive<D>,
) -> Result<PrefixCheck> {
    let mut state = PrefixCheck {
        physical_len: possible_prefix.physical_len,
        complete_tiles: 0,
        first_incomplete: None,
        earliest_unverified: 0,
        mismatch: None,
    };
    if source.header != possible_prefix.header {
        state.mismatch = Some(PrefixMismatch::Header);
        return Ok(state);
    }
    if source.catalog != possible_prefix.catalog {
        state.mismatch = Some(PrefixMismatch::MaterialCatalog);
        return Ok(state);
    }
    for source_entry in source.directory.iter() {
        if possible_prefix.directory.get(source_entry.key) != Some(source_entry) {
            state.mismatch = Some(PrefixMismatch::Directory(source_entry.key));
            return Ok(state);
        }
    }
    state.earliest_unverified = source.header.body_offset;
    let physical: Vec<_> = source.directory.physical();
    for entry in physical {
        if entry.range().end > possible_prefix.physical_len {
            state.first_incomplete = Some(entry.key);
            break;
        }
        match possible_prefix.read_tile(entry.key) {
            Ok(Some(_)) => {
                state.complete_tiles += 1;
                state.earliest_unverified = entry.range().end;
            }
            Ok(None) => return Err(Error::format("prefix directory changed while reading package")),
            Err(error) if error.is_local_damage() => {
                state.mismatch = Some(PrefixMismatch::Payload(entry.key, error.to_string()));
                break;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(state)
}
