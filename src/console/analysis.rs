use super::args::Invocation;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use voxeldrift::audit::{delta, material_trace, propagated_anchors};
use voxeldrift::projection::{
    section as inspect_section, surfaces as inspect_surfaces, trace as inspect_trace,
    read_points, Axis, Line, ObservationAddress, PointState, ReadPolicy, SectionRequest, SurfacePolicy, WindowRequest,
};
use voxeldrift::tiles::Box3;
use voxeldrift::{Error, Result};

fn read_policy(args: &Invocation) -> ReadPolicy {
    if args.flag("tolerant") {
        ReadPolicy::Tolerant
    } else {
        ReadPolicy::Strict
    }
}

fn window_request(args: &Invocation, level: usize, world: usize) -> Result<WindowRequest> {
    Ok(WindowRequest {
        level: args.value(level, "level")?,
        world: args.value(world, "world box")?,
        budget: args.parse_option("budget")?,
        policy: read_policy(args),
        backfill: args.parse_option("backfill")?,
    })
}

pub fn section(args: Invocation, out: &mut impl Write) -> Result<()> {
    let mut archive = args.archive(0)?;
    let request = SectionRequest {
        axis: args.value(1, "axis")?,
        depth: args.value(2, "world depth")?,
        level: args.value(3, "level")?,
        world: args.value(4, "world box")?,
        policy: read_policy(&args),
        budget: args.parse_option("budget")?,
        backfill: args.parse_option("backfill")?,
    };
    let report = inspect_section(&mut archive, request)?;
    writeln!(out,
        "section axis={} level={} sample_depth={} world={} rows={} area={} empty={} unknown={} transitions={} faults={} body_bytes={}",
        report.axis.name(), report.level, report.sample_depth, report.world, report.rows.len(),
        report.area.total(), report.area.empty, report.area.unknown, report.distinct_edges, report.fault_tiles, report.stats.body_bytes
    )?;
    for (material, area) in report.area.material {
        writeln!(out, "section-material material={material} area={area}")?;
    }
    if args.flag("runs") {
        for row in report.rows {
            for run in row.runs {
                writeln!(out, "section-run row={} start={} end={} state={} area={}", row.v, run.u, run.end, run.state, run.area)?;
            }
        }
    }
    Ok(())
}

pub fn surfaces(args: Invocation, out: &mut impl Write) -> Result<()> {
    let mut archive = args.archive(0)?;
    let request = window_request(&args, 1, 2)?;
    let exterior = if args.flag("exterior") { SurfacePolicy::IncludeExterior } else { SurfacePolicy::InsideArchive };
    let result = inspect_surfaces(&mut archive, request, exterior)?;
    writeln!(out, "faces level={} world={} halo={} samples={} faults={} body_bytes={}",
        result.level, result.world, result.examined_world, result.sample_bounds, result.uncertain_tiles, result.body_bytes)?;
    for (axis, counts) in Axis::ALL.into_iter().zip(result.axis_totals) {
        writeln!(out, "face-axis axis={} measured_air={} material_contact={} unknown_contact={} exterior={}",
            axis.name(), counts.measured_air, counts.material_contact, counts.unknown_contact, counts.exterior)?;
    }
    for (name, material) in result.by_material {
        writeln!(out, "face-material material={name} measured_air={} material_contact={} unknown_contact={} exterior={}",
            material.measured_air, material.material_contact, material.unknown_contact, material.exterior)?;
    }
    Ok(())
}

pub fn trace(args: Invocation, out: &mut impl Write) -> Result<()> {
    let mut archive = args.archive(0)?;
    let axis: Axis = args.value(2, "axis")?;
    let line = Line {
        axis,
        origin: args.value(3, "world origin")?,
        end: args.value(4, "world end")?,
    };
    let request = WindowRequest {
        level: args.value(1, "level")?,
        world: archive.header.grid.world_box()?,
        budget: args.parse_option("budget")?,
        policy: read_policy(&args),
        backfill: args.parse_option("backfill")?,
    };
    let result = inspect_trace(&mut archive, request, line)?;
    writeln!(out, "trace level={} axis={} world={} known={} unknown={} body_bytes={}",
        result.level, result.line.axis.name(), result.covered, result.known_length, result.unknown_length, result.body_bytes)?;
    for run in result.runs {
        writeln!(out,
            "trace-run first={} last={} world_start={} world_end={} value={}",
            run.first, run.last, run.world_start, run.world_end, run.cell
        )?;
    }
    Ok(())
}

