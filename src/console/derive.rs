use super::args::Invocation;
use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Write};
use voxeldrift::package::{ingest_rows, pack_path, parse_volume_path, write_volume, OnRepeat, PackSummary, Pattern, SampleDesign};
use voxeldrift::projection::{
    crop as crop_package, reanchor as reanchor_package, retile as retile_package, transcode as transcode_package,
    ReanchorRequest, Rename, RetileRequest, Selection, SlotEdit, WindowRequest,
};
use voxeldrift::tiles::{Grid, TileCodec, TileKey};
use voxeldrift::{Error, Result};

fn print_pack(report: PackSummary, output: &mut impl Write) -> Result<()> {
    writeln!(
        output,
        "pack serial={} extent={} edge={} levels={} anchors={} tiles={} runs={} dense={} body_bytes={} archive_bytes={} directory_digest={:08x}",
        report.header.serial,
        report.header.grid.extent,
        report.header.grid.edge,
        report.header.grid.levels,
        report.header.anchor_count,
        report.header.tile_count,
        report.run_tiles,
        report.dense_tiles,
        report.payload_bytes,
        report.header.declared_end,
        report.directory_digest
    )?;
    Ok(())
}

fn codec(args: &Invocation) -> Result<Option<TileCodec>> {
    match args.option("codec") {
        Some("dense") => Ok(Some(TileCodec::Dense)),
        Some("runs") => Ok(Some(TileCodec::Runs)),
        Some("auto") | None => Ok(None),
        _ => Err(Error::contract("codec must be runs, dense or auto")),
    }
}

fn levels(args: &Invocation) -> Result<Option<Vec<u8>>> {
    args.option("levels").map(|value| {
        value.split(',').map(|item| item.parse().map_err(|_| Error::contract("levels must be comma-separated integers"))).collect()
    }).transpose()
}

pub fn pack(args: Invocation, output: &mut impl Write) -> Result<()> {
    let package = parse_volume_path(args.operand(0))?;
    print_pack(pack_path(&package, args.operand(1))?, output)
}

pub fn unpack(args: Invocation, output: &mut impl Write) -> Result<()> {
    let mut archive = args.archive(0)?;
    let package = transcode_package(&mut archive, None, None)?;
    let path = args.operand(1);
    let target = OpenOptions::new().create_new(true).write(true).open(path)?;
    let mut writer = BufWriter::new(target);
    write_volume(&package, &mut writer)?;
    writer.flush()?;
    writeln!(output, "unpack serial={} tiles={} anchors={} output={path}", package.serial, package.tiles.len(), package.catalog.len())?;
    Ok(())
}

pub fn crop(args: Invocation, output: &mut impl Write) -> Result<()> {
    let mut archive = args.archive(0)?;
    let request = WindowRequest::strict(args.value(1, "level")?, args.value(2, "world box")?);
    let edge = args.parse_option("edge")?.unwrap_or(archive.header.grid.edge);
    let serial = args.parse_option("serial")?.unwrap_or(archive.header.serial);
    let result = crop_package(&mut archive, request, edge, serial)?;
    let packed = pack_path(&result.package, args.operand(3))?;
    writeln!(output,
        "crop world={} source_level={} source_digest={:016x} empty={} solid={} unknown={}",
        result.input_world, result.source_level, result.source_digest,
        result.coverage.empty, result.coverage.solid, result.coverage.unknown
    )?;
    print_pack(packed, output)
}

pub fn transcode(args: Invocation, output: &mut impl Write) -> Result<()> {
    let mut archive = args.archive(0)?;
    let levels = levels(&args)?;
    let result = transcode_package(&mut archive, codec(&args)?, levels.as_deref())?;
    print_pack(pack_path(&result, args.operand(1))?, output)
}

pub fn synth(args: Invocation, output: &mut impl Write) -> Result<()> {
    let pattern = match args.option("pattern") {
        None | Some("bands") => Pattern::Bands,
        Some("mosaic") => Pattern::Mosaic,
        Some("patch") => Pattern::Patch,
        _ => return Err(Error::contract("pattern must be bands, mosaic or patch")),
    };
    let seed = args.parse_option("seed")?.unwrap_or(27);
    let grid = Grid::new(args.value(1, "extent")?, args.value(2, "edge")?, args.value(3, "levels")?)?;
    let design = SampleDesign { grid, serial: seed, seed, pattern, codec: codec(&args)? };
    let package = design.build()?;
    writeln!(output, "synth pattern={} seed={seed}", pattern.name())?;
    print_pack(pack_path(&package, args.operand(0))?, output)
}

