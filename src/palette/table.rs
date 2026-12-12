use crate::tiles::{Cell, LocalCell};
use crate::{Error, Result};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_MATERIALS: usize = 254;
const MAX_CHAIN: usize = 64;

pub fn validate_material(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 48
        || !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        || matches!(name, "empty" | "unknown" | "damaged")
    {
        return Err(Error::contract(format!("invalid material name {name:?}")));
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Anchor {
    pub id: u32,
    pub parent: Option<u32>,
    edits: BTreeMap<u8, String>,
}

impl Anchor {
    pub fn new(id: u32, parent: Option<u32>) -> Result<Self> {
        if id == 0 || parent == Some(0) || parent == Some(id) {
            return Err(Error::contract("anchor must have its own positive identifier"));
        }
        Ok(Self { id, parent, edits: BTreeMap::new() })
    }

    pub fn put(&mut self, local: u8, material: impl Into<String>) -> Result<()> {
        if local == 0 || usize::from(local) > MAX_MATERIALS {
            return Err(Error::contract("material slot must lie in 1..=254"));
        }
        let name = material.into();
        validate_material(&name)?;
        if self.edits.contains_key(&local) {
            return Err(Error::contract(format!("anchor {} repeats material slot {local}", self.id)));
        }
        self.edits.insert(local, name);
        Ok(())
    }

    pub fn edits(&self) -> &BTreeMap<u8, String> {
        &self.edits
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedAnchor {
    pub id: u32,
    names: Vec<String>,
    sources: Vec<u32>,
    by_name: BTreeMap<String, u8>,
    chain: Vec<u32>,
}

impl ResolvedAnchor {
    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    pub fn name(&self, slot: u8) -> Result<&str> {
        let index = slot.checked_sub(1).unwrap_or(u8::MAX);
        self.names.get(usize::from(index)).map(String::as_str)
            .ok_or_else(|| Error::format(format!("anchor {} has no material slot {slot}", self.id)))
    }

    pub fn source(&self, slot: u8) -> Result<u32> {
        self.name(slot)?;
        Ok(self.sources[usize::from(slot - 1)])
    }

    pub fn chain(&self) -> &[u32] {
        &self.chain
    }

    pub fn local(&self, name: &str) -> Result<LocalCell> {
        match name {
            "empty" => Ok(LocalCell::Empty),
            "unknown" => Ok(LocalCell::Unknown),
            "damaged" => Err(Error::contract("damage markers cannot be written as user material")),
            material => self.by_name.get(material).copied().map(LocalCell::Material)
                .ok_or_else(|| Error::contract(format!("anchor {} has no material {material}", self.id))),
        }
    }

    pub fn cell(&self, local: LocalCell) -> Result<Cell> {
        match local {
            LocalCell::Unknown => Ok(Cell::Unknown),
            LocalCell::Empty => Ok(Cell::Empty),
            LocalCell::Damaged => Ok(Cell::Damaged),
            LocalCell::Material(number) => Ok(Cell::Solid(self.name(number)?.to_owned())),
        }
    }

    pub fn entries(&self) -> impl Iterator<Item = (u8, &str, u32)> {
        self.names.iter().zip(&self.sources).enumerate()
            .map(|(i, (name, &source))| ((i + 1) as u8, name.as_str(), source))
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Catalog {
    descriptors: BTreeMap<u32, Anchor>,
    resolved: BTreeMap<u32, ResolvedAnchor>,
}

impl Catalog {
    pub fn new(anchors: impl IntoIterator<Item = Anchor>) -> Result<Self> {
        let mut descriptors = BTreeMap::new();
        for anchor in anchors {
            let id = anchor.id;
            if descriptors.insert(id, anchor).is_some() {
                return Err(Error::contract(format!("duplicate anchor {id}")));
            }
        }
        let mut resolved = BTreeMap::new();
        let mut visiting = BTreeSet::new();
        for &id in descriptors.keys() {
            Self::resolve(id, &descriptors, &mut resolved, &mut visiting)?;
        }
        Ok(Self { descriptors, resolved })
    }

    fn resolve(
        id: u32,
        descriptors: &BTreeMap<u32, Anchor>,
        resolved: &mut BTreeMap<u32, ResolvedAnchor>,
        visiting: &mut BTreeSet<u32>,
    ) -> Result<()> {
        if resolved.contains_key(&id) {
            return Ok(());
        }
        if visiting.len() >= MAX_CHAIN || !visiting.insert(id) {
            return Err(Error::contract(format!("anchor {id} has cyclic or excessive ancestry")));
        }
        let record = descriptors.get(&id)
            .ok_or_else(|| Error::contract(format!("missing parent anchor {id}")))?;
        let (mut names, mut sources, mut chain) = if let Some(parent) = record.parent {
            Self::resolve(parent, descriptors, resolved, visiting)?;
            let parent = &resolved[&parent];
            (parent.names.clone(), parent.sources.clone(), parent.chain.clone())
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };
        if chain.len() >= MAX_CHAIN {
            return Err(Error::contract(format!("anchor {id} ancestry exceeds {MAX_CHAIN} records")));
        }
        chain.push(id);
        for (&slot, name) in &record.edits {
            let index = usize::from(slot - 1);
            if index > names.len() {
                return Err(Error::contract(format!("anchor {id} leaves a gap at material slot {}", names.len() + 1)));
            }
            if index == names.len() {
                names.push(name.clone());
                sources.push(id);
            } else {
                names[index] = name.clone();
                sources[index] = id;
            }
        }
        let mut by_name = BTreeMap::new();
        for (index, name) in names.iter().enumerate() {
            if by_name.insert(name.clone(), (index + 1) as u8).is_some() {
                return Err(Error::contract(format!("anchor {id} has ambiguous material {name}")));
            }
        }
        visiting.remove(&id);
        resolved.insert(id, ResolvedAnchor { id, names, sources, by_name, chain });
        Ok(())
    }

    pub fn get(&self, id: u32) -> Result<&ResolvedAnchor> {
        self.resolved.get(&id).ok_or_else(|| Error::format(format!("missing anchor {id}")))
    }

    pub fn descriptors(&self) -> impl Iterator<Item = &Anchor> {
        self.descriptors.values()
    }

    pub fn len(&self) -> usize {
        self.descriptors.len()
    }

    pub fn is_empty(&self) -> bool {
        self.descriptors.is_empty()
    }

    pub fn make_flat(id: u32, materials: impl IntoIterator<Item = String>) -> Result<Self> {
        let unique: BTreeSet<_> = materials.into_iter().collect();
        if unique.len() > MAX_MATERIALS {
            return Err(Error::contract("flat anchor has more than 254 materials"));
        }
        let mut root = Anchor::new(id, None)?;
        for (index, name) in unique.into_iter().enumerate() {
            root.put((index + 1) as u8, name)?;
        }
        Self::new([root])
    }
}
