use crate::package::{Archive, IoStats};
use crate::tiles::{Box3, TileKey};
use crate::{Error, Result};
use std::io::{Read, Seek};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Verification {
    Physical,
    Payload,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    Truncated,
    Invalid,
    Budget,
}

impl Failure {
    pub fn name(self) -> &'static str {
        match self {
            Self::Truncated => "truncated",
            Self::Invalid => "invalid",
            Self::Budget => "budget",
        }
    }
}

#[derive(Clone, Debug)]
pub struct TileHealth {
    pub key: TileKey,
    pub bounds: Box3,
    pub anchor: u32,
    pub offset: u64,
    pub length: u32,
    pub measured: u32,
    pub solid: u32,
    pub digest: u32,
    pub payload_verified: bool,
    pub failure: Option<(Failure, String)>,
}

impl TileHealth {
    pub fn status(&self) -> &'static str {
        match self.failure.as_ref() {
            Some((kind, _)) => kind.name(),
            None if self.payload_verified => "verified",
            None => "indexed",
        }
    }
}

#[derive(Clone, Debug)]
pub struct AuditReport {
    pub serial: u64,
    pub declared_end: u64,
    pub physical_len: u64,
    pub rows: Vec<TileHealth>,
    pub stats: IoStats,
}

impl AuditReport {
    pub fn failed(&self) -> usize {
        self.rows.iter().filter(|row| row.failure.is_some()).count()
    }

    pub fn verified(&self) -> usize {
        self.rows.iter().filter(|row| row.payload_verified).count()
    }

    pub fn total_measured(&self) -> u64 {
        self.rows.iter().filter(|row| row.payload_verified).map(|row| u64::from(row.measured)).sum()
    }
}

pub fn audit<R: Read + Seek>(
    archive: &mut Archive<R>,
    level: Option<u8>,
    world: Option<Box3>,
    verification: Verification,
) -> Result<AuditReport> {
    let grid = archive.header.grid;
    if let Some(level) = level {
        grid.scale(level)?;
    }
    let mut chosen = Vec::new();
    for entry in archive.directory.physical() {
        if level.is_some_and(|level| entry.key.level != level) {
            continue;
        }
        let bounds = grid.tile_world_box(entry.key)?;
        if world.is_none_or(|region| region.intersection(bounds).is_some()) {
            chosen.push((entry.clone(), bounds));
        }
    }
    let mut rows = Vec::with_capacity(chosen.len());
    for (entry, bounds) in chosen {
        let mut row = TileHealth {
            key: entry.key,
            bounds,
            anchor: entry.anchor,
            offset: entry.offset,
            length: entry.length,
            measured: entry.stats.measured,
            solid: entry.stats.solid,
            digest: entry.digest,
            payload_verified: false,
            failure: None,
        };
        if entry.range().end > archive.physical_len {
            row.failure = Some((Failure::Truncated, "declared end exceeds physical file".to_owned()));
        } else if verification == Verification::Payload {
            match archive.read_tile(entry.key) {
                Ok(Some(_)) => row.payload_verified = true,
                Ok(None) => return Err(Error::format("directory changed while auditing")),
                Err(error) if error.is_local_damage() => {
                    row.failure = Some((Failure::Invalid, error.to_string()));
                }
                Err(error) if error.is_budget() => {
                    row.failure = Some((Failure::Budget, error.to_string()));
                }
                Err(error) => return Err(error),
            }
        }
        rows.push(row);
    }
    Ok(AuditReport { serial: archive.header.serial, declared_end: archive.header.declared_end, physical_len: archive.physical_len, rows, stats: archive.stats() })
}
