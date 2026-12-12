use std::io::Cursor;
use voxeldrift::audit::{audit, check_prefix, delta, layout, material_trace, Change, LayoutRequest, Verification};
use voxeldrift::octants::{choose, parent_report, survey, LevelPreference, ParentClass, Verdict};
use voxeldrift::package::{ingest_rows, pack, parse_volume, write_volume, Archive, OnRepeat, Package};
use voxeldrift::projection::{
    compare, crop, read_points, read_window, retile, section, surfaces, trace, transcode, Axis,
    Line, ObservationAddress, PointState, ReadPolicy, Relation, RetileRequest, SectionRequest,
    SurfacePolicy, WindowRequest,
};
use voxeldrift::tiles::{morton_decode, morton_encode, Box3, Cell, Point, TileCodec, TileKey};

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
fn crop_keeps_source_coordinates_and_reopens_independently() {
    let mut file = open(encoded(BASIN));
    let source_extent = file.header.grid.extent;
    let source_levels = file.header.grid.levels;
    // Cut whose edges deliberately miss the coarse (edge 4) tile grid lines.
    let request = WindowRequest::strict(0, "2,0,0:6,2,1".parse().unwrap());
    let cut = crop(&mut file, request, 2, 105).unwrap();
    assert_eq!(cut.coverage.empty, 4);
    assert_eq!(cut.coverage.materials["calcite"], 4);
    assert_eq!(cut.coverage.unknown, 0);

    // The output archive keeps the source geometry instead of a compact grid.
    assert_eq!(cut.package.grid.extent, source_extent);
    assert_eq!(cut.package.grid.levels, source_levels);
    assert_eq!(cut.package.grid.edge, 2);
    assert_eq!(cut.package.catalog.len(), file.catalog.len());

    // It reopens on its own and answers the original product coordinates.
    let mut a = open(bytes(&cut.package));
    assert_eq!(a.header.grid.extent, source_extent);
    assert_eq!(a.locate(0, Point::new(2, 0, 0)).unwrap(), Cell::Empty);
    assert_eq!(a.locate(0, Point::new(4, 0, 0)).unwrap(), Cell::Solid("calcite".into()));
    assert_eq!(a.locate(0, Point::new(5, 1, 0)).unwrap(), Cell::Solid("calcite".into()));
    // A confirmed empty cell stays empty at its original address.
    assert_eq!(a.locate(0, Point::new(3, 1, 0)).unwrap(), Cell::Empty);
    // A slot the cut never covered is an unmeasured position, not a fresh zero.
    assert_eq!(a.locate(0, Point::new(0, 0, 0)).unwrap(), Cell::Unknown);
    assert_eq!(a.locate(0, Point::new(6, 0, 0)).unwrap(), Cell::Unknown);

    // The text round trip preserves the same keys and coordinates.
    let mut scan = Vec::new();
    write_volume(&cut.package, &mut scan).unwrap();
    let package = parse_volume(scan.as_slice()).unwrap();
    let mut b = open(bytes(&package));
    let report = compare(
        &mut a,
        &mut b,
        WindowRequest::strict(0, "2,0,0:6,2,1".parse().unwrap()),
        8,
    ).unwrap();
    assert_eq!(report.kinds[&Relation::Match], 8);
}

#[test]
fn crop_matches_the_source_over_the_same_range_through_recuts_and_transcodes() {
    let source_bytes = encoded(BASIN);
    let mut source = open(source_bytes.clone());
    // First cut crosses coarse (edge 4) tile boundaries on every axis.
    let first_box: Box3 = "3,1,0:9,3,2".parse().unwrap();
    let first = crop(&mut source, WindowRequest::strict(0, first_box), 2, 401).unwrap();
    let mut cut = open(bytes(&first.package));

    // Material totals only count volume actually covered inside the cut:
    // every measured sample agrees one-for-one with a direct source window.
    let direct = read_window(
        &mut open(source_bytes.clone()),
        WindowRequest::strict(0, first_box),
    ).unwrap();
    assert_eq!(first.coverage, direct.coverage());

    // Recut a smaller, again misaligned range out of the first crop.
    let second_box: Box3 = "5,1,0:8,3,2".parse().unwrap();
    let second = crop(&mut cut, WindowRequest::strict(0, second_box), 4, 402).unwrap();
    let mut recut = open(bytes(&second.package));
    let mut fresh_source = open(source_bytes.clone());
    let same_range = compare(
        &mut fresh_source,
        &mut recut,
        WindowRequest::strict(0, second_box),
        16,
    ).unwrap();
    // No occupancy or material changes; measured and unmeasured cells align.
    assert!(same_range.differences.is_empty());
    assert_eq!(same_range.kinds.get(&Relation::MaterialChange), None);
    assert_eq!(same_range.kinds.get(&Relation::OccupancyChange), None);

    // Switching codec must not move any observation either.
    let recoded = transcode(&mut recut, Some(TileCodec::Dense), None).unwrap();
    let mut recoded = open(bytes(&recoded));
    let mut fresh_source = open(source_bytes);
    let after_transcode = compare(
        &mut fresh_source,
        &mut recoded,
        WindowRequest::strict(0, second_box),
        16,
    ).unwrap();
    assert!(after_transcode.differences.is_empty());
}

#[test]
fn crop_counts_only_the_volume_inside_a_cut_through_a_coarse_tile() {
    let mut file = open(encoded(BASIN));
    // Tile 0@1,0,0 (edge 4) spans samples 4..8 on x. Cut only its inner half,
    // leaving the remainder of the same coarse tile unmeasured in the output.
    let cut_box: Box3 = "5,0,0:7,2,1".parse().unwrap();
    let cut = crop(&mut file, WindowRequest::strict(0, cut_box), 4, 501).unwrap();
    let direct = read_window(&mut open(encoded(BASIN)), WindowRequest::strict(0, cut_box)).unwrap();
    assert_eq!(cut.coverage, direct.coverage());

    let mut reopened = open(bytes(&cut.package));
    // Covered calcite survives at its source address.
    assert_eq!(reopened.locate(0, Point::new(5, 0, 0)).unwrap(), Cell::Solid("calcite".into()));
    // The rest of the crossed coarse tile is unknown in the crop.
    assert_eq!(reopened.locate(0, Point::new(4, 0, 0)).unwrap(), Cell::Unknown);
    assert_eq!(reopened.locate(0, Point::new(7, 0, 0)).unwrap(), Cell::Unknown);

    // A window clipped against the crop extent returns identical coverage.
    let window = read_window(&mut reopened, WindowRequest::strict(0, cut_box)).unwrap();
    assert_eq!(window.coverage(), direct.coverage());
}

#[test]
fn crop_preserves_higher_level_coordinates() {
    let mut file = open(encoded(LEDGE));
    let extent = file.header.grid.extent;
    let request = WindowRequest::strict(1, "2,0,0:6,2,2".parse().unwrap());
    let cut = crop(&mut file, request, 2, 601).unwrap();
    let mut reopened = open(bytes(&cut.package));
    assert_eq!(reopened.header.grid.extent, extent);
    // Level 1 samples keep their level-1 addresses rather than restarting at 0.
    let direct = read_window(&mut open(encoded(LEDGE)), request).unwrap();
    let window = read_window(&mut reopened, request).unwrap();
    assert_eq!(window.coverage(), direct.coverage());
    assert!(reopened.locate(1, Point::new(0, 0, 0)).is_ok());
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
