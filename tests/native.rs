use std::io::Cursor;
use voxeldrift::audit::{audit, check_prefix, delta, layout, material_trace, Change, LayoutRequest, Verification};
use voxeldrift::octants::{choose, parent_report, survey, LevelPreference, ParentClass, Verdict};
use voxeldrift::package::{ingest_rows, pack, parse_volume, write_volume, Archive, OnRepeat, Package};
use voxeldrift::projection::{
    compare, crop, read_points, read_window, retile, section, surfaces, trace, Axis, Line,
    ObservationAddress, PointState, ReadPolicy, Relation, RetileRequest, SectionRequest,
    SurfacePolicy, WindowRequest,
};
use voxeldrift::tiles::{morton_decode, morton_encode, Cell, Point, TileKey};

const BASIN: &str = include_str!("../fixtures/basin.vxsrc");
const LEDGE: &str = include_str!("../fixtures/ledge.vxsrc");

fn encoded(input: &str) -> Vec<u8> {
    bytes(&parse_volume(input.as_bytes()).unwrap())
}

fn bytes(package: &Package) -> Vec<u8> {
    let mut result = Cursor::new(Vec::new());
    let summary = pack(package, &mut result).unwrap();
    let bytes = result.into_inner();
    assert_eq!(summary.header.declared_end, bytes.len() as u64);
    bytes
}

fn open(bytes: Vec<u8>) -> Archive<Cursor<Vec<u8>>> {
    Archive::open(Cursor::new(bytes)).unwrap()
}

#[test]
fn round_trips_anchors_morton_and_boundary_slots() {
    for edge in [2u16, 4, 8] {
        for slot in 0..u32::from(edge).pow(3) {
            assert_eq!(morton_encode(morton_decode(slot, edge).unwrap(), edge).unwrap(), slot);
        }
    }
    let mut file = open(encoded(BASIN));
    let anchor = file.catalog.get(11).unwrap();
    assert_eq!(anchor.source(1).unwrap(), 10);
    assert_eq!(anchor.source(2).unwrap(), 11);
    assert_eq!(anchor.chain(), &[10, 11]);
    let cell = file.locate(0, Point::new(3, 3, 3)).unwrap();
    assert_eq!(cell, Cell::Solid("quartz".into()));
    assert_eq!(file.locate(0, Point::new(12, 6, 4)).unwrap(), Cell::Solid("dolomite".into()));
    assert!(file.locate(0, Point::new(13, 6, 4)).is_err());
}

#[test]
fn reports_actual_read_budget_and_preserves_shared_budget() {
    let mut file = open(encoded(BASIN));
    let tile = file.directory.get("0@0,0,0".parse().unwrap()).unwrap();
    let cost = u64::from(tile.length);
    let region = "0,0,0:1,1,1".parse().unwrap();
    file.set_body_budget(Some(cost + 7));
    let request = WindowRequest { budget: Some(cost), ..WindowRequest::strict(0, region) };
    let first = read_window(&mut file, request).unwrap();
    assert_eq!(first.costs.body_bytes, cost);
    assert_eq!(file.remaining_budget(), Some(7));
    let second = read_window(&mut file, request);
    assert!(second.unwrap_err().is_budget());
    assert_eq!(file.remaining_budget(), Some(7));
}

#[test]
fn separates_missing_tiles_from_interrupted_bodies() {
    let original = encoded(BASIN);
    let primary = open(original.clone());
    let target = primary.directory.get("0@3,0,0".parse().unwrap()).unwrap();
    let original_offset = target.offset as usize;
    let mut copy = open(original[..original_offset + 2].to_vec());
    let report = check_prefix(&primary, &mut copy).unwrap();
    assert_eq!(report.complete_tiles, 2);
    assert_eq!(report.earliest_unverified as usize, original_offset);
    assert_eq!(report.first_incomplete, Some(target.key));
    let request = WindowRequest {
        level: 0,
        world: "7,0,0:13,1,1".parse().unwrap(),
        policy: ReadPolicy::Tolerant,
        budget: None,
        backfill: None,
    };
    let window = read_window(&mut copy, request).unwrap();
    assert_eq!(window.get(Point::new(7, 0, 0)).unwrap(), &Cell::Empty);
    assert_eq!(window.get(Point::new(8, 0, 0)).unwrap(), &Cell::Unknown);
    assert_eq!(window.faults[0].key, target.key);
    assert_eq!(window.missing_tiles, 1);
    let report = audit(&mut copy, Some(0), Some(request.world), Verification::Payload).unwrap();
    assert_eq!(report.failed(), 1);
}

