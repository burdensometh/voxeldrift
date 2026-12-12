use super::args::Invocation;
use std::io::Write;
use voxeldrift::octants::{choose, parent_report, LevelPreference};
use voxeldrift::projection::{compare as compare_windows, damage as damage_report, read_window, ReadPolicy, WindowRequest};
use voxeldrift::tiles::{for_each, Point, TileKey};
use voxeldrift::{Error, Result};

fn policy(args: &Invocation) -> ReadPolicy {
    if args.flag("tolerant") { ReadPolicy::Tolerant } else { ReadPolicy::Strict }
}

pub fn tile(args: Invocation, out: &mut impl Write) -> Result<()> {
    let mut archive = args.archive(0)?;
    let key: TileKey = args.value(1, "tile key")?;
    let bounds = archive.header.grid.tile_box(key)?;
    let Some(result) = archive.read_tile(key)? else {
        writeln!(out, "tile key={key} samples={bounds} status=missing")?;
        return Ok(());
    };
    let row = result.descriptor;
    let catalog = archive.catalog.get(row.anchor)?;
    writeln!(
        out, "tile key={key} samples={bounds} status=verified anchor={} codec={} offset={} length={} measured={} solid={} digest={:08x}",
        row.anchor, row.codec.name(), row.offset, row.length, row.stats.measured, row.stats.solid, row.digest
    )?;
    if let Some(slot) = args.parse_option("slot")? {
        let point = archive.header.grid.point_for(key, slot)?;
        let local = result.tile.get(slot)?;
        let cell = catalog.cell(local)?;
        writeln!(out, "slot position={slot} point={point} inside={} symbol={} cell={cell}", bounds.contains(point), local.symbol())?;
    }
    Ok(())
}

pub fn sample(args: Invocation, out: &mut impl Write) -> Result<()> {
    let mut archive = args.archive(0)?;
    let level = args.value(1, "level")?;
    let point = args.value(2, "sample point")?;
    let (key, slot) = archive.header.grid.tile_for(level, point)?;
    let cell = archive.locate(level, point)?;
    let stats = archive.stats();
    writeln!(out, "sample level={level} point={point} tile={key} slot={slot} value={cell} body_bytes={}", stats.body_bytes)?;
    Ok(())
}

pub fn window(args: Invocation, out: &mut impl Write) -> Result<()> {
    let mut archive = args.archive(0)?;
    let request = WindowRequest {
        level: args.value(1, "level")?,
        world: args.value(2, "world box")?,
        budget: args.parse_option("budget")?,
        policy: policy(&args),
    };
    let result = read_window(&mut archive, request)?;
    let counts = result.coverage();
    writeln!(
        out, "window level={} world={} samples={} count={} empty={} solid={} unknown={} damaged={} body_bytes={} seeks={} reads={} verified={} absent={} faults={} digest={:016x}",
        result.level, result.world, result.samples, counts.total(), counts.empty, counts.solid, counts.unknown, counts.damaged,
        result.costs.body_bytes, result.costs.seeks, result.costs.reads, result.costs.tiles_verified,
        result.missing_tiles, result.faults.len(), result.content_digest()
    )?;
    for key in &result.inspected {
        writeln!(out, "used key={key}")?;
    }
    for fault in &result.faults {
        writeln!(out, "fault key={} reason={}", fault.key, fault.reason)?;
    }
    for (name, count) in counts.materials {
        writeln!(out, "material name={name} count={count}")?;
    }
    if args.flag("cells") {
        for_each(result.samples, |point| {
            writeln!(out, "cell point={point} value={}", result.get(point)?)?;
            Ok(())
        })?;
    }
    Ok(())
}

pub fn damage(args: Invocation, out: &mut impl Write) -> Result<()> {
    let mut archive = args.archive(0)?;
    let request = WindowRequest {
        level: args.value(1, "level")?,
        world: args.value(2, "world box")?,
        budget: None,
        policy: ReadPolicy::Tolerant,
    };
    let report = damage_report(&mut archive, request)?;
    let footprint = report.footprint.map(|box3| box3.to_string()).unwrap_or_else(|| "none".to_owned());
    writeln!(out,
        "damage declared={} measured={} unknown={} damaged={} footprint={footprint} faults={} clean={}",
        report.declared, report.measured, report.unknown, report.damaged, report.faults.len(), report.clean()
    )?;
    for key in report.faults {
        writeln!(out, "damage-fault key={key}")?;
    }
    Ok(())
}

pub fn compare(args: Invocation, out: &mut impl Write) -> Result<()> {
    let mut left = args.archive(0)?;
    let mut right = args.archive(1)?;
    let request = WindowRequest {
        level: args.value(2, "level")?,
        world: args.value(3, "world box")?,
        budget: None,
        policy: policy(&args),
    };
    let report = compare_windows(&mut left, &mut right, request, args.parse_option("examples")?.unwrap_or(8))?;
    writeln!(out,
        "compare samples={} left_digest={:016x} right_digest={:016x} left_measured={} right_measured={}",
        report.samples, report.left_digest, report.right_digest, report.left.measured(), report.right.measured()
    )?;
    for (relation, count) in report.kinds {
        writeln!(out, "relation type={} count={count}", relation.name())?;
    }
    for ((a, b), count) in report.transitions {
        writeln!(out, "transition left={a} right={b} count={count}")?;
    }
    for item in report.differences {
        writeln!(out, "difference point={} type={} left={} right={}", item.point, item.relation.name(), item.left, item.right)?;
    }
    Ok(())
}

pub fn plan(args: Invocation, out: &mut impl Write) -> Result<()> {
    let archive = args.archive(0)?;
    let preference = match args.option("prefer") {
        Some("covered") => LevelPreference::MostCovered,
        Some("cheapest") => LevelPreference::Cheapest,
        Some("finest") | None => LevelPreference::Finest,
        _ => return Err(Error::contract("preference must be finest, cheapest or covered")),
    };
    let estimate = choose(&archive, args.value(1, "world box")?, args.value(2, "body bytes")?, preference)?;
    let level = estimate.selected.map(|level| level.to_string()).unwrap_or_else(|| "none".to_owned());
    writeln!(out, "plan selected={level} world={} budget={}", estimate.requested, estimate.body_budget)?;
    for item in estimate.choices {
        let g = item.grade;
        writeln!(out,
            "estimate level={} scale={} samples={} body_bytes={} indexed={} measured_min={} measured_max={} full_tiles={} partial_tiles={}",
            item.level, item.scale, item.samples, g.body_bytes, g.indexed_samples,
            g.measured_min, g.measured_max, g.full_tiles, g.partial_tiles
        )?;
        for key in item.keys {
            writeln!(out, "candidate key={key}")?;
        }
    }
    Ok(())
}

pub fn parent(args: Invocation, out: &mut impl Write) -> Result<()> {
    let mut archive = args.archive(0)?;
    let level = args.value(1, "level")?;
    let point: Point = args.value(2, "parent coordinate")?;
    let report = parent_report(&mut archive, level, point)?;
    writeln!(
        out, "parent level={level} point={point} world={} state={} class={} child_cells={} support={} empty={} unknown={} agrees={}",
        report.support_box, report.parent, report.class.name(), report.child_cells, report.support.total(),
        report.support.empty, report.support.unknown, report.agrees
    )?;
    for (material, count) in report.support.solid {
        writeln!(out, "support material={material} volume={count}")?;
    }
    Ok(())
}