fn number_or_missing(number: Option<u32>) -> String {
    number.map(|value| value.to_string()).unwrap_or_else(|| "-".to_owned())
}

fn digest_or_missing(number: Option<u32>) -> String {
    number.map(|value| format!("{value:08x}")).unwrap_or_else(|| "-".to_owned())
}

pub fn delta_report(args: Invocation, out: &mut impl Write) -> Result<()> {
    let mut original = args.archive(0)?;
    let mut replacement = args.archive(1)?;
    let world: Option<Box3> = args.parse_option("world")?;
    let report = delta(&mut original, &mut replacement, world, args.flag("verify"))?;
    writeln!(out, "delta original={} replacement={} tiles={} known_before={} known_after={} bytes_before={} bytes_after={}",
        report.original_serial, report.replacement_serial, report.tiles.len(), report.known_before, report.known_after,
        report.physical_before, report.physical_after)?;
    for (change, count) in report.classes {
        writeln!(out, "delta-class type={} count={count}", change.name())?;
    }
    if args.flag("tiles") {
        for item in report.tiles {
            let detail = item.detail.as_deref().unwrap_or("-");
            writeln!(out, "delta-tile key={} change={} before_anchor={} after_anchor={} before_length={} after_length={} before_digest={} after_digest={} detail={detail}",
                item.key, item.change.name(), number_or_missing(item.original_anchor), number_or_missing(item.replacement_anchor),
                number_or_missing(item.original_bytes), number_or_missing(item.replacement_bytes),
                digest_or_missing(item.original_digest), digest_or_missing(item.replacement_digest))?;
        }
    }
    Ok(())
}

pub fn provenance(args: Invocation, out: &mut impl Write) -> Result<()> {
    let mut archive = args.archive(0)?;
    let window: Box3 = args.value(2, "world box")?;
    let level = args.value(1, "level")?;
    let report = material_trace(&mut archive, level, window)?;
    writeln!(out, "provenance serial={} level={level} world={} occupied={} empty={} unknown={} body_bytes={} verified={}",
        report.serial, report.covered, report.occupied_volume(), report.empty_volume, report.unmeasured_volume,
        report.body_bytes, report.verified_tiles)?;
    for (key, usage) in report.definitions {
        writeln!(out, "definition material={} slot={} anchor={} cells={} world_volume={} tiles={}",
            key.material, key.slot, key.declared_by, usage.cells, usage.world_volume, usage.tiles)?;
    }
    for (anchor, count) in report.referenced_anchors {
        writeln!(out, "material-anchor id={anchor} samples={count}")?;
    }
    Ok(())
}

pub fn lineage(args: Invocation, out: &mut impl Write) -> Result<()> {
    let archive = args.archive(0)?;
    let anchor = args.value(1, "anchor identifier")?;
    if anchor == 0 {
        return Err(Error::contract("anchor identifier must be positive"));
    }
    for descendant in propagated_anchors(&archive, anchor, args.parse_option("level")?)? {
        let chain = descendant.reaches.iter().map(ToString::to_string).collect::<Vec<_>>().join(",");
        writeln!(out, "lineage anchor={} direct={} chain={chain} tiles={}",
            descendant.anchor_id, descendant.direct, descendant.tiles.len())?;
        for key in descendant.tiles {
            writeln!(out, "lineage-tile anchor={} key={key}", descendant.anchor_id)?;
        }
    }
    Ok(())
}

