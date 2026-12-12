mod analysis;
mod args;
mod derive;
mod inspect;
mod view;

use args::{parse, parse_repeatable, Invocation};
use std::io::Write;
use voxeldrift::{Error, Result};

const USAGE: &str = "VoxelDrift v1

  pack SOURCE ARCHIVE
  synth ARCHIVE EXTENT EDGE LEVELS [--pattern bands|mosaic|patch] [--codec runs|dense|auto] [--seed N]
  ingest TEMPLATE ROWS ARCHIVE [--repeat reject|keep|replace]
  unpack ARCHIVE SOURCE
  summary ARCHIVE
  directory ARCHIVE [--level N]
  anchors ARCHIVE [--id N]
  tile ARCHIVE LEVEL@X,Y,Z [--slot N]
  sample ARCHIVE LEVEL X,Y,Z
  points ARCHIVE ADDRESSES [--tolerant] [--budget BYTES]
  window ARCHIVE LEVEL BOX [--cells] [--tolerant] [--budget BYTES]
  compare LEFT RIGHT LEVEL BOX [--examples N] [--tolerant]
  plan ARCHIVE BOX BYTES [--prefer finest|cheapest|covered]
  parent ARCHIVE LEVEL X,Y,Z
  crop ARCHIVE LEVEL BOX OUTPUT [--edge N] [--serial N]
  transcode ARCHIVE OUTPUT [--codec runs|dense|auto] [--levels N,N]
  retile ARCHIVE EDGE OUTPUT [--level N] [--codec runs|dense|auto]
  reanchor ARCHIVE OUTPUT [--level N] [--world BOX | --tiles KEY;KEY | --anchor ID] [--rename OLD=NEW]... [--slot N=MATERIAL]... [--serial N]
  audit ARCHIVE [--level N] [--world BOX] [--index-only] [--budget BYTES]
  prefix SOURCE PARTIAL
  section ARCHIVE AXIS DEPTH LEVEL BOX [--runs] [--tolerant] [--budget BYTES]
  surfaces ARCHIVE LEVEL BOX [--exterior] [--tolerant] [--budget BYTES]
  trace ARCHIVE LEVEL AXIS ORIGIN END [--tolerant] [--budget BYTES]
  delta ORIGINAL REPLACEMENT [--verify] [--tiles] [--world BOX]
  provenance ARCHIVE LEVEL BOX
  lineage ARCHIVE ANCHOR [--level N]
  survey ARCHIVE PARENT_LEVEL CHILD_LEVEL BOX [--examples N] [--budget BYTES]
  layout ARCHIVE [--level N] [--world BOX] [--alignment BYTES] [--gap BYTES]

BOX denotes x0,y0,z0:x1,y1,z1 in half-open finest-level world coordinates.
Tile keys and sample locations use coordinates at the chosen level.
Try the authored sample scans under fixtures/ for a short native workflow.
";

pub fn run(values: impl IntoIterator<Item = String>, out: &mut impl Write) -> Result<u8> {
    let mut values = values.into_iter();
    let Some(command) = values.next() else {
        write!(out, "{USAGE}")?;
        return Ok(0);
    };
    if matches!(command.as_str(), "--help" | "help" | "-h") && values.next().is_none() {
        write!(out, "{USAGE}")?;
        return Ok(0);
    }
    let invocation = match command.as_str() {
        "pack" | "unpack" | "prefix" => parse(values, 2, &[], &[]),
        "synth" => parse(values, 4, &[], &["pattern", "codec", "seed"]),
        "ingest" => parse(values, 3, &[], &["repeat"]),
        "summary" => parse(values, 1, &[], &[]),
        "directory" => parse(values, 1, &[], &["level"]),
        "anchors" => parse(values, 1, &[], &["id"]),
        "tile" => parse(values, 2, &[], &["slot"]),
        "sample" | "parent" => parse(values, 3, &[], &[]),
        "points" => parse(values, 2, &["tolerant"], &["budget"]),
        "window" => parse(values, 3, &["cells", "tolerant"], &["budget"]),
        "compare" => parse(values, 4, &["tolerant"], &["examples"]),
        "plan" => parse(values, 3, &[], &["prefer"]),
        "crop" => parse(values, 4, &[], &["edge", "serial"]),
        "transcode" => parse(values, 2, &[], &["codec", "levels"]),
        "retile" => parse(values, 3, &[], &["codec", "level"]),
        "reanchor" => parse_repeatable(values, 2, &[], &["level", "world", "tiles", "anchor", "rename", "slot", "serial"], &["rename", "slot"]),
        "audit" => parse(values, 1, &["index-only"], &["level", "world", "budget"]),
        "section" => parse(values, 5, &["runs", "tolerant"], &["budget"]),
        "surfaces" => parse(values, 3, &["exterior", "tolerant"], &["budget"]),
        "trace" => parse(values, 5, &["tolerant"], &["budget"]),
        "delta" => parse(values, 2, &["verify", "tiles"], &["world"]),
        "provenance" => parse(values, 3, &[], &[]),
        "lineage" => parse(values, 2, &[], &["level"]),
        "survey" => parse(values, 4, &[], &["examples", "budget"]),
        "layout" => parse(values, 1, &[], &["level", "world", "alignment", "gap"]),
        _ => return Err(Error::contract(format!("unknown command {command:?}. Use help for known commands"))),
    }?;
    dispatch(&command, invocation, out)
}

fn dispatch(command: &str, invocation: Invocation, output: &mut impl Write) -> Result<u8> {
    match command {
        "audit" => return inspect::audit(invocation, output),
        "prefix" => return inspect::prefix(invocation, output),
        "summary" => inspect::summary(invocation, output)?,
        "directory" => inspect::directory(invocation, output)?,
        "anchors" => inspect::anchors(invocation, output)?,
        "pack" => derive::pack(invocation, output)?,
        "synth" => derive::synth(invocation, output)?,
        "ingest" => derive::ingest(invocation, output)?,
        "unpack" => derive::unpack(invocation, output)?,
        "crop" => derive::crop(invocation, output)?,
        "transcode" => derive::transcode(invocation, output)?,
        "retile" => derive::retile(invocation, output)?,
        "reanchor" => derive::reanchor(invocation, output)?,
        "tile" => view::tile(invocation, output)?,
        "sample" => view::sample(invocation, output)?,
        "points" => analysis::points(invocation, output)?,
        "window" => view::window(invocation, output)?,
        "compare" => view::compare(invocation, output)?,
        "plan" => view::plan(invocation, output)?,
        "parent" => view::parent(invocation, output)?,
        "section" => analysis::section(invocation, output)?,
        "surfaces" => analysis::surfaces(invocation, output)?,
        "trace" => analysis::trace(invocation, output)?,
        "delta" => analysis::delta_report(invocation, output)?,
        "provenance" => analysis::provenance(invocation, output)?,
        "lineage" => analysis::lineage(invocation, output)?,
        "survey" => analysis::hierarchy(invocation, output)?,
        "layout" => analysis::layout(invocation, output)?,
        _ => unreachable!(),
    }
    Ok(0)
}
