use super::{Package, TileSpec};
use crate::palette::{Anchor, Catalog};
use crate::tiles::{Box3, Grid, LocalCell, Point, Run, Tile, TileCodec, TileKey};
use crate::{Error, Result};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;

const MAX_LINE: usize = 4096;
const MAX_SOURCE_CELLS: usize = 32_000_000;
const MAX_DIRECTIVES: u64 = 4_000_000;

struct TileDraft {
    tile: Tile,
    codec: Option<TileCodec>,
    edits: Vec<Edit>,
}

enum Edit {
    Point(Point, String),
    Fill(Box3, String),
    Run(u32, u32, String),
}

struct Draft {
    grid: Option<(Grid, u64)>,
    anchor: Option<Anchor>,
    tile: Option<TileDraft>,
    anchors: Vec<Anchor>,
    tiles: Vec<TileDraft>,
    operations: u64,
}

impl Draft {
    fn new() -> Self {
        Self {
            grid: None,
            anchor: None,
            tile: None,
            anchors: Vec::new(),
            tiles: Vec::new(),
            operations: 0,
        }
    }

    fn active_grid(&self) -> Result<Grid> {
        self.grid.map(|(grid, _)| grid).ok_or_else(|| Error::contract("start with a volume declaration"))
    }

    fn record(&mut self, input: &str) -> Result<()> {
        let line = input.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            return Ok(());
        }
        self.operations += 1;
        if self.operations > MAX_DIRECTIVES {
            return Err(Error::contract("source exceeds directive capacity"));
        }
        let mut words = line.split_whitespace();
        let kind = words.next().expect("nonempty directive");
        let args: Vec<_> = words.collect();
        if self.anchor.is_some() {
            return self.anchor_record(kind, &args);
        }
        if self.tile.is_some() {
            return self.tile_record(kind, &args);
        }
        match (kind, args.as_slice()) {
            ("volume", [extent, edge, levels, serial]) => {
                if self.grid.is_some() {
                    return Err(Error::contract("volume declaration must be unique"));
                }
                let grid = Grid::new(extent.parse()?, number(edge, "edge")?, number(levels, "level count")?)?;
                self.grid = Some((grid, number(serial, "serial")?));
            }
            ("anchor", [id, parent]) => {
                self.active_grid()?;
                if !self.tiles.is_empty() {
                    return Err(Error::contract("declare anchors before tiles"));
                }
                if self.anchors.len() >= crate::palette::MAX_ANCHORS {
                    return Err(Error::contract("source exceeds anchor capacity"));
                }
                let parent = match *parent {
                    "-" => None,
                    number_text => Some(number(number_text, "parent anchor")?),
                };
                self.anchor = Some(Anchor::new(number(id, "anchor")?, parent)?);
            }
            ("tile", [key, anchor, codec]) => {
                let grid = self.active_grid()?;
                let tile_limit = crate::index::MAX_TILES.min(MAX_SOURCE_CELLS / grid.cell_count() as usize);
                if self.tiles.len() >= tile_limit {
                    return Err(Error::contract("source exceeds in-memory tile capacity"));
                }
                let codec = match *codec {
                    "runs" => Some(TileCodec::Runs),
                    "dense" => Some(TileCodec::Dense),
                    "auto" => None,
                    _ => return Err(Error::contract("tile codec must be auto, runs or dense")),
                };
                let tile = Tile::new(grid, key.parse::<TileKey>()?, number(anchor, "anchor")?)?;
                self.tile = Some(TileDraft { tile, codec, edits: Vec::new() });
            }
            _ => return Err(Error::contract(format!("invalid directive {kind} or argument count"))),
        }
        Ok(())
    }

    fn anchor_record(&mut self, kind: &str, args: &[&str]) -> Result<()> {
        match (kind, args) {
            ("material", [slot, name]) => self.anchor.as_mut().unwrap().put(number(slot, "material slot")?, *name),
            ("end", []) => {
                self.anchors.push(self.anchor.take().unwrap());
                Ok(())
            }
            _ => Err(Error::contract("expected material slot name, or end")),
        }
    }

    fn tile_record(&mut self, kind: &str, args: &[&str]) -> Result<()> {
        let pending = self.tile.as_mut().unwrap();
        let operation = match (kind, args) {
            ("set", [point, material]) => Edit::Point(point.parse()?, (*material).to_owned()),
            ("fill", [bounds, material]) => Edit::Fill(bounds.parse()?, (*material).to_owned()),
            ("run", [start, count, material]) => Edit::Run(number(start, "run start")?, number(count, "run length")?, (*material).to_owned()),
            ("end", []) => {
                self.tiles.push(self.tile.take().unwrap());
                return Ok(());
            }
            _ => return Err(Error::contract("expected set, fill, run or end")),
        };
        pending.edits.push(operation);
        Ok(())
    }

    fn finish(self) -> Result<Package> {
        let (grid, serial) = self.grid.ok_or_else(|| Error::contract("missing volume declaration"))?;
        if self.anchor.is_some() || self.tile.is_some() {
            return Err(Error::contract("unterminated anchor or tile declaration"));
        }
        let catalog = Catalog::new(self.anchors)?;
        let mut package = Package::new(grid, serial, catalog);
        for mut draft in self.tiles {
            let anchor = package.catalog.get(draft.tile.anchor)?;
            let tile_box = grid.tile_box(draft.tile.key)?;
            for edit in draft.edits {
                match edit {
                    Edit::Point(point, material) => draft.tile.set_point(grid, point, local_cell(anchor, &material)?)?,
                    Edit::Fill(bounds, material) => {
                        if !tile_box.contains_box(bounds) {
                            return Err(Error::contract(format!("fill {bounds} exceeds tile {}", draft.tile.key)));
                        }
                        draft.tile.fill(grid, bounds, local_cell(anchor, &material)?)?;
                    }
                    Edit::Run(start, count, material) => {
                        draft.tile.apply_run(Run { start, count, cell: local_cell(anchor, &material)? })?;
                    }
                }
            }
            package.insert(draft.tile, draft.codec)?;
        }
        Ok(package)
    }
}

