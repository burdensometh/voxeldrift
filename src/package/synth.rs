use super::Package;
use crate::palette::{Anchor, Catalog};
use crate::tiles::{for_each, Grid, LocalCell, Point, Tile, TileCodec, TileKey};
use crate::{Error, Result};

const SAMPLE_MATERIALS: &[&str] = &["basalt", "calcite", "feldspar", "garnet", "mica", "quartz", "shale", "tuff"];
const MAX_SYNTH_TILES: u64 = 64;
const MAX_SYNTH_CELLS: u64 = 8_400_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Pattern {
    Bands,
    Mosaic,
    Patch,
}

impl Pattern {
    pub fn name(self) -> &'static str {
        match self {
            Self::Bands => "bands",
            Self::Mosaic => "mosaic",
            Self::Patch => "patch",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SampleDesign {
    pub grid: Grid,
    pub serial: u64,
    pub seed: u64,
    pub pattern: Pattern,
    pub codec: Option<TileCodec>,
}

fn hash(mut value: u64) -> u64 {
    value ^= value >> 30;
    value = value.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value ^= value >> 27;
    value = value.wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

impl SampleDesign {
    fn material_at(self, level: u8, sample: Point) -> Result<LocalCell> {
        let point = sample.multiply(self.grid.scale(level)?)?;
        let [x, y, z] = point.0.map(u64::from);
        let n = hash(self.seed ^ (x << 42) ^ (y << 21) ^ z);
        let width = u64::from(self.grid.edge);
        let material = match self.pattern {
            Pattern::Bands => {
                let layer = (z / width.max(2) + y / width + self.seed % 9) % 9;
                if (x / width + y / width + z / width) % 11 == 8 {
                    return Ok(LocalCell::Unknown);
                }
                layer
            }
            Pattern::Mosaic => {
                if n % 31 == 0 {
                    return Ok(LocalCell::Unknown);
                }
                n % 9
            }
            Pattern::Patch => {
                let near_surface = z < 2 + (x / 3 + y / 5) % 8;
                if (x + 2 * y + 3 * z) % 13 > 3 {
                    return Ok(LocalCell::Unknown);
                }
                if near_surface { 1 + n % 8 } else { 0 }
            }
        };
        Ok(if material == 0 { LocalCell::Empty } else { LocalCell::Material(material as u8) })
    }

    pub fn build(self) -> Result<Package> {
        let mut count = 0u64;
        for level in 0..self.grid.levels {
            let space = self.grid.level_box(level)?;
            count = count.checked_add(self.grid.tiles_for(level, space)?.count()?)
                .ok_or_else(|| Error::contract("synthetic volume tile count overflow"))?;
        }
        if count > MAX_SYNTH_TILES || count.saturating_mul(u64::from(self.grid.cell_count())) > MAX_SYNTH_CELLS {
            return Err(Error::contract("synthetic volume exceeds demonstrator capacity"));
        }
        let mut root = Anchor::new(1, None)?;
        for (index, &material) in SAMPLE_MATERIALS.iter().enumerate() {
            root.put((index + 1) as u8, material)?;
        }
        let catalog = Catalog::new([root])?;
        let mut package = Package::new(self.grid, self.serial, catalog);
        for level in 0..self.grid.levels {
            let tiles = self.grid.tiles_for(level, self.grid.level_box(level)?)?;
            for_each(tiles, |tile_coord| {
                let key = TileKey::new(level, tile_coord);
                let mut tile = Tile::new(self.grid, key, 1)?;
                for_each(self.grid.tile_box(key)?, |sample| {
                    tile.set_point(self.grid, sample, self.material_at(level, sample)?)
                })?;
                if tile.stats().measured > 0 {
                    package.insert(tile, self.codec)?;
                }
                Ok(())
            })?;
        }
        Ok(package)
    }
}
