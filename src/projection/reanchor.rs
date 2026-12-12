use crate::package::{Archive, Package};
use crate::palette::{Anchor, Catalog, ResolvedAnchor, MAX_ANCHORS};
use crate::tiles::{Box3, TileKey};
use crate::{Error, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek};

/// Which stored tiles are reinterpreted in the derived archive.
///
/// A world selection covers every stored tile that intersects the box at the
/// given level. The whole physical tile is repointed, never part of it, so an
/// unselected tile on the same anchor keeps its original meaning.
#[derive(Clone, Debug)]
pub enum Selection {
    World { level: u8, world: Box3 },
    Tiles(Vec<TileKey>),
    Anchor { id: u32, level: Option<u8> },
}

/// Rename a material that the selected tiles currently resolve.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Rename {
    pub from: String,
    pub to: String,
}

/// Give an existing material slot of the selected tiles another meaning.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlotEdit {
    pub slot: u8,
    pub material: String,
}

#[derive(Clone, Debug)]
pub struct ReanchorRequest {
    pub selection: Selection,
    pub renames: Vec<Rename>,
    pub slots: Vec<SlotEdit>,
}

/// One branch of the material table that was forked for the selected tiles.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AnchorChange {
    pub from: u32,
    pub to: u32,
    pub tiles: usize,
}

#[derive(Clone, Debug)]
pub struct ReanchorReport {
    pub package: Package,
    pub selected_tiles: usize,
    pub changes: Vec<AnchorChange>,
    pub edited_slots: usize,
}

fn selected_tiles<R: Read + Seek>(archive: &Archive<R>, selection: &Selection) -> Result<BTreeSet<TileKey>> {
    let grid = archive.header.grid;
    let mut keys = BTreeSet::new();
    match selection {
        Selection::World { level, world } => {
            grid.scale(*level)?;
            for entry in archive.directory.iter() {
                if entry.key.level != *level {
                    continue;
                }
                if grid.tile_world_box(entry.key)?.intersection(*world).is_some() {
                    keys.insert(entry.key);
                }
            }
        }
        Selection::Tiles(picks) => {
            for &key in picks {
                if archive.directory.get(key).is_none() {
                    return Err(Error::contract(format!("selected tile {key} is not stored in the archive")));
                }
                keys.insert(key);
            }
        }
        Selection::Anchor { id, level } => {
            archive.catalog.get(*id)?;
            if let Some(level) = level {
                grid.scale(*level)?;
            }
            for entry in archive.directory.iter() {
                if entry.anchor != *id {
                    continue;
                }
                if level.is_some_and(|level| entry.key.level != level) {
                    continue;
                }
                keys.insert(entry.key);
            }
        }
    }
    if keys.is_empty() {
        return Err(Error::contract("reanchor selection contains no stored tiles"));
    }
    Ok(keys)
}

fn insert_edit(
    edits: &mut BTreeMap<u8, String>,
    slot: u8,
    material: String,
    reason: &str,
) -> Result<()> {
    if let Some(previous) = edits.get(&slot) {
        if previous != &material {
            return Err(Error::contract(format!(
                "conflicting reanchor edits for material slot {slot}: {previous:?} and {material:?} ({reason})"
            )));
        }
        return Ok(());
    }
    edits.insert(slot, material);
    Ok(())
}