fn number<T: std::str::FromStr>(text: &str, label: &str) -> Result<T> {
    text.parse().map_err(|_| Error::contract(format!("invalid {label} {text:?}")))
}

fn local_cell(anchor: &crate::palette::ResolvedAnchor, material: &str) -> Result<crate::tiles::LocalCell> {
    if material == "damaged" {
        return Ok(crate::tiles::LocalCell::Damaged);
    }
    anchor.local(material)
}

pub fn parse_volume(mut input: impl BufRead) -> Result<Package> {
    let mut draft = Draft::new();
    let mut number = 0;
    let mut line = Vec::new();
    loop {
        line.clear();
        let mut limited = input.by_ref().take((MAX_LINE + 1) as u64);
        let read = limited.read_until(b'\n', &mut line)?;
        if read == 0 {
            break;
        }
        number += 1;
        if read > MAX_LINE {
            return Err(Error::contract(format!("line {number}: directive exceeds {MAX_LINE} bytes")));
        }
        let input_line = std::str::from_utf8(&line)
            .map_err(|_| Error::contract(format!("line {number}: source must be UTF-8")))?;
        draft.record(input_line)
            .map_err(|error| Error::contract(format!("line {number}: {error}")))?;
    }
    draft.finish()
}

pub fn parse_volume_path(path: impl AsRef<Path>) -> Result<Package> {
    parse_volume(BufReader::new(File::open(path)?))
}

fn write_tile(package: &Package, spec: &TileSpec, output: &mut impl Write) -> Result<()> {
    let tile = &spec.tile;
    let anchor = package.catalog.get(tile.anchor)?;
    let codec = spec.codec.map(TileCodec::name).unwrap_or("auto");
    writeln!(output, "tile {} {} {codec}", tile.key, tile.anchor)?;
    for run in tile.runs() {
        let name = match run.cell {
            LocalCell::Empty => "empty",
            LocalCell::Unknown => "unknown",
            LocalCell::Damaged => "damaged",
            LocalCell::Material(slot) => anchor.name(slot)?,
        };
        writeln!(output, "run {} {} {name}", run.start, run.count)?;
    }
    writeln!(output, "end")?;
    Ok(())
}

pub fn write_volume(package: &Package, output: &mut impl Write) -> Result<()> {
    let grid = package.grid;
    writeln!(output, "volume {} {} {} {}", grid.extent, grid.edge, grid.levels, package.serial)?;
    for anchor in package.catalog.descriptors() {
        match anchor.parent {
            Some(parent) => writeln!(output, "anchor {} {parent}", anchor.id)?,
            None => writeln!(output, "anchor {} -", anchor.id)?,
        }
        for (slot, name) in anchor.edits() {
            writeln!(output, "material {slot} {name}")?;
        }
        writeln!(output, "end")?;
    }
    for spec in package.tiles.values() {
        write_tile(package, spec, output)?;
    }
    Ok(())
}
