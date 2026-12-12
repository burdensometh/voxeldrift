use super::{read_window, ReadPolicy, WindowRequest};
use crate::package::{Archive, IoStats};
use crate::tiles::{Box3, Cell, Grid, Point};
use crate::{Error, Result};
use std::collections::BTreeMap;
use std::io::{Read, Seek};
use std::str::FromStr;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Axis {
    X,
    Y,
    Z,
}

impl Axis {
    pub const ALL: [Self; 3] = [Self::X, Self::Y, Self::Z];

    pub fn name(self) -> &'static str {
        match self {
            Self::X => "x",
            Self::Y => "y",
            Self::Z => "z",
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::X => 0,
            Self::Y => 1,
            Self::Z => 2,
        }
    }

    pub fn in_plane(self) -> [Self; 2] {
        match self {
            Self::X => [Self::Y, Self::Z],
            Self::Y => [Self::X, Self::Z],
            Self::Z => [Self::X, Self::Y],
        }
    }

    pub fn point(self, depth: u32, u: u32, v: u32) -> Point {
        let mut coords = [0; 3];
        let [a, b] = self.in_plane();
        coords[self.index()] = depth;
        coords[a.index()] = u;
        coords[b.index()] = v;
        Point(coords)
    }
}

impl FromStr for Axis {
    type Err = Error;

    fn from_str(input: &str) -> Result<Self> {
        match input {
            "x" => Ok(Self::X),
            "y" => Ok(Self::Y),
            "z" => Ok(Self::Z),
            _ => Err(Error::contract("axis must be x, y or z")),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SectionRequest {
    pub axis: Axis,
    pub depth: u32,
    pub level: u8,
    pub world: Box3,
    pub policy: ReadPolicy,
    pub budget: Option<u64>,
    /// Finer level used to fill coarse gaps; see [`WindowRequest::backfill`].
    pub backfill: Option<u8>,
}

impl SectionRequest {
    fn cut(self, grid: Grid) -> Result<Box3> {
        let axis = self.axis.index();
        if self.depth < self.world.lower.0[axis] || self.depth >= self.world.upper.0[axis]
            || self.depth >= grid.extent.0[axis]
        {
            return Err(Error::contract("section depth is outside requested world bounds"));
        }
        let mut lower = self.world.lower.0;
        let mut upper = self.world.upper.0;
        lower[axis] = self.depth;
        upper[axis] = self.depth + 1;
        Box3::new(Point(lower), Point(upper))
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Area {
    pub empty: u64,
    pub unknown: u64,
    pub material: BTreeMap<String, u64>,
}

impl Area {
    fn update(&mut self, cell: &Cell, amount: u64) {
        match cell {
            Cell::Empty => self.empty += amount,
            Cell::Unknown => self.unknown += amount,
            Cell::Solid(name) => {
                *self.material.entry(name.to_owned()).or_default() += amount;
            }
        }
    }

    pub fn total(&self) -> u64 {
        self.empty + self.unknown + self.material.values().sum::<u64>()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SectionRun {
    pub u: u32,
    pub end: u32,
    pub state: Cell,
    pub area: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SectionRow {
    pub v: u32,
    pub runs: Vec<SectionRun>,
}

#[derive(Clone, Debug)]
pub struct SectionReport {
    pub axis: Axis,
    pub level: u8,
    pub sample_depth: u32,
    pub world: Box3,
    pub rows: Vec<SectionRow>,
    pub area: Area,
    pub distinct_edges: u64,
    pub fault_tiles: usize,
    pub stats: IoStats,
}

fn occupied_area(
    grid: Grid,
    level: u8,
    point: Point,
    clipped: Box3,
    axis: Axis,
) -> Result<u64> {
    let upper = point.checked_add(Point([1; 3]))?;
    let footprint = Box3::new(point, upper)?.scaled(grid.scale(level)?)?;
    let covered = clipped.intersection(footprint)
        .ok_or_else(|| Error::contract("section sample falls outside the physical cut"))?;
    let sizes = covered.dimensions();
    let [a, b] = axis.in_plane();
    Ok(u64::from(sizes.0[a.index()]) * u64::from(sizes.0[b.index()]))
}

impl SectionRow {
    fn new(v: u32) -> Self {
        Self { v, runs: Vec::new() }
    }

    fn observe(&mut self, u: u32, cell: &Cell, area: u64) {
        if let Some(run) = self.runs.last_mut() {
            if run.end == u && run.state == *cell {
                run.end += 1;
                run.area += area;
                return;
            }
        }
        self.runs.push(SectionRun { u, end: u + 1, state: cell.clone(), area });
    }
}

fn transverse_edges(row: &SectionRow, previous: &SectionRow) -> u64 {
    let mut edges = 0;
    let mut upper = previous.runs.iter().peekable();
    let mut lower = row.runs.iter().peekable();
    while let (Some(&old), Some(&new)) = (upper.peek(), lower.peek()) {
        let overlap = old.end.min(new.end).saturating_sub(old.u.max(new.u));
        if old.state != new.state {
            edges += u64::from(overlap);
        }
        if old.end <= new.end {
            upper.next();
        }
        if new.end <= old.end {
            lower.next();
        }
    }
    edges
}

pub fn section<R: Read + Seek>(archive: &mut Archive<R>, request: SectionRequest) -> Result<SectionReport> {
    let grid = archive.header.grid;
    let window = read_window(archive, WindowRequest {
        level: request.level,
        world: request.cut(grid)?,
        budget: request.budget,
        policy: request.policy,
        backfill: request.backfill,
    })?;
    let [u_axis, v_axis] = request.axis.in_plane().map(Axis::index);
    let sample_depth = window.samples.lower.0[request.axis.index()];
    let mut report = SectionReport {
        axis: request.axis,
        level: request.level,
        sample_depth,
        world: window.world,
        rows: Vec::new(),
        area: Area::default(),
        distinct_edges: 0,
        fault_tiles: window.faults.len(),
        stats: window.costs,
    };
    for v in window.samples.lower.0[v_axis]..window.samples.upper.0[v_axis] {
        let mut row = SectionRow::new(v);
        for u in window.samples.lower.0[u_axis]..window.samples.upper.0[u_axis] {
            let point = request.axis.point(sample_depth, u, v);
            let cell = window.get(point)?;
            let area = occupied_area(grid, request.level, point, window.world, request.axis)?;
            report.area.update(cell, area);
            row.observe(u, cell, area);
        }
        report.distinct_edges += row.runs.len().saturating_sub(1) as u64;
        if let Some(previous) = report.rows.last() {
            report.distinct_edges += transverse_edges(&row, previous);
        }
        report.rows.push(row);
    }
    if report.area.total() != report.world.count()? {
        return Err(Error::format("section area does not cover its spatial bounds"));
    }
    Ok(report)
}
