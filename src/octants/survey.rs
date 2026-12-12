use super::{sample_world, ParentClass, Support};
use crate::package::Archive;
use crate::projection::{read_window, Window, WindowRequest};
use crate::tiles::{for_each, Box3, Cell, Grid, Point};
use crate::{Error, Result};
use std::collections::BTreeMap;
use std::io::{Read, Seek};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Verdict {
    MissingParent,
    ParentWithoutEvidence,
    Agrees,
    Disagrees,
    MixedEvidence,
}

impl Verdict {
    pub fn name(self) -> &'static str {
        match self {
            Self::MissingParent => "missing-parent",
            Self::ParentWithoutEvidence => "no-evidence",
            Self::Agrees => "agrees",
            Self::Disagrees => "disagrees",
            Self::MixedEvidence => "mixed-evidence",
        }
    }
}

#[derive(Clone, Debug)]
pub struct LevelSample {
    pub point: Point,
    pub parent: Cell,
    pub class: ParentClass,
    pub verdict: Verdict,
    pub child_support: Support,
}

#[derive(Clone, Debug)]
pub struct HierarchyReport {
    pub parent_level: u8,
    pub child_level: u8,
    pub examined: Box3,
    pub verdicts: BTreeMap<Verdict, u64>,
    pub support_classes: BTreeMap<ParentClass, u64>,
    pub evidence_volume: u64,
    pub examples: Vec<LevelSample>,
    pub data_cost: u64,
}

fn verdict(actual: &Cell, evidence: &Support) -> Verdict {
    if matches!(actual, Cell::Unknown | Cell::Damaged) {
        return Verdict::MissingParent;
    }
    if evidence.known() == 0 {
        return Verdict::ParentWithoutEvidence;
    }
    let matches = match actual {
        Cell::Empty => evidence.empty > 0,
        Cell::Solid(material) => evidence.solid.contains_key(material),
        Cell::Unknown | Cell::Damaged => unreachable!(),
    };
    if !matches {
        return Verdict::Disagrees;
    }
    match evidence.class() {
        ParentClass::Mixed | ParentClass::Partial => Verdict::MixedEvidence,
        _ => Verdict::Agrees,
    }
}

fn collect(
    grid: Grid,
    child: &Window,
    parent_level: u8,
    parent: Point,
) -> Result<Support> {
    let support_box = sample_world(grid, parent, parent_level)?;
    let child_bounds = grid.samples_for(child.level, support_box)?;
    if !child.samples.contains_box(child_bounds) {
        return Err(Error::format("child observation is incomplete for an inspected parent"));
    }
    let mut support = Support::default();
    for_each(child_bounds, |coordinate| {
        let cell = child.get(coordinate)?;
        let occupied = sample_world(grid, coordinate, child.level)?.intersection(support_box)
            .ok_or_else(|| Error::format("child sample does not intersect its computed parent footprint"))?;
        support.observe(cell, occupied.count()?);
        Ok(())
    })?;
    if support.total() != support_box.count()? {
        return Err(Error::format("children did not cover the complete parent footprint"));
    }
    Ok(support)
}

pub fn survey<R: Read + Seek>(
    archive: &mut Archive<R>,
    request: WindowRequest,
    child_level: u8,
    examples: usize,
) -> Result<HierarchyReport> {
    if child_level >= request.level {
        return Err(Error::contract("child level must be finer than the parent level"));
    }
    let grid = archive.header.grid;
    let parent = read_window(archive, request)?;
    let examined = parent.samples.scaled(grid.scale(request.level)?)?;
    let shortened_budget = request.budget.map(|budget| budget - parent.costs.body_bytes);
    let child = read_window(archive, WindowRequest {
        level: child_level,
        world: examined,
        budget: shortened_budget,
        policy: request.policy,
    })?;
    let mut report = HierarchyReport {
        parent_level: request.level,
        child_level,
        examined: child.world,
        verdicts: BTreeMap::new(),
        support_classes: BTreeMap::new(),
        evidence_volume: 0,
        examples: Vec::new(),
        data_cost: parent.costs.body_bytes + child.costs.body_bytes,
    };
    for_each(parent.samples, |point| {
        let cell = parent.get(point)?;
        let evidence = collect(grid, &child, request.level, point)?;
        let class = evidence.class();
        let verdict = verdict(cell, &evidence);
        *report.verdicts.entry(verdict).or_default() += 1;
        *report.support_classes.entry(class).or_default() += 1;
        report.evidence_volume += evidence.known();
        if verdict != Verdict::Agrees && report.examples.len() < examples {
            report.examples.push(LevelSample {
                point,
                parent: cell.clone(),
                class,
                verdict,
                child_support: evidence,
            });
        }
        Ok(())
    })?;
    Ok(report)
}