fn derive_edits(parent: &ResolvedAnchor, request: &ReanchorRequest) -> Result<BTreeMap<u8, String>> {
    let mut edits = BTreeMap::new();
    for rename in &request.renames {
        if rename.from == rename.to {
            return Err(Error::contract(format!(
                "reanchor rename leaves material {:?} unchanged", rename.from
            )));
        }
        let slot = parent.entries()
            .find(|(_, name, _)| *name == rename.from)
            .map(|(slot, _, _)| slot)
            .ok_or_else(|| Error::contract(format!(
                "anchor {} has no material {:?} to rename", parent.id, rename.from
            )))?;
        insert_edit(&mut edits, slot, rename.to.clone(), "rename")?;
    }
    for edit in &request.slots {
        if edit.slot == 0 || usize::from(edit.slot) > parent.len() {
            return Err(Error::contract(format!(
                "anchor {} has no material slot {} to reinterpret", parent.id, edit.slot
            )));
        }
        insert_edit(&mut edits, edit.slot, edit.material.clone(), "slot meaning")?;
    }
    if edits.is_empty() {
        return Err(Error::contract("reanchor requires at least one material edit"));
    }
    if edits.iter().all(|(&slot, name)| parent.name(slot).map(|current| current == name).unwrap_or(false)) {
        return Err(Error::contract("reanchor edits do not change the material table"));
    }
    Ok(edits)
}

fn fork_anchors(
    catalog: &Catalog,
    group_tiles: &BTreeMap<u32, usize>,
    request: &ReanchorRequest,
) -> Result<(Catalog, Vec<AnchorChange>, usize)> {
    let mut next_id = catalog.descriptors().map(|anchor| anchor.id).max().unwrap_or(0);
    let mut anchors: Vec<Anchor> = catalog.descriptors().cloned().collect();
    let mut changes = Vec::new();
    let mut edited_slots = 0;
    for (&old_id, &tiles) in group_tiles {
        let parent = catalog.get(old_id)?;
        let edits = derive_edits(parent, request)?;
        next_id = next_id.checked_add(1)
            .ok_or_else(|| Error::contract("reanchor exhausts the material anchor identifier space"))?;
        let mut child = Anchor::new(next_id, Some(old_id))?;
        for (slot, material) in &edits {
            child.put(*slot, material.clone())?;
        }
        edited_slots += edits.len();
        anchors.push(child);
        changes.push(AnchorChange { from: old_id, to: next_id, tiles });
    }
    if anchors.len() > MAX_ANCHORS {
        return Err(Error::contract("reanchor would exceed the material anchor capacity"));
    }
    let catalog = Catalog::new(anchors).map_err(|error| {
        Error::contract(format!("reanchor would make the material table ambiguous: {error}"))
    })?;
    Ok((catalog, changes, edited_slots))
}

/// Fork the selected tiles onto derived child anchors.
///
/// Every selected tile is repointed to a new anchor whose parent is the anchor
/// it used before, so unchanged slots and `empty`/`unknown` symbols keep their
/// old reading while the edited slots change meaning. Unselected tiles remain
/// attached to the original anchors, and the source archive is never modified.
pub fn reanchor<R: Read + Seek>(
    archive: &mut Archive<R>,
    request: ReanchorRequest,
) -> Result<ReanchorReport> {
    let selected = selected_tiles(archive, &request.selection)?;
    let entries: Vec<_> = archive.directory.iter().cloned().collect();
    let mut groups: BTreeMap<u32, usize> = BTreeMap::new();
    for &key in &selected {
        let entry = archive.directory.get(key)
            .ok_or_else(|| Error::format("selected tile disappeared from the directory"))?;
        *groups.entry(entry.anchor).or_default() += 1;
    }
    let (catalog, changes, edited_slots) = fork_anchors(&archive.catalog, &groups, &request)?;
    let repointed: BTreeMap<u32, u32> = changes.iter().map(|change| (change.from, change.to)).collect();
    let mut package = Package::new(archive.header.grid, archive.header.serial, catalog);
    for entry in entries {
        let verified = archive.read_tile(entry.key)?
            .ok_or_else(|| Error::format("reanchor lost a stored tile during the copy"))?;
        let mut tile = verified.tile;
        if selected.contains(&entry.key) {
            tile.anchor = *repointed.get(&tile.anchor)
                .ok_or_else(|| Error::format("selected tile is missing its derived anchor"))?;
        }
        package.insert(tile, Some(entry.codec))?;
    }
    Ok(ReanchorReport {
        package,
        selected_tiles: selected.len(),
        changes,
        edited_slots,
    })
}