#[test]
fn preserves_level_independence_and_clips_parent_support() {
    let mut file = open(encoded(LEDGE));
    let result = parent_report(&mut file, 1, Point::new(3, 0, 0)).unwrap();
    assert_eq!(result.parent, Cell::Unknown);
    assert_eq!(result.support.solid["garnet"], 4);
    assert_eq!(result.class, ParentClass::Uniform);
    let stale = parent_report(&mut file, 1, Point::new(1, 0, 0)).unwrap();
    assert_eq!(stale.class, ParentClass::Mixed);
    assert_eq!(stale.parent, Cell::Solid("basalt".to_owned()));
    let region = "0,0,0:7,2,2".parse().unwrap();
    let plan = choose(&file, region, u64::MAX, LevelPreference::Finest).unwrap();
    assert_eq!(plan.selected, Some(0));
}

#[test]
fn reopens_a_crop_and_rebuilds_source_text() {
    let mut file = open(encoded(BASIN));
    let request = WindowRequest::strict(0, "2,0,0:6,2,1".parse().unwrap());
    let cut = crop(&mut file, request, 2, 105).unwrap();
    assert_eq!(cut.coverage.empty, 4);
    assert_eq!(cut.coverage.materials["calcite"], 4);
    let mut scan = Vec::new();
    write_volume(&cut.package, &mut scan).unwrap();
    let package = parse_volume(scan.as_slice()).unwrap();
    let mut a = open(bytes(&cut.package));
    let mut b = open(bytes(&package));
    let request = WindowRequest::strict(0, "0,0,0:4,2,1".parse().unwrap());
    let report = compare(&mut a, &mut b, request, 8).unwrap();
    assert_eq!(report.kinds[&Relation::Match], 8);
    assert_eq!(a.locate(0, Point::new(2, 0, 0)).unwrap(), Cell::Solid("calcite".into()));
}

#[test]
fn directory_and_decoder_agree_on_every_native_tile() {
    let mut file = open(encoded(BASIN));
    let keys: Vec<TileKey> = file.directory.iter().map(|entry| entry.key).collect();
    for key in keys {
        let verified = file.read_tile(key).unwrap().unwrap();
        assert_eq!(verified.tile.stats(), verified.descriptor.stats);
    }
    assert_eq!(file.stats().tiles_verified, 6);
    assert!(file.stats().body_bytes > 0);
}

#[test]
fn section_and_trace_measure_clipped_physical_support() {
    let mut file = open(encoded(BASIN));
    let world = "0,0,0:4,2,1".parse().unwrap();
    let plane = section(&mut file, SectionRequest {
        axis: Axis::Z,
        depth: 0,
        level: 0,
        world,
        policy: ReadPolicy::Strict,
        budget: None,
        backfill: None,
    }).unwrap();
    assert_eq!(plane.area.material["shale"], 4);
    assert_eq!(plane.area.empty, 4);
    assert_eq!(plane.area.total(), 8);
    assert_eq!(plane.distinct_edges, 2);
    let line = Line { axis: Axis::X, origin: Point::ZERO, end: 4 };
    let line_report = trace(&mut file, WindowRequest::strict(0, world), line).unwrap();
    assert_eq!(line_report.runs.len(), 2);
    assert_eq!(line_report.runs[0].world_end, 2);
    assert_eq!(line_report.known_length, 4);
}

#[test]
fn surface_classification_and_material_lineage_follow_real_neighbors() {
    let mut file = open(encoded(BASIN));
    let request = WindowRequest::strict(0, "0,0,0:1,1,1".parse().unwrap());
    let boundary = surfaces(&mut file, request, SurfacePolicy::IncludeExterior).unwrap();
    assert_eq!(boundary.by_material["shale"].exterior, 3);
    assert_eq!(boundary.by_material["shale"].total(), 3);
    let mixed = material_trace(&mut file, 0, "3,0,0:5,1,1".parse().unwrap()).unwrap();
    assert_eq!(mixed.occupied_volume(), 1);
    assert_eq!(mixed.empty_volume, 1);
    assert_eq!(mixed.total_volume(), 2);
    let calcite = mixed.definitions.keys().next().unwrap();
    assert_eq!(calcite.material, "calcite");
    assert_eq!(calcite.declared_by, 11);
}

