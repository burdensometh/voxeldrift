use super::args::Invocation;
use std::io::Write;
use voxeldrift::audit::{audit as audit_archive, check_prefix, inventory, PrefixMismatch, Verification};
use voxeldrift::tiles::Box3;
use voxeldrift::Result;

pub fn summary(args: Invocation, out: &mut impl Write) -> Result<()> {
    let archive = args.archive(0)?;
    let header = archive.header;
    let report = inventory(&archive)?;
    writeln!(
        out, "archive version=1 serial={} extent={} edge={} levels={} anchors={} tiles={} body_bytes={} physical={} declared={} complete={} damage={}",
        header.serial, header.grid.extent, header.grid.edge, header.grid.levels, header.anchor_count,
        header.tile_count, report.declared_body_bytes, archive.physical_len, header.declared_end, report.complete,
        archive.has_damage()
    )?;
    for (number, level) in report.levels {
        writeln!(out,
            "level number={number} extent={} tiles={} dense={} runs={} body_bytes={} measured={} solids={} missing_bytes={}",
            header.grid.level_extent(number)?, level.tiles, level.dense, level.runs, level.body_bytes,
            level.measured, level.solid, level.missing_body_bytes
        )?;
    }
    for (id, anchor) in report.anchors {
        let level = anchor.earliest_level.map(|value| value.to_string()).unwrap_or_else(|| "-".to_owned());
        writeln!(out,
            "anchor id={id} definitions={} materials={} direct={} ancestry={} first_level={level}",
            anchor.definitions, anchor.materials, anchor.direct_tiles, anchor.chain_memberships
        )?;
    }
    Ok(())
}

pub fn directory(args: Invocation, out: &mut impl Write) -> Result<()> {
    let archive = args.archive(0)?;
    let level = args.parse_option::<u8>("level")?;
    if let Some(level) = level {
        archive.header.grid.scale(level)?;
    }
    for entry in archive.directory.physical() {
        if level.is_some_and(|level| entry.key.level != level) {
            continue;
        }
        writeln!(out,
            "entry key={} world={} anchor={} encoding={} offset={} length={} measured={} solid={} runs={} digest={:08x}",
            entry.key, archive.header.grid.tile_world_box(entry.key)?, entry.anchor, entry.codec.name(),
            entry.offset, entry.length, entry.stats.measured, entry.stats.solid, entry.runs, entry.digest
        )?;
    }
    Ok(())
}

pub fn anchors(args: Invocation, out: &mut impl Write) -> Result<()> {
    let archive = args.archive(0)?;
    let selected = args.parse_option::<u32>("id")?;
    if let Some(id) = selected {
        archive.catalog.get(id)?;
    }
    for anchor in archive.catalog.descriptors() {
        if selected.is_some_and(|id| id != anchor.id) {
            continue;
        }
        let resolved = archive.catalog.get(anchor.id)?;
        let chain = resolved.chain().iter().map(ToString::to_string).collect::<Vec<_>>().join(",");
        writeln!(out, "anchor id={} chain={chain} materials={}", anchor.id, resolved.len())?;
        for (slot, name, source) in resolved.entries() {
            writeln!(out, "material anchor={} slot={slot} name={name} source={source}", anchor.id)?;
        }
    }
    Ok(())
}

pub fn audit(args: Invocation, out: &mut impl Write) -> Result<u8> {
    let mut archive = args.archive(0)?;
    let level = args.parse_option::<u8>("level")?;
    let window = args.parse_option::<Box3>("world")?;
    archive.set_body_budget(args.parse_option("budget")?);
    let verification = if args.flag("index-only") { Verification::Physical } else { Verification::Payload };
    let report = audit_archive(&mut archive, level, window, verification)?;
    writeln!(out,
        "audit serial={} physical={} declared={} rows={} verified={} failed={} measured={} body_bytes={} metadata_bytes={}",
        report.serial, report.physical_len, report.declared_end, report.rows.len(), report.verified(),
        report.failed(), report.total_measured(), report.stats.body_bytes, report.stats.metadata_bytes
    )?;
    let code = if report.failed() > 0 { 2 } else { 0 };
    for row in report.rows {
        writeln!(out,
            "health key={} status={} world={} anchor={} offset={} length={} measured={} solid={} digest={:08x}",
            row.key, row.status(), row.bounds, row.anchor, row.offset, row.length, row.measured, row.solid, row.digest
        )?;
        if let Some((cause, details)) = row.failure {
            writeln!(out, "cause key={} type={} details={details}", row.key, cause.name())?;
        }
    }
    Ok(code)
}

pub fn prefix(args: Invocation, out: &mut impl Write) -> Result<u8> {
    let source = args.archive(0)?;
    let mut prefix = args.archive(1)?;
    let state = check_prefix(&source, &mut prefix)?;
    let next = state.first_incomplete.map(|key| key.to_string()).unwrap_or_else(|| "none".to_owned());
    let code = if state.mismatch.is_some() { 2 } else { 0 };
    writeln!(out,
        "prefix physical={} verified_tiles={} next={next} verified_end={} compatible={}",
        state.physical_len, state.complete_tiles, state.earliest_unverified, state.mismatch.is_none()
    )?;
    match state.mismatch {
        Some(PrefixMismatch::Header) => writeln!(out, "mismatch kind=header")?,
        Some(PrefixMismatch::MaterialCatalog) => writeln!(out, "mismatch kind=catalog")?,
        Some(PrefixMismatch::Directory(key)) => writeln!(out, "mismatch kind=directory key={key}")?,
        Some(PrefixMismatch::Payload(key, reason)) => writeln!(out, "mismatch kind=payload key={key} reason={reason}")?,
        None => {}
    }
    Ok(code)
}