pub fn hierarchy(args: Invocation, out: &mut impl Write) -> Result<()> {
    let mut archive = args.archive(0)?;
    let request = window_request(&args, 1, 3)?;
    let child = args.value(2, "child level")?;
    let examples = args.parse_option("examples")?.unwrap_or(6);
    let report = voxeldrift::octants::survey(&mut archive, request, child, examples)?;
    writeln!(out, "survey parent={} child={} examined={} evidence_volume={} body_bytes={}",
        report.parent_level, report.child_level, report.examined, report.evidence_volume, report.data_cost)?;
    for (verdict, count) in report.verdicts {
        writeln!(out, "survey-result verdict={} count={count}", verdict.name())?;
    }
    for (class, count) in report.support_classes {
        writeln!(out, "survey-class support={} count={count}", class.name())?;
    }
    for item in report.examples {
        writeln!(out, "survey-example point={} parent={} support={} verdict={} child_known={} child_unknown={}",
            item.point, item.parent, item.class.name(), item.verdict.name(), item.child_support.known(), item.child_support.unknown)?;
    }
    Ok(())
}

pub fn layout(args: Invocation, out: &mut impl Write) -> Result<()> {
    let archive = args.archive(0)?;
    let request = voxeldrift::audit::LayoutRequest::new(
        args.parse_option("level")?,
        args.parse_option("world")?,
        args.parse_option("alignment")?.unwrap_or(1),
        args.parse_option("gap")?.unwrap_or(0),
    )?;
    let report = voxeldrift::audit::layout(&archive, request)?;
    writeln!(out, "layout selected={} extents={} useful={} planned={} waste={} present={} missing={} physical_end={} declared_end={}",
        report.selected_tiles, report.extents.len(), report.useful_bytes, report.planned_bytes, report.waste_bytes(),
        report.physically_present, report.missing_bytes(), report.physical_end, report.declared_end)?;
    for item in report.extents {
        writeln!(out, "extent start={} end={} keys={} useful={} present={}",
            item.range.start, item.range.end, item.tile_keys.len(), item.useful, item.physical)?;
    }
    Ok(())
}

fn address_list(path: &str) -> Result<Vec<ObservationAddress>> {
    let mut stream = BufReader::new(File::open(path)?);
    let mut buffer = String::new();
    let mut items = Vec::new();
    let mut number = 0usize;
    loop {
        buffer.clear();
        if stream.by_ref().take(129).read_line(&mut buffer)? == 0 {
            break;
        }
        number += 1;
        let text = buffer.split('#').next().unwrap_or("").trim();
        if buffer.len() > 128 {
            return Err(Error::contract(format!("point list line {number} too long")));
        }
        if text.is_empty() {
            continue;
        }
        let mut parts = text.split_whitespace();
        match (parts.next(), parts.next(), parts.next()) {
            (Some(level), Some(point), None) => {
                let level = level.parse().map_err(|_| Error::contract(format!("invalid level on point list line {number}")))?;
                items.push(ObservationAddress { level, point: point.parse()? });
            }
            _ => return Err(Error::contract(format!("point list line {number} requires level and point"))),
        }
        if items.len() > 500_000 {
            return Err(Error::contract("batch contains too many point addresses"));
        }
    }
    Ok(items)
}

pub fn points(args: Invocation, out: &mut impl Write) -> Result<()> {
    let mut archive = args.archive(0)?;
    let items = address_list(args.operand(1))?;
    let report = read_points(&mut archive, &items, read_policy(&args), args.parse_option("budget")?)?;
    writeln!(out, "points count={} selected_tiles={} verified={} measured={} absent={} unconfirmed={} body_bytes={}",
        report.results.len(), report.selected_tiles, report.verified_tiles, report.observed(), report.absent(),
        report.unconfirmed(), report.body_bytes)?;
    for item in report.results {
        let point = item.input.point;
        let level = item.input.level;
        let value = match item.state {
            PointState::Found(cell) => cell.to_string(),
            PointState::Absent => "absent".to_owned(),
            PointState::Failed => "unconfirmed".to_owned(),
        };
        writeln!(out, "point level={level} location={point} tile={} slot={} value={value}", item.tile, item.slot)?;
    }
    for fault in report.faults {
        writeln!(out, "point-fault key={} reason={}", fault.key, fault.reason)?;
    }
    Ok(())
}