#[test]
fn scope_checks_retiled_observations_and_exact_copy_layout() {
    let mut file = open(encoded(BASIN));
    let mut exact = open(encoded(BASIN));
    let report = delta(&mut file, &mut exact, None, true).unwrap();
    assert_eq!(report.classes[&Change::Exact], 6);
    let ranges = layout(&exact, LayoutRequest::new(None, None, 1, 0).unwrap()).unwrap();
    assert_eq!(ranges.extents.len(), 1);
    assert_eq!(ranges.planned_bytes, exact.directory.total_body_bytes());
    assert_eq!(ranges.waste_bytes(), 0);
    let result = retile(&mut exact, RetileRequest { edge: 2, level: Some(0), codec: None }).unwrap();
    let mut smaller = open(bytes(&result.package));
    let report = compare(
        &mut file,
        &mut smaller,
        WindowRequest::strict(0, "0,0,0:13,7,5".parse().unwrap()),
        5,
    ).unwrap();
    assert!(report.differences.is_empty());
}

#[test]
fn row_ingest_crosses_a_tile_seam_and_batch_groups_reads() {
    let source = "volume 7,1,1 4 1 65\nanchor 1 -\nmaterial 1 quartz\nend\n";
    let package = parse_volume(source.as_bytes()).unwrap();
    let rows = "0 2,0,0 4 1 quartz\n0 3,0,0 1 1 quartz\n0 4,0,0 1 1 empty\n";
    let (package, counts) = ingest_rows(package, rows.as_bytes(), OnRepeat::Keep).unwrap();
    assert_eq!(counts.new_tiles, 2);
    assert_eq!(counts.new_samples, 4);
    assert_eq!(counts.matching_samples, 1);
    assert_eq!(counts.retained_samples, 1);
    let mut file = open(bytes(&package));
    let addresses = [5, 2, 5, 0].map(|x| ObservationAddress { level: 0, point: Point::new(x, 0, 0) });
    let report = read_points(&mut file, &addresses, ReadPolicy::Strict, None).unwrap();
    assert_eq!(report.selected_tiles, 2);
    assert_eq!(report.verified_tiles, 2);
    assert_eq!(report.observed(), 3);
    assert_eq!(report.results[0].state, report.results[2].state);
    assert_eq!(report.results[3].state, PointState::Found(Cell::Unknown));
}

#[test]
fn hierarchy_survey_reads_parent_and_child_evidence_once_per_window() {
    let mut file = open(encoded(LEDGE));
    let report = survey(&mut file, WindowRequest::strict(1, "0,0,0:7,2,2".parse().unwrap()), 0, 10).unwrap();
    assert_eq!(report.verdicts[&Verdict::MissingParent], 3);
    assert_eq!(report.verdicts[&Verdict::Disagrees], 1);
    assert_eq!(report.evidence_volume, 27);
    assert_eq!(file.stats().tiles_verified, 3);
}

fn backfilled(request: WindowRequest, level: u8) -> WindowRequest {
    WindowRequest { backfill: Some(level), ..request }
}

fn backfill_fixture() -> &'static str {
    // Level 0 is a complete fine level. Level 1 stores one partially measured
    // coarse tile, so its gaps must be filled from level 0 without replacing
    // what it already measured. Each coarse sample covers a 2x2x2 fine block.
    "volume 8,2,2 4 2 77\n\
     anchor 1 -\n\
     material 1 quartz\n\
     material 2 basalt\n\
     end\n\
     tile 0@0,0,0 1 dense\n\
     fill 0,0,0:4,2,2 quartz\n\
     end\n\
     tile 0@1,0,0 1 dense\n\
     fill 4,0,0:8,2,2 quartz\n\
     end\n\
     tile 1@0,0,0 1 runs\n\
     set 0,0,0 basalt\n\
     end\n"
}

