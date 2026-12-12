use super::{read_window, Coverage, WindowRequest};
use crate::package::Archive;
use crate::tiles::{for_each, Box3, Cell, Point};
use crate::{Error, Result};
use std::collections::BTreeMap;
use std::io::{Read, Seek};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Relation {
    Match,
    MaterialChange,
    OccupancyChange,
    LeftUnmeasured,
    RightUnmeasured,
    BothUnmeasured,
    LeftDamaged,
    RightDamaged,
    BothDamaged,
}

impl Relation {
    pub fn of(left: &Cell, right: &Cell) -> Self {
        match (left, right) {
            (Cell::Damaged, Cell::Damaged) => Self::BothDamaged,
            (Cell::Damaged, _) => Self::LeftDamaged,
            (_, Cell::Damaged) => Self::RightDamaged,
            (Cell::Unknown, Cell::Unknown) => Self::BothUnmeasured,
            (Cell::Unknown, _) => Self::LeftUnmeasured,
            (_, Cell::Unknown) => Self::RightUnmeasured,
            _ if left == right => Self::Match,
            (Cell::Solid(_), Cell::Solid(_)) => Self::MaterialChange,
            _ => Self::OccupancyChange,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Match => "match",
            Self::MaterialChange => "material",
            Self::OccupancyChange => "occupancy",
            Self::LeftUnmeasured => "left-unmeasured",
            Self::RightUnmeasured => "right-unmeasured",
            Self::BothUnmeasured => "both-unmeasured",
            Self::LeftDamaged => "left-damaged",
            Self::RightDamaged => "right-damaged",
            Self::BothDamaged => "both-damaged",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Difference {
    pub point: Point,
    pub relation: Relation,
    pub left: Cell,
    pub right: Cell,
}

#[derive(Clone, Debug)]
pub struct Comparison {
    pub samples: Box3,
    pub left: Coverage,
    pub right: Coverage,
    pub kinds: BTreeMap<Relation, u64>,
    pub transitions: BTreeMap<(String, String), u64>,
    pub differences: Vec<Difference>,
    pub left_digest: u64,
    pub right_digest: u64,
}

pub fn compare<L: Read + Seek, R: Read + Seek>(
    left: &mut Archive<L>,
    right: &mut Archive<R>,
    request: WindowRequest,
    examples: usize,
) -> Result<Comparison> {
    let world = left.header.grid.world_box()?.intersection(right.header.grid.world_box()?)
        .and_then(|common| common.intersection(request.world))
        .ok_or_else(|| Error::contract("archives have no common samples in that window"))?;
    let request = WindowRequest { world, ..request };
    let left = read_window(left, request)?;
    let right = read_window(right, request)?;
    if left.samples != right.samples {
        return Err(Error::contract("archives returned different sample axes"));
    }
    let mut result = Comparison {
        samples: left.samples,
        left: left.coverage(),
        right: right.coverage(),
        kinds: BTreeMap::new(),
        transitions: BTreeMap::new(),
        differences: Vec::new(),
        left_digest: left.content_digest(),
        right_digest: right.content_digest(),
    };
    for_each(left.samples, |point| {
        let a = left.get(point)?;
        let b = right.get(point)?;
        let relation = Relation::of(a, b);
        *result.kinds.entry(relation).or_default() += 1;
        if relation == Relation::MaterialChange {
            *result.transitions.entry((a.name().to_owned(), b.name().to_owned())).or_default() += 1;
        }
        if !matches!(relation, Relation::Match | Relation::BothUnmeasured | Relation::BothDamaged)
            && result.differences.len() < examples
        {
            result.differences.push(Difference { point, relation, left: a.clone(), right: b.clone() });
        }
        Ok(())
    })?;
    Ok(result)
}
