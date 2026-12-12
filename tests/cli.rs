use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn binary() -> PathBuf {
    // Cargo sets CARGO_BIN_EXE_<name> for integration tests.
    PathBuf::from(env!("CARGO_BIN_EXE_voxeldrift"))
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("voxeldrift-cli-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(args: &[&str]) -> (bool, String, String) {
    let output = Command::new(binary()).args(args).output().expect("run voxeldrift");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn basin_source() -> &'static str {
    include_str!("../fixtures/basin.vxsrc")
}

#[test]
fn salvage_writes_a_standalone_crop_while_strict_crop_refuses() {
    let dir = scratch("salvage");
    let source = dir.join("basin.vxsrc");
    fs::write(&source, basin_source()).unwrap();
    let whole = dir.join("basin.vxd");
    let (ok, _, err) = run(&["pack", source.to_str().unwrap(), whole.to_str().unwrap()]);
    assert!(ok, "pack failed: {err}");

    // Build a partial copy that stops inside the tile at offset 686.
    let data = fs::read(&whole).unwrap();
    let cut = 688;
    let partial = dir.join("partial.vxd");
    fs::write(&partial, &data[..cut]).unwrap();

    // Strict crop rejects the damaged archive.
    let strict = dir.join("strict.vxd");
    let (ok, _, err) = run(&[
        "crop", partial.to_str().unwrap(), "0", "7,0,0:13,1,1", strict.to_str().unwrap(),
    ]);
    assert!(!ok, "strict crop unexpectedly succeeded");
    assert!(err.contains("physical range"), "unexpected error: {err}");
    assert!(!strict.exists(), "strict crop left an output");

    // Salvage succeeds and reports the fault separately from measured cells.
    let salvaged = dir.join("salvaged.vxd");
    let (ok, out, err) = run(&[
        "salvage", partial.to_str().unwrap(), "0", "7,0,0:13,1,1", salvaged.to_str().unwrap(),
    ]);
    assert!(ok, "salvage failed: {err}");
    assert!(out.contains("self_contained=false"), "{out}");
    assert!(out.contains("damaged=1"), "{out}");
    assert!(out.contains("faults=1"), "{out}");

    // The crop reopens on its own: measured empty stays empty, never-measured
    // gap stays unknown, and the damaged cell reads as damaged.
    let (ok, out, err) = run(&["window", salvaged.to_str().unwrap(), "0", "0,0,0:6,1,1", "--cells"]);
    assert!(ok, "window on crop failed: {err}");
    assert!(out.contains("cell point=0,0,0 value=empty"), "{out}");
    assert!(out.contains("cell point=1,0,0 value=unknown"), "{out}");
    assert!(out.contains("cell point=5,0,0 value=damaged"), "{out}");

    // Damage inspection reports the footprint and confirms the clean region.
    let (ok, out, _) = run(&["damage", salvaged.to_str().unwrap(), "0", "0,0,0:6,1,1"]);
    assert!(ok);
    assert!(out.contains("damaged=1"), "{out}");
    assert!(out.contains("clean=false"), "{out}");
    let (ok, out, _) = run(&["damage", salvaged.to_str().unwrap(), "0", "0,0,0:3,1,1"]);
    assert!(ok);
    assert!(out.contains("clean=true"), "{out}");

    // Unpack/repack preserves the damage marker through the text form.
    let text = dir.join("recovered.vxsrc");
    let (ok, _, err) = run(&["unpack", salvaged.to_str().unwrap(), text.to_str().unwrap()]);
    assert!(ok, "unpack failed: {err}");
    assert!(fs::read_to_string(&text).unwrap().contains("damaged"));
    let spooled = dir.join("respooled.vxd");
    let (ok, _, err) = run(&["pack", text.to_str().unwrap(), spooled.to_str().unwrap()]);
    assert!(ok, "repack failed: {err}");
    let (ok, out, _) = run(&["damage", spooled.to_str().unwrap(), "0", "0,0,0:6,1,1"]);
    assert!(ok);
    assert!(out.contains("damaged=1"), "{out}");

    let _ = fs::remove_dir_all(&dir);
}