#[test]
fn backfill_fills_only_unmeasured_coarse_samples_from_finer_level() {
    let mut file = open(encoded(backfill_fixture()));
    let request = WindowRequest::strict(1, "0,0,0:8,2,2".parse().unwrap());
    let plain = read_window(&mut file, request).unwrap();
    assert_eq!(plain.get(Point::new(0, 0, 0)).unwrap(), &Cell::Solid("basalt".into()));
    for x in 1..4 {
        assert_eq!(plain.get(Point::new(x, 0, 0)).unwrap(), &Cell::Unknown);
    }

    let filled = read_window(&mut file, backfilled(request, 0)).unwrap();
    // Stored coarse observations win over finer evidence.
    assert_eq!(filled.get(Point::new(0, 0, 0)).unwrap(), &Cell::Solid("basalt".into()));
    // Gaps adopt the single measured fine state covering their footprint.
    for x in 1..4 {
        assert_eq!(filled.get(Point::new(x, 0, 0)).unwrap(), &Cell::Solid("quartz".into()));
    }
    let report = filled.backfill.unwrap();
    assert_eq!(report.source_level, 0);
    assert_eq!(report.filled, 3);
    assert_eq!(report.partial, 0);
    assert_eq!(report.conflicting, 0);
    assert_eq!(report.tiles, 2);
}

#[test]
fn backfill_leaves_partial_and_conflicting_footprints_unmeasured() {
    // Coarse x=0 spans quartz and empty, which conflict. Coarse x=1 has one
    // measured fine slot and one unmeasured slot, so it is only partial.
    let source = "volume 4,1,1 4 2 78\n\
     anchor 1 -\n\
     material 1 quartz\n\
     end\n\
     tile 0@0,0,0 1 dense\n\
     set 0,0,0 quartz\n\
     set 1,0,0 empty\n\
     set 2,0,0 quartz\n\
     end\n";
    let mut file = open(encoded(source));
    let request = WindowRequest::strict(1, "0,0,0:4,1,1".parse().unwrap());
    let filled = read_window(&mut file, backfilled(request, 0)).unwrap();
    assert_eq!(filled.get(Point::new(0, 0, 0)).unwrap(), &Cell::Unknown);
    assert_eq!(filled.get(Point::new(1, 0, 0)).unwrap(), &Cell::Unknown);
    let report = filled.backfill.unwrap();
    assert_eq!(report.filled, 0);
    assert_eq!(report.partial, 1);
    assert_eq!(report.conflicting, 1);
}

#[test]
fn backfill_judges_artifact_edge_by_inside_footprint_and_skips_window_cut() {
    // Extent 3 clips coarse x=1 to a single fine sample; that inside footprint
    // is measured, so the coarse sample is judged on it alone and filled.
    let edge = "volume 3,1,1 4 2 79\n\
     anchor 1 -\n\
     material 1 quartz\n\
     end\n\
     tile 0@0,0,0 1 dense\n\
     set 0,0,0 quartz\n\
     set 1,0,0 quartz\n\
     set 2,0,0 quartz\n\
     end\n";
    let mut file = open(encoded(edge));
    let whole = read_window(
        &mut file,
        backfilled(WindowRequest::strict(1, "0,0,0:4,1,1".parse().unwrap()), 0),
    ).unwrap();
    assert_eq!(whole.get(Point::new(0, 0, 0)).unwrap(), &Cell::Solid("quartz".into()));
    assert_eq!(whole.get(Point::new(1, 0, 0)).unwrap(), &Cell::Solid("quartz".into()));
    assert_eq!(whole.backfill.unwrap().filled, 2);

    // With extent 4, a window ending at world x=3 cuts coarse x=1 in half, so
    // that sample is not promoted even though the cut half is measured.
    let wide = "volume 4,1,1 4 2 81\n\
     anchor 1 -\n\
     material 1 quartz\n\
     end\n\
     tile 0@0,0,0 1 dense\n\
     set 0,0,0 quartz\n\
     set 1,0,0 quartz\n\
     set 2,0,0 quartz\n\
     set 3,0,0 quartz\n\
     end\n";
    let mut file = open(encoded(wide));
    let cut = read_window(
        &mut file,
        backfilled(WindowRequest::strict(1, "0,0,0:3,1,1".parse().unwrap()), 0),
    ).unwrap();
    assert_eq!(cut.get(Point::new(0, 0, 0)).unwrap(), &Cell::Solid("quartz".into()));
    assert_eq!(cut.get(Point::new(1, 0, 0)).unwrap(), &Cell::Unknown);
    assert_eq!(cut.backfill.unwrap().filled, 1);
}

