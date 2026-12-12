# VoxelDrift v1 representation

## Measurement source

A UTF-8 source has one volume declaration, zero or more anchor declarations and then zero or more tile declarations. Whitespace separates tokens and a hash starts a comment. An anchor's parent is a positive ID or a hyphen for a root. A child inherits unchanged slots and can replace or append names. Slots start at 1 and have no holes. The resolved anchor contains unique material names. Slot 0 codes known empty and 255 codes unknown.

```text
volume 7,4,3 4 2 410
anchor 8 -
material 1 quartz
end
anchor 9 8
material 2 feldspar
end
tile 0@1,0,0 9 auto
fill 4,0,0:7,2,1 empty
set 6,1,0 feldspar
end
tile 1@0,0,0 8 runs
run 0 1 quartz
end
```

`set` and `fill` use global sample coordinates at the declared tile's level. A fill stays inside the logical tile. A run uses a count and a tile-local Morton index. Operations in a tile apply in input order. Unwritten samples are unknown. At clipped boundary tiles, padded slots outside the actual archive extent must remain unknown.

A survey update file contains one record per line in the form `level x,y,z count anchor material`. The count is positive and describes consecutive samples in x. An update may cross tile boundaries. The anchor must match any already assigned tile. The row input represents new observations, so `empty` is valid and `unknown` is absent from the update grammar. Reapplying an equal observation is idempotent. Overlapping distinct measured states use the caller's reject, keep or replace policy.

Level zero uses the declared extent. Level `n` uses a step of `2^n` and an extent rounded up independently along each axis. The grid origin is zero. Extents are positive unsigned coordinates, at most 16,777,216 on each axis. Tile edges are powers of two from 2 to 64. The least significant interleaved Morton bits are x, y, z.

A tile may be reinterpreted without editing the anchor it stored. Declare a child anchor whose parent is the original ID, list only the slots that change meaning, and assign the selected tiles to the child. Unchanged slots and the `empty`/`unknown` codes keep their inherited reading, tiles left on the original anchor keep the old meaning, and the child's parent records which old anchor the change derived from. Conflicting edits (two names for one slot, or a name that would duplicate another slot) are invalid because the resolved anchor requires unique slot names.

## File structure

The v1 stream starts with a fixed 80-byte little-endian header, followed by the complete anchor table, then the fixed-width directory, then complete tile bodies. Every range is half open. Offsets are absolute byte positions from the start of the file. Fixed checksums use FNV-1a-32 for accidental corruption detection.

| Header field | Bytes |
| --- | ---: |
| Magic `VOXELD01` | 8 |
| Version, tile edge | 2 each |
| Level count, reserved zero bytes | 1 + 3 |
| World extent x, y, z | 4 each |
| Anchor count, tile count | 4 each |
| Anchor offset, directory offset, body offset, declared end | 8 each |
| Source serial | 8 |
| Checksum over preceding header bytes | 4 |

The anchor table starts with `VXAP` and its 4-byte count. Each record starts with a 4-byte length. The record contains the ID and parent ID (four bytes each, zero for absent parent), a two-byte number of material edits, two reserved bytes, a sequence of slot/length/name and a four-byte record checksum. Slot and name length each take one byte. A final four-byte checksum covers the full table up to that checksum.

Each 56-byte directory row covers one tile. It stores a 16-byte key (level byte, three reserved zero bytes and three 32-bit coordinates), 4-byte anchor ID, 8-byte offset, 4-byte length, 4-byte body checksum, two 4-byte counts for measured and solid cells, 4-byte run count, one codec byte, three zero bytes and its own 4-byte checksum. Rows are in increasing logical key order. Their physical byte ranges form a contiguous partition of the declared body. The physical file can end inside that body during a transfer. The directory and table must still be completely readable.

The body begins with a 32-byte prefix. It contains `VXTL`, the 16-byte key, the 4-byte anchor ID, the 4-byte run count and the 4-byte number of Morton slots. Codec 1 is a sequence of 12-byte runs holding start/count as two 32-bit values, a material symbol and three reserved bytes. Runs are ordered and disjoint, and slots with no run are unknown. Codec 2 uses one symbol per Morton slot. Its run count is zero. The checksum covers the prefix plus all body bytes. The body identity and counters must agree with their directory row.
