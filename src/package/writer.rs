use super::wire::digest;
use crate::index::{Entry, Header};
use crate::palette::{encode_anchors, Catalog};
use crate::tiles::{Grid, Tile, TileCodec, TileKey};
use crate::{Error, Result};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Debug)]
pub struct TileSpec {
    pub tile: Tile,
    pub codec: Option<TileCodec>,
}

#[derive(Clone, Debug)]
pub struct Package {
    pub grid: Grid,
    pub serial: u64,
    pub catalog: Catalog,
    pub tiles: BTreeMap<TileKey, TileSpec>,
}

impl Package {
    pub fn new(grid: Grid, serial: u64, catalog: Catalog) -> Self {
        Self { grid, serial, catalog, tiles: BTreeMap::new() }
    }

    pub fn insert(&mut self, tile: Tile, codec: Option<TileCodec>) -> Result<()> {
        let anchor = self.catalog.get(tile.anchor)?;
        tile.validate(self.grid, anchor.len())?;
        if self.tiles.contains_key(&tile.key) {
            return Err(Error::contract(format!("duplicate tile {}", tile.key)));
        }
        self.tiles.insert(tile.key, TileSpec { tile, codec });
        Ok(())
    }

    pub fn tile(&self, key: TileKey) -> Option<&TileSpec> {
        self.tiles.get(&key)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PackSummary {
    pub header: Header,
    pub payload_bytes: u64,
    pub dense_tiles: usize,
    pub run_tiles: usize,
    pub directory_digest: u32,
}

pub fn pack(package: &Package, writer: &mut (impl Write + Seek)) -> Result<PackSummary> {
    let old_len = writer.seek(SeekFrom::End(0))?;
    if old_len != 0 {
        return Err(Error::contract("pack requires a fresh output stream"));
    }
    let anchors = encode_anchors(&package.catalog)?;
    let mut header = Header::new(
        package.grid, package.catalog.len(), package.tiles.len(), anchors.len(), package.serial,
    )?;
    let mut dense_tiles = 0;
    let mut run_tiles = 0;
    let mut carries_damage = false;
    let mut directory = Vec::with_capacity((header.body_offset - header.directory_offset) as usize);
    let mut physical_offset = header.body_offset;
    writer.seek(SeekFrom::Start(physical_offset))?;
    for (&key, spec) in &package.tiles {
        if key != spec.tile.key {
            return Err(Error::contract("package key differs from tile key"));
        }
        let anchor = package.catalog.get(spec.tile.anchor)?;
        let data = spec.tile.encode(package.grid, anchor.len(), spec.codec)?;
        carries_damage |= data.damage;
        let length = u32::try_from(data.bytes.len()).map_err(|_| Error::contract("tile body too large"))?;
        let entry = Entry {
            key,
            anchor: anchor.id,
            offset: physical_offset,
            length,
            digest: data.digest,
            stats: data.stats,
            runs: data.runs,
            codec: data.codec,
        };
        physical_offset = physical_offset.checked_add(u64::from(length))
            .ok_or_else(|| Error::contract("package length overflow"))?;
        directory.extend_from_slice(&entry.encode());
        writer.write_all(&data.bytes)?;
        match data.codec {
            TileCodec::Runs => run_tiles += 1,
            TileCodec::Dense => dense_tiles += 1,
        }
    }
    header.declared_end = physical_offset;
    if carries_damage {
        header.damage_symbol = crate::tiles::DAMAGE_SYMBOL;
    }
    writer.seek(SeekFrom::Start(0))?;
    writer.write_all(&header.encode())?;
    writer.write_all(&anchors)?;
    writer.write_all(&directory)?;
    writer.seek(SeekFrom::Start(physical_offset))?;
    writer.flush()?;
    Ok(PackSummary {
        header,
        payload_bytes: physical_offset - header.body_offset,
        dense_tiles,
        run_tiles,
        directory_digest: digest(&directory),
    })
}

static NEXT_STAGE: AtomicU64 = AtomicU64::new(1);

struct Stage {
    path: PathBuf,
    file: Option<File>,
    renamed: bool,
}

impl Stage {
    fn create(target: &Path) -> Result<Self> {
        let Some(name) = target.file_name() else {
            return Err(Error::contract("output must name a file"));
        };
        let parent = parent_dir(target);
        for _ in 0..128 {
            let sequence = NEXT_STAGE.fetch_add(1, Ordering::Relaxed);
            let mut stage_name = name.to_os_string();
            stage_name.push(format!(".{}.{}.tmp", std::process::id(), sequence));
            let path = parent.join(stage_name);
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => return Ok(Self { path, file: Some(file), renamed: false }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err(Error::contract("cannot allocate a staging file for package"))
    }

    fn file(&mut self) -> &mut File {
        self.file.as_mut().expect("staging file is open")
    }

    fn publish(mut self, target: &Path) -> Result<()> {
        self.file().sync_all()?;
        drop(self.file.take());
        fs::rename(&self.path, target)?;
        self.renamed = true;
        sync_parent(target)?;
        Ok(())
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        drop(self.file.take());
        if !self.renamed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn parent_dir(target: &Path) -> &Path {
    target.parent().filter(|path| !path.as_os_str().is_empty()).unwrap_or(Path::new("."))
}

#[cfg(unix)]
fn sync_parent(target: &Path) -> Result<()> {
    File::open(parent_dir(target))?.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
fn sync_parent(_target: &Path) -> Result<()> {
    Ok(())
}

pub fn pack_path(package: &Package, target: impl AsRef<Path>) -> Result<PackSummary> {
    let target = target.as_ref();
    let mut stage = Stage::create(target)?;
    let summary = pack(package, stage.file())?;
    stage.publish(target)?;
    Ok(summary)
}