#[test]
fn backfilled_crop_reopens_identically_to_the_window() {
    let mut file = open(encoded(backfill_fixture()));
    let request = backfilled(WindowRequest::strict(1, "0,0,0:8,2,2".parse().unwrap()), 0);
    let window = read_window(&mut file, request).unwrap();
    let digest = window.content_digest();
    let cut = crop(&mut file, request, 2, 0).unwrap();
    assert_eq!(cut.backfill_level, Some(0));
    assert_eq!(cut.source_digest, digest);
    assert_eq!(cut.coverage.unknown, 0);
    let mut reopened = open(bytes(&cut.package));
    let again = read_window(&mut reopened, WindowRequest::strict(0, "0,0,0:4,1,1".parse().unwrap())).unwrap();
    for_each_compare(&window, &again);
}

fn for_each_compare(left: &voxeldrift::projection::Window, right: &voxeldrift::projection::Window) {
    for z in 0..1 {
        for y in 0..1 {
            for x in 0..4 {
                assert_eq!(
                    left.get(Point::new(x, y, z)).unwrap(),
                    right.get(Point::new(x, y, z)).unwrap(),
                    "mismatch at {x},{y},{z}"
                );
            }
        }
    }
}

#[test]
fn backfill_does_not_change_a_fully_measured_coarse_window() {
    let mut file = open(encoded(BASIN));
    let request = WindowRequest::strict(1, "0,0,0:7,2,2".parse().unwrap());
    let plain = read_window(&mut file, request).unwrap();
    let filled = read_window(&mut file, backfilled(request, 0)).unwrap();
    assert_eq!(filled.content_digest(), plain.content_digest());
    let report = filled.backfill.unwrap();
    assert_eq!(report.filled, 0);
    assert_eq!(report.candidates, 0);
}

#[test]
fn backfill_charges_its_finer_reads_to_the_window_budget() {
    let mut file = open(encoded(backfill_fixture()));
    let request = WindowRequest::strict(1, "0,0,0:8,2,2".parse().unwrap());
    let plain = read_window(&mut file, request).unwrap();
    let first_length = file.directory.at_level(0).map(|entry| u64::from(entry.length)).min().unwrap();
    let budget = plain.costs.body_bytes + first_length;
    let tight = WindowRequest { budget: Some(budget), ..backfilled(request, 0) };
    // The coarse tile plus one fine tile fit; the second fine tile does not.
    let before = file.stats().body_bytes;
    let error = read_window(&mut file, tight).unwrap_err();
    assert!(error.is_budget());
    assert_eq!(file.remaining_budget(), None);
    let spent = file.stats().body_bytes - before;
    assert!(spent <= budget, "backfill spent {spent} of {budget}");
}

#[test]
fn ledge_coarse_gaps_fill_from_the_stored_fine_level() {
    let mut file = open(encoded(LEDGE));
    let request = WindowRequest::strict(1, "0,0,0:7,2,2".parse().unwrap());
    let plain = read_window(&mut file, request).unwrap();
    assert_eq!(plain.get(Point::new(1, 0, 0)).unwrap(), &Cell::Solid("basalt".into()));
    assert_eq!(plain.get(Point::new(3, 0, 0)).unwrap(), &Cell::Unknown);

    let filled = read_window(&mut file, backfilled(request, 0)).unwrap();
    // Stored coarse basalt survives even though the fine footprint is mixed.
    assert_eq!(filled.get(Point::new(1, 0, 0)).unwrap(), &Cell::Solid("basalt".into()));
    assert_eq!(filled.get(Point::new(0, 0, 0)).unwrap(), &Cell::Solid("basalt".into()));
    assert_eq!(filled.get(Point::new(3, 0, 0)).unwrap(), &Cell::Solid("garnet".into()));
    // Coarse 2 sees basalt and an unmeasured fine slot, so it stays unknown.
    assert_eq!(filled.get(Point::new(2, 0, 0)).unwrap(), &Cell::Unknown);
    let report = filled.backfill.unwrap();
    assert_eq!(report.filled, 2);
    assert_eq!(report.partial, 1);
    assert_eq!(report.conflicting, 0);
}
