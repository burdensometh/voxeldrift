# VoxelDrift

VoxelDrift is a Rust library for packing, seeking and checking sparse 3D scan archives. A file holds independent levels of detail, physically indexed tiles and local material tables. Each tile says which anchor interprets its stored material symbols. The read API distinguishes measured empty cells, measured material and unmeasured cells. The command-line program exercises the same library.

No services or third-party crates are required. Build with Rust 1.82 or newer.

```sh
cargo build --locked --offline
cargo test --locked --offline
mkdir -p work
VD=target/debug/voxeldrift
"$VD" pack fixtures/basin.vxsrc work/basin.vxd
"$VD" summary work/basin.vxd
"$VD" directory work/basin.vxd --level 0
"$VD" window work/basin.vxd 0 3,0,0:9,1,1 --cells
"$VD" audit work/basin.vxd
```

## Inspect a scan

A world box has the form `x0,y0,z0:x1,y1,z1`. It includes the lower faces and excludes the upper faces. World coordinates use the finest grid even when reading another level. A point passed to `sample` or `parent` is given in that level's sample grid. A key printed with `@` is a tile coordinate. The `samples` and `world` fields report the actual returned coordinate bounds after clipping. Directory entries give the physical body offset and length next to the world bounds.

```sh
"$VD" tile work/basin.vxd 0@1,0,0 --slot 0
"$VD" anchors work/basin.vxd --id 11
"$VD" sample work/basin.vxd 0 4,0,0
"$VD" plan work/basin.vxd 3,0,0:9,2,2 160 --prefer covered
"$VD" parent work/basin.vxd 1 2,0,0
```

A window's `body_bytes` counts bytes actually returned by the underlying reader for payloads. The byte limit applies to the whole window and is checked before each body read. The metadata needed to open an archive has its own meter. The planner estimates body cost and measured coverage using the declared directory counters. A partial tile's counters give bounds rather than an exact count. A window verifies the selected payload independently. `parent` compares a single stored parent sample with the volume supported by its immediate children, clipping edge samples to the archive extent. Levels are supplied by the input and kept independent.

During an interrupted copy, the file may retain intact metadata and some verified tiles. To examine it, obtain body offsets from `directory` on the complete self-owned scan and make a copy containing only a prefix of those bytes. Ordinary and tolerant windows cover the same coordinates. Use `window --tolerant` to inspect a partial scan and list failed tile keys alongside the missing samples. Strict reads fail on a local verification error. `audit --index-only` checks declared ranges against the physical file length. By default `audit` also verifies readable tile payloads and exits with status 2 if any selected tile fails. `prefix COMPLETE PARTIAL` checks the metadata and the completed tiles in a copy, then reports the first unverified body boundary. Reported budget exhaustion is distinct from incomplete or invalid data.

## Compare and derive archives

```sh
"$VD" pack fixtures/basin-shifted.vxsrc work/basin-shifted.vxd
"$VD" compare work/basin.vxd work/basin-shifted.vxd 0 0,0,0:7,2,2 --examples 8
"$VD" crop work/basin.vxd 1 1,0,0:6,2,2 work/crop.vxd
"$VD" summary work/crop.vxd
"$VD" transcode work/basin.vxd work/runs.vxd --codec runs
"$VD" unpack work/runs.vxd work/recovered.vxsrc
```

Comparison reports occupancy changes, material changes and missing observations separately. It compares the same level at common positions. A crop writes the selected samples as an independent level-zero archive on a compact local grid. Transcode verifies the complete body of every selected tile and can choose another storage representation. Output archives are staged beside their destination and published after the new content has been flushed and synchronized.

For larger and entirely synthetic bodies, choose the extent, tile edge, level count, pattern and seed. A fixed seed is repeatable.

```sh
"$VD" synth work/mosaic.vxd 64,32,32 32 1 --pattern mosaic --codec dense --seed 27
"$VD" sample work/mosaic.vxd 0 31,31,31
"$VD" window work/mosaic.vxd 0 31,31,31:32,32,32 --cells
```

The `fixtures/` inputs are text descriptions of measurements. Pack them to produce native binary archives. The sample collections in this repository are synthetic. [Source grammar and wire format](FORMAT.md)

## Survey rows and spatial inspection

A survey row adds measured material or measured empty along the x axis. Start with a normal source declaring geometry and the material anchors. Each row adds a contiguous run at one level. Repeated equal observations are counted once. Use the repeat policy to control what happens when two measured values overlap. Rows touching two tiles are split at the actual tile boundary, so both tiles maintain their own physical record.

```sh
"$VD" ingest fixtures/survey-template.vxsrc fixtures/survey.rows work/rows.vxd
"$VD" trace work/rows.vxd 0 x 0,0,0 7
"$VD" section work/rows.vxd z 0 0 0,0,0:7,2,1 --runs
"$VD" surfaces work/rows.vxd 0 1,0,0:5,1,1 --exterior
"$VD" provenance work/basin.vxd 0 3,0,0:6,2,2
"$VD" lineage work/basin.vxd 10
```

Sections and line traces report the measured world area or length after clipping. Surface inspection samples the neighboring layer of cells, then counts measured air, materials, unmeasured contact and optionally exterior faces. Material contact is attributed to each measured material side. Provenance totals trace each measured symbol back to the anchor and definition slot that supplied its material name.

```sh
"$VD" retile work/basin.vxd 2 work/small-tiles.vxd --level 0
"$VD" layout work/small-tiles.vxd --level 0 --alignment 64 --world 2,0,0:6,1,1
"$VD" delta work/basin.vxd work/runs.vxd --verify --tiles
"$VD" survey work/basin.vxd 1 0 0,0,0:8,4,4
```

Retiling keeps sample coordinates and observed states. The operation rejects an output tile containing measured values from more than one anchor. The physical layout report estimates rounded ranges, separating useful bytes from padding and bytes unavailable in a partial copy. Delta with payload verification compares both physical descriptors and decoded observations on the same tile grid. The hierarchy survey inspects several stored parents together and reports how much measured world volume actually supports each group of parent states.

## Reinterpret a branch of the material table

```sh
"$VD" reanchor work/basin.vxd work/renamed.vxd --tiles 0@1,0,0 --rename calcite=halite
"$VD" reanchor work/basin.vxd work/branch.vxd --anchor 11 --slot 2=halite --serial 302
"$VD" anchors work/branch.vxd
"$VD" provenance work/branch.vxd 0 4,0,0:5,1,1
```

`reanchor` saves a new archive from a released one and changes the meaning of a material only for the selected tiles. The selection is one of `--world BOX` (with `--level`), `--tiles KEY[;KEY...]` or `--anchor ID` (optionally with `--level`). Selected tiles are moved onto a fresh child anchor whose parent is the anchor they already used, so the edit is recorded as a derived branch rather than an edit to the original. Use `--rename OLD=NEW` to change a material name and `--slot N=MATERIAL` to reinterpret an existing slot; both may repeat.

Only the material symbols actually stored in those tiles are reinterpreted. Unmodified slots keep their inherited names, `empty` and `unknown` keep their meaning, and every unselected tile stays attached to the original anchor, so the same source archive and the unselected tiles of the new archive still read the old definitions. Because each derived anchor names its parent, `lineage` and `provenance` report which original anchor a changed name came from. Conflicting edits (two names for one slot, or a rename that collides with another slot) are rejected before any output is written. The output is staged and published atomically, so a rejected change leaves both the source archive and any existing target archive intact and readable.
