use super::{Package, TileSpec};
use crate::index::MAX_TILES;
use crate::tiles::{LocalCell, Point, Tile, TileKey};
use crate::{Error, Result};
use std::collections::btree_map::Entry;
use std::io::{BufRead, Read};

const MAX_RECORD: usize = 1024;
const MAX_BUFFER_CELLS: usize = 32_000_000;
const MAX_WRITTEN_CELLS: u64 = 40_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OnRepeat {
    Reject,
    Keep,
    Replace,
}

#[derive(Clone, Debug, Default)]
pub struct IngestStats {
    pub records: u64,
    pub requested_samples: u64,
    pub new_samples: u64,
    pub matching_samples: u64,
    pub retained_samples: u64,
    pub replaced_samples: u64,
    pub new_tiles: usize,
}

struct Row<'a> {
    level: u8,
    origin: Point,
    length: u32,
    anchor: u32,
    name: &'a str,
}

impl<'a> Row<'a> {
    fn parse(record: &'a str) -> Result<Option<Self>> {
        let text = record.split('#').next().unwrap_or("");
        let mut fields = text.split_whitespace();
        let Some(level) = fields.next() else { return Ok(None) };
        let coordinates = required(&mut fields, "coordinate")?.parse()?;
        let length = parse_u32(required(&mut fields, "length")?, "length")?;
        let anchor = parse_u32(required(&mut fields, "anchor")?, "anchor")?;
        let name = required(&mut fields, "name")?;
        if fields.next().is_some() || length == 0 {
            return Err(Error::contract("row requires positive length and exactly five fields"));
        }
        let level = level.parse().map_err(|_| Error::contract("invalid survey row level"))?;
        Ok(Some(Self { level, origin: coordinates, length, anchor, name }))
    }
}

fn required<'a>(fields: &mut impl Iterator<Item = &'a str>, label: &str) -> Result<&'a str> {
    fields.next().ok_or_else(|| Error::contract(format!("survey row missing {label}")))
}

fn parse_u32(value: &str, label: &str) -> Result<u32> {
    value.parse().map_err(|_| Error::contract(format!("invalid survey row {label}")))
}

struct Ingest {
    package: Package,
    policy: OnRepeat,
    stats: IngestStats,
}

impl Ingest {
    fn touch(&mut self, key: TileKey, anchor: u32) -> Result<&mut Tile> {
        let count = self.package.tiles.len();
        let capacity = MAX_TILES.min(MAX_BUFFER_CELLS / self.package.grid.cell_count() as usize);
        let entry = match self.package.tiles.entry(key) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                if count >= capacity {
                    return Err(Error::contract("survey ingest exceeds tile capacity"));
                }
                let tile = Tile::new(self.package.grid, key, anchor)?;
                self.stats.new_tiles += 1;
                entry.insert(TileSpec { tile, codec: None })
            }
        };
        if entry.tile.anchor != anchor {
            return Err(Error::contract(format!(
                "survey anchor {anchor} disagrees with anchor {} already assigned to {key}", entry.tile.anchor
            )));
        }
        Ok(&mut entry.tile)
    }

    fn add(&mut self, row: Row<'_>) -> Result<()> {
        let grid = self.package.grid;
        let level_box = grid.level_box(row.level)?;
        let last = row.origin.checked_add(Point::new(row.length - 1, 0, 0))?;
        if !level_box.contains(row.origin) || !level_box.contains(last) {
            return Err(Error::contract("survey row is outside its sample extent"));
        }
        self.stats.requested_samples += u64::from(row.length);
        if self.stats.requested_samples > MAX_WRITTEN_CELLS {
            return Err(Error::contract("survey input exceeds sample update limit"));
        }
        let state = self.package.catalog.get(row.anchor)?.local(row.name)?;
        if state == LocalCell::Unknown {
            return Err(Error::contract("survey row must describe measured empty or measured material"));
        }
        let Point([lower, y, z]) = row.origin;
        let upper = last.0[0] + 1;
        let edge = u32::from(grid.edge);
        let mut x = lower;
        self.stats.records += 1;
        while x < upper {
            let left = Point::new(x, y, z);
            let (key, _) = grid.tile_for(row.level, left)?;
            let stop = ((key.tile.0[0] + 1) * edge).min(upper);
            let policy = self.policy;
            let mut change = RowChange::default();
            {
                let tile = self.touch(key, row.anchor)?;
                for i in x..stop {
                    let sample = Point::new(i, y, z);
                    let (_, slot) = grid.tile_for(row.level, sample)?;
                    let previous = tile.get(slot)?;
                    let outcome = change.classify(previous, state, policy, sample)?;
                    if outcome {
                        tile.set(slot, state)?;
                    }
                }
            }
            change.apply(&mut self.stats);
            x = stop;
        }
        Ok(())
    }
}

#[derive(Default)]
struct RowChange {
    new: u64,
    matching: u64,
    kept: u64,
    replaced: u64,
}

impl RowChange {
    fn classify(
        &mut self, previous: LocalCell, state: LocalCell, policy: OnRepeat, sample: Point,
    ) -> Result<bool> {
        if previous == LocalCell::Unknown {
            self.new += 1;
            return Ok(true);
        }
        if previous == state {
            self.matching += 1;
            return Ok(false);
        }
        match policy {
            OnRepeat::Reject => Err(Error::contract(format!("conflicting survey reading at {sample}"))),
            OnRepeat::Keep => {
                self.kept += 1;
                Ok(false)
            }
            OnRepeat::Replace => {
                self.replaced += 1;
                Ok(true)
            }
        }
    }

    fn apply(self, stats: &mut IngestStats) {
        stats.new_samples += self.new;
        stats.retained_samples += self.kept;
        stats.replaced_samples += self.replaced;
        stats.matching_samples += self.matching;
    }
}

pub fn ingest_rows(
    package: Package,
    mut rows: impl BufRead,
    policy: OnRepeat,
) -> Result<(Package, IngestStats)> {
    let mut state = Ingest { package, policy, stats: IngestStats::default() };
    let mut buffer = Vec::new();
    let mut line = 0;
    loop {
        buffer.clear();
        if rows.by_ref().take((MAX_RECORD + 1) as u64).read_until(b'\n', &mut buffer)? == 0 {
            break;
        }
        line += 1;
        if buffer.len() > MAX_RECORD {
            return Err(Error::contract(format!("survey line {line} has more than {MAX_RECORD} bytes")));
        }
        let text = std::str::from_utf8(&buffer)
            .map_err(|_| Error::contract(format!("survey line {line} is not UTF-8")))?;
        let outcome = Row::parse(text).and_then(|row| {
            if let Some(row) = row {
                state.add(row)?;
            }
            Ok(())
        });
        outcome.map_err(|error| Error::contract(format!("survey line {line}: {error}")))?;
    }
    Ok((state.package, state.stats))
}
