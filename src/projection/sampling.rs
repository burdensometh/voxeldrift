use super::{read_window, Axis, WindowRequest};
use crate::package::Archive;
use crate::tiles::{Box3, Cell, Point};
use crate::{Error, Result};
use std::collections::BTreeMap;
use std::io::{Read, Seek};

const MAX_PROFILES: usize = 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Line {
    pub axis: Axis,
    pub origin: Point,
    pub end: u32,
}

impl Line {
    fn bounds(self) -> Result<Box3> {
        let axis = self.axis.index();
        let mut high = self.origin.checked_add(Point([1; 3]))?;
        high.0[axis] = self.end;
        Box3::new(self.origin, high)
    }
}

#[derive(Clone, Debug)]
pub struct RunProfile {
    pub first: u32,
    pub last: u32,
    pub world_start: u32,
    pub world_end: u32,
    pub cell: Cell,
}

#[derive(Clone, Debug)]
pub struct Trace {
    pub line: Line,
    pub level: u8,
    pub covered: Box3,
    pub runs: Vec<RunProfile>,
    pub by_material: BTreeMap<String, u64>,
    pub known_length: u64,
    pub unknown_length: u64,
    pub body_bytes: u64,
}

impl Trace {
    fn append(&mut self, index: u32, start: u32, end: u32, state: &Cell) {
        let length = u64::from(end - start);
        if state.is_measured() {
            self.known_length += length;
        } else {
            self.unknown_length += length;
        }
        if let Cell::Solid(material) = state {
            *self.by_material.entry(material.clone()).or_default() += length;
        }
        if let Some(run) = self.runs.last_mut() {
            if run.world_end == start && run.cell == *state {
                run.last = index;
                run.world_end = end;
                return;
            }
        }
        self.runs.push(RunProfile {
            first: index,
            last: index,
            world_start: start,
            world_end: end,
            cell: state.clone(),
        });
    }
}

pub fn trace<R: Read + Seek>(archive: &mut Archive<R>, request: WindowRequest, line: Line) -> Result<Trace> {
    let grid = archive.header.grid;
    let bounds = line.bounds()?.intersection(request.world)
        .ok_or_else(|| Error::contract("line does not cross the requested window"))?;
    let window = read_window(archive, WindowRequest { world: bounds, ..request })?;
    let mut report = Trace {
        line,
        level: window.level,
        covered: window.world,
        runs: Vec::new(),
        by_material: BTreeMap::new(),
        known_length: 0,
        unknown_length: 0,
        body_bytes: window.costs.body_bytes,
    };
    let (axis, scale) = (line.axis.index(), grid.scale(window.level)?);
    let Point(mut point) = window.samples.lower;
    for coordinate in window.samples.lower.0[axis]..window.samples.upper.0[axis] {
        point[axis] = coordinate;
        let state = window.get(Point(point))?;
        let start = window.world.lower.0[axis].max(coordinate * scale);
        let end = window.world.upper.0[axis].min((coordinate + 1) * scale);
        report.append(coordinate, start, end, state);
    }
    Ok(report)
}

#[derive(Clone, Debug)]
pub struct TraceSet {
    pub traces: Vec<Trace>,
    pub total_body_bytes: u64,
    pub remaining_budget: Option<u64>,
}

pub fn traces<R: Read + Seek>(
    archive: &mut Archive<R>,
    request: WindowRequest,
    lines: &[Line],
) -> Result<TraceSet> {
    if lines.len() > MAX_PROFILES {
        return Err(Error::contract("at most 1024 lines can be profiled in one request"));
    }
    let mut reports = Vec::with_capacity(lines.len());
    let mut remaining_budget = request.budget;
    let mut total_body_bytes = 0;
    for &line in lines {
        let result = trace(archive, WindowRequest { budget: remaining_budget, ..request }, line)?;
        total_body_bytes += result.body_bytes;
        remaining_budget = remaining_budget.map(|value| value - result.body_bytes);
        reports.push(result);
    }
    Ok(TraceSet { traces: reports, total_body_bytes, remaining_budget })
}