pub fn ingest(args: Invocation, output: &mut impl Write) -> Result<()> {
    let policy = match args.option("repeat") {
        None | Some("reject") => OnRepeat::Reject,
        Some("keep") => OnRepeat::Keep,
        Some("replace") => OnRepeat::Replace,
        _ => return Err(Error::contract("repeat policy must be reject, keep or replace")),
    };
    let package = parse_volume_path(args.operand(0))?;
    let rows = BufReader::new(File::open(args.operand(1))?);
    let (next, counts) = ingest_rows(package, rows, policy)?;
    let report = pack_path(&next, args.operand(2))?;
    writeln!(output, "ingest rows={} requested={} new={} matching={} retained={} replaced={} new_tiles={}",
        counts.records, counts.requested_samples, counts.new_samples, counts.matching_samples,
        counts.retained_samples, counts.replaced_samples, counts.new_tiles)?;
    print_pack(report, output)
}

pub fn retile(args: Invocation, output: &mut impl Write) -> Result<()> {
    let mut archive = args.archive(0)?;
    let request = RetileRequest {
        edge: args.value(1, "edge")?,
        level: args.parse_option("level")?,
        codec: codec(&args)?,
    };
    let result = retile_package(&mut archive, request)?;
    let packed = pack_path(&result.package, args.operand(2))?;
    writeln!(output, "retile source_tiles={} output_tiles={} measured={} anchors={}",
        result.source_tiles, result.package.tiles.len(), result.measured, result.borrowed_anchors)?;
    print_pack(packed, output)
}

fn selection(args: &Invocation) -> Result<Selection> {
    let level = args.parse_option::<u8>("level")?;
    let world = args.parse_option("world")?;
    let tiles = args.option("tiles");
    let anchor = args.parse_option::<u32>("anchor")?;
    let chosen = [world.is_some(), tiles.is_some(), anchor.is_some()].into_iter().filter(|&item| item).count();
    if chosen != 1 {
        return Err(Error::contract("reanchor requires exactly one of --world, --tiles or --anchor"));
    }
    if let Some(world) = world {
        let level = level.ok_or_else(|| Error::contract("reanchor --world requires --level"))?;
        return Ok(Selection::World { level, world });
    }
    if let Some(text) = tiles {
        let mut keys = Vec::new();
        for word in text.split(';') {
            keys.push(word.parse::<TileKey>()?);
        }
        if level.is_some() {
            return Err(Error::contract("reanchor --tiles encodes its own levels; omit --level"));
        }
        return Ok(Selection::Tiles(keys));
    }
    Ok(Selection::Anchor { id: anchor.expect("anchor selection"), level })
}

fn split_edit<'a>(text: &'a str, label: &str) -> Result<(&'a str, &'a str)> {
    text.split_once('=').ok_or_else(|| Error::contract(format!("reanchor --{label} expects LEFT=RIGHT, got {text:?}")))
}

fn reanchor_request(args: &Invocation) -> Result<ReanchorRequest> {
    let mut renames = Vec::new();
    for text in args.repeated("rename") {
        let (from, to) = split_edit(text, "rename")?;
        renames.push(Rename { from: from.to_owned(), to: to.to_owned() });
    }
    let mut slots = Vec::new();
    for text in args.repeated("slot") {
        let (slot, material) = split_edit(text, "slot")?;
        let slot = slot.parse().map_err(|_| Error::contract(format!("invalid material slot {slot:?}")))?;
        slots.push(SlotEdit { slot, material: material.to_owned() });
    }
    if renames.is_empty() && slots.is_empty() {
        return Err(Error::contract("reanchor requires at least one --rename or --slot edit"));
    }
    Ok(ReanchorRequest { selection: selection(args)?, renames, slots })
}

pub fn reanchor(args: Invocation, output: &mut impl Write) -> Result<()> {
    let mut archive = args.archive(0)?;
    let request = reanchor_request(&args)?;
    let serial = args.parse_option::<u64>("serial")?.unwrap_or(archive.header.serial);
    let mut result = reanchor_package(&mut archive, request)?;
    result.package.serial = serial;
    let packed = pack_path(&result.package, args.operand(1))?;
    writeln!(output, "reanchor source_serial={} serial={serial} selected_tiles={} edited_slots={} anchors={}",
        archive.header.serial, result.selected_tiles, result.edited_slots, result.changes.len())?;
    for change in &result.changes {
        writeln!(output, "reanchor-anchor from={} to={} tiles={}", change.from, change.to, change.tiles)?;
    }
    print_pack(packed, output)
}
