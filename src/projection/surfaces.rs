use super::{read_window, Axis, Window, WindowRequest};
use crate::octants::sample_world;
use crate::package::Archive;
use crate::tiles::{for_each, Box3, Cell, Grid, Point};
use crate::{Error, Result};
use std::collections::BTreeMap;
use std::io::{Read, Seek};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SurfacePolicy {
    InsideArchive,
    IncludeExterior,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FaceCounts {
    pub measured_air: u64,
    pub material_contact: u64,
    pub unknown_contact: u64,
    pub exterior: u64,
}

impl FaceCounts {
    pub fn total(self) -> u64 {
        self.measured_air + self.material_contact + self.unknown_contact + self.exterior
    }
}

#[derive(Clone, Debug)]
pub struct SurfaceReport {
    pub level: u8,
    pub world: Box3,
    pub sample_bounds: Box3,
    pub examined_world: Box3,
    pub axis_totals: [FaceCounts; 3],
    pub by_material: BTreeMap<String, FaceCounts>,
    pub uncertain_tiles: usize,
    pub body_bytes: u64,
}

impl SurfaceReport {
    fn observe(&mut self, axis: Axis, material: &str, neighbor: Option<&Cell>, area: u64) {
        let current = self.by_material.entry(material.to_owned()).or_default();
        let total = &mut self.axis_totals[axis.index()];
        match neighbor {
            None => {
                current.exterior += area;
                total.exterior += area;
            }
            Some(Cell::Empty) => {
                current.measured_air += area;
                total.measured_air += area;
            }
            Some(Cell::Unknown | Cell::Damaged) => {
                current.unknown_contact += area;
                total.unknown_contact += area;
            }
            Some(Cell::Solid(name)) if name != material => {
                current.material_contact += area;
                total.material_contact += area;
            }
            Some(Cell::Solid(_)) => {}
        }
    }
}

fn halo(level_space: Box3, requested: Box3) -> Result<Box3> {
    let low = Point(requested.lower.0.map(|x| x.saturating_sub(1)));
    let high = Point(requested.upper.0.map(|x| x.saturating_add(1)));
    Box3::new(low.component_max(level_space.lower), high.component_min(level_space.upper))
}

fn neighbor(level_extent: Point, voxel: Point, axis: Axis, before: bool) -> Option<Point> {
    let index = axis.index();
    let mut values = voxel.0;
    let candidate = if before { values[index].checked_sub(1)? } else { values[index].checked_add(1)? };
    if candidate >= level_extent.0[index] {
        return None;
    }
    values[index] = candidate;
    Some(Point(values))
}

fn visible_face_area(
    footprint: Box3,
    requested: Box3,
    axis: Axis,
    before: bool,
) -> Option<u64> {
    let i = axis.index();
    let face = if before { footprint.lower.0[i] } else { footprint.upper.0[i] };
    if face < requested.lower.0[i] || face > requested.upper.0[i] {
        return None;
    }
    let [u, v] = axis.in_plane().map(Axis::index);
    let span = |j: usize| {
        footprint.upper.0[j].min(requested.upper.0[j])
            .saturating_sub(footprint.lower.0[j].max(requested.lower.0[j]))
    };
    let area = u64::from(span(u)) * u64::from(span(v));
    (area > 0).then_some(area)
}

fn observe_voxel(
    grid: Grid,
    sample: Point,
    world: Box3,
    window: &Window,
    exterior: SurfacePolicy,
    report: &mut SurfaceReport,
) -> Result<()> {
    let Cell::Solid(material) = window.get(sample)? else { return Ok(()) };
    let footprint = sample_world(grid, sample, window.level)?;
    let level_extent = grid.level_extent(window.level)?;
    for axis in Axis::ALL {
        for before in [true, false] {
            let Some(area) = visible_face_area(footprint, world, axis, before) else { continue };
            let adjacent = neighbor(level_extent, sample, axis, before);
            match adjacent {
                Some(other) => report.observe(axis, material, Some(window.get(other)?), area),
                None if exterior == SurfacePolicy::IncludeExterior => report.observe(axis, material, None, area),
                None => {}
            }
        }
    }
    Ok(())
}

pub fn surfaces<R: Read + Seek>(
    archive: &mut Archive<R>,
    request: WindowRequest,
    exterior: SurfacePolicy,
) -> Result<SurfaceReport> {
    let grid = archive.header.grid;
    let world = grid.world_box()?.intersection(request.world)
        .ok_or_else(|| Error::contract("surface window misses the archive extent"))?;
    let sampled = grid.samples_for(request.level, world)?;
    let read_samples = halo(grid.level_box(request.level)?, sampled)?;
    let read_world = read_samples.scaled(grid.scale(request.level)?)?;
    let window = read_window(archive, WindowRequest { world: read_world, ..request })?;
    let mut report = SurfaceReport {
        level: request.level,
        world,
        sample_bounds: sampled,
        examined_world: window.world,
        axis_totals: [FaceCounts::default(); 3],
        by_material: BTreeMap::new(),
        uncertain_tiles: window.faults.len(),
        body_bytes: window.costs.body_bytes,
    };
    for_each(sampled, |point| observe_voxel(grid, point, world, &window, exterior, &mut report))?;
    Ok(report)
}
