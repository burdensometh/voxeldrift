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

## File structure

The v1 stream starts with a fixed 80-byte little-endian header, followed by the complete anchor table, then the fixed-width directory, then complete tile bodies. Every range is half open. Offsets are absolute byte positions from the start of the file. Fixed checksums use FNV-1a-32 for accidental corruption detection.

One header byte after the level count carries a damage-marker selector. Zero means the archive is ordinary and material symbol 254 is an ordinary slot. A value of 254 declares a salvage archive: that symbol records samples whose payload could not be verified (see [Salvage archives](#salvage-archives)), and an anchor may then define at most 253 materials. Writers set it only when a tile actually stores a damage marker.

| Header field | Bytes |
| --- | ---: |
| Magic `VOXELD01` | 8 |
| Version, tile edge | 2 each |
| Level count, damage symbol | 1 each |
| Reserved zero bytes | 2 |
| World extent x, y, z | 4 each |
| Anchor count, tile count | 4 each |
| Anchor offset, directory offset, body offset, declared end | 8 each |
| Source serial | 8 |
| Checksum over preceding header bytes | 4 |

The anchor table starts with `VXAP` and its 4-byte count. Each record starts with a 4-byte length. The record contains the ID and parent ID (four bytes each, zero for absent parent), a two-byte number of material edits, two reserved bytes, a sequence of slot/length/name and a four-byte record checksum. Slot and name length each take one byte. A final four-byte checksum covers the full table up to that checksum.

Each 56-byte directory row covers one tile. It stores a 16-byte key (level byte, three reserved zero bytes and three 32-bit coordinates), 4-byte anchor ID, 8-byte offset, 4-byte length, 4-byte body checksum, two 4-byte counts for measured and solid cells, 4-byte run count, one codec byte, three zero bytes and its own 4-byte checksum. Rows are in increasing logical key order. Their physical byte ranges form a contiguous partition of the declared body. The physical file can end inside that body during a transfer. The directory and table must still be completely readable.

The body begins with a 32-byte prefix. It contains `VXTL`, the 16-byte key, the 4-byte anchor ID, the 4-byte run count and the 4-byte number of Morton slots. Codec 1 is a sequence of 12-byte runs holding start/count as two 32-bit values, a material symbol and three reserved bytes. Runs are ordered and disjoint, and slots with no run are unknown. Codec 2 uses one symbol per Morton slot. Its run count is zero. The checksum covers the prefix plus all body bytes. The body identity and counters must agree with their directory row.

## Salvage archives

A salvage archive is a normal v1 stream whose header damage symbol is 254. In its bodies that symbol marks a sample inside a region whose source payload could not be verified. A reader reports it as `damaged`, distinct from `empty` (measured and known), a material, and `unknown` (never measured). Damage samples are not counted as measured or solid by the directory counters. Such an archive may define at most 253 materials in any anchor, since slot 254 is reserved. Writers reject a material named `damaged`, and readers of an ordinary archive (damage symbol zero) keep decoding symbol 254 as a material slot. A salvage crop written by `salvage` uses a compact level-zero grid, exactly like `crop`, and copies confirmed state verbatim.
