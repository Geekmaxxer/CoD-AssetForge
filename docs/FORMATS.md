# CoD-AssetForge Binary & Text Format Reference

Authoritative byte-level and schema specifications enforced across `crates/af-formats`, `crates/af-materials`, `crates/af-audio-weapons`, `crates/af-packer`, and `native/af_zone_verify`.

---

## 1. Native IWI Texture Formats (T4 IWI v6 & T5 IWI v13)

Both T4 (World at War) and T5 (Black Ops 1) IWI files share a 4-byte version header (`IwiVersionHeader`), little-endian fields, and **smallest-to-largest** mipmap payload ordering (`mip N-1` down to `mip 0`).

### 1.1 Common Version Header (4 bytes, offset `0x00`)

| Offset | Size | Type | Value |
| --- | --- | --- | --- |
| `0x00` | 3 | `char[3]` | `"IWi"` (`0x49 0x57 0x69`) |
| `0x03` | 1 | `uint8` | `6` (T4 / IW3) or `13` (T5 / BO1) |

### 1.2 T4 IWI v6 Header (28 bytes total: 4B version + 24B header)

| Offset | Size | Type | Field | Notes |
| --- | --- | --- | --- | --- |
| `0x00` | 4 | `IwiVersionHeader` | `tag[3] = "IWi"`, `version = 6` | Magic `IWi\x06` |
| `0x04` | 1 | `int8` | `format` | Format enum (Table 1.4) |
| `0x05` | 1 | `int8` | `flags` | Bitmask (Table 1.5) |
| `0x06` | 6 | `uint16[3]` | `dimensions[3]` | `[width, height, depth]` (`depth = 1` for 2D/Cube) |
| `0x0C` | 16 | `uint32[4]` | `fileSizeForPicmip[4]` | Cumulative file size (including 28B header) after writing mip `k` (`k = 0..3`) |

### 1.3 T5 IWI v13 Header (48 bytes total: 4B version + 44B header)

| Offset | Size | Type | Field | Notes |
| --- | --- | --- | --- | --- |
| `0x00` | 4 | `IwiVersionHeader` | `tag[3] = "IWi"`, `version = 13` | Magic `IWi\x0D` |
| `0x04` | 1 | `int8` | `format` | Format enum (Table 1.4) |
| `0x05` | 1 | `int8` | `flags` | Bitmask (Table 1.5) |
| `0x06` | 6 | `uint16[3]` | `dimensions[3]` | `[width, height, depth]` |
| `0x0C` | 4 | `float32` | `gamma` | Typically `0.0` (standard OAT writer default) |
| `0x10` | 32 | `uint32[8]` | `fileSizeForPicmip[8]` | Cumulative file size (including 48B header) after writing mip `k` (`k = 0..7`) |

### 1.4 IWI Format Enum (`format`)

| Value | Name | Storage / Notes |
| --- | --- | --- |
| `0x01` | `IMG_FORMAT_BITMAP_RGBA` | Uncompressed `B8G8R8A8` (4 bytes/px) |
| `0x02` | `IMG_FORMAT_BITMAP_RGB` | Uncompressed `B8G8R8` (3 bytes/px) |
| `0x03` | `IMG_FORMAT_BITMAP_LUMINANCE_ALPHA` | `L8A8` (2 bytes/px) |
| `0x04` | `IMG_FORMAT_BITMAP_LUMINANCE` | `L8` (1 byte/px) |
| `0x05` | `IMG_FORMAT_BITMAP_ALPHA` | `A8` (1 byte/px) |
| `0x0B` | `IMG_FORMAT_DXT1` | BC1 (8 bytes per 4x4 block) |
| `0x0C` | `IMG_FORMAT_DXT3` | BC2 (16 bytes per 4x4 block) |
| `0x0D` | `IMG_FORMAT_DXT5` | BC3 (16 bytes per 4x4 block; also DXT5nm `AG` swizzle) |
| `0x0E` | `IMG_FORMAT_DXN` | BC5 / ATI2N 2-channel normal map (16 bytes per 4x4 block) |
| `0x13` | `IMG_FORMAT_A16B16G16R16F` | RGBA16F (IWI v13 only) |

### 1.5 IWI Flags Bitmask (`flags`)

| Bit | Mask | Flag |
| --- | --- | --- |
| 0 | `0x01` | `IMG_FLAG_NOPICMIP` |
| 1 | `0x02` | `IMG_FLAG_NOMIPMAPS` |
| 2 | `0x04` | `IMG_FLAG_CUBEMAP` (`faceCount = 6`) |
| 3 | `0x08` | `IMG_FLAG_VOLMAP` (3D volume texture) |
| 4 | `0x10` | `IMG_FLAG_STREAMING` |
| 5 | `0x20` | `IMG_FLAG_LEGACY_NORMALS` |
| 6 | `0x40` | `IMG_FLAG_CLAMP_U` |
| 7 | `0x80` | `IMG_FLAG_CLAMP_V` |

### 1.6 Mipmap Payload & `fileSizeForPicmip` Calculation

1. Start `currentFileSize = headerSize` (`28` for v6, `48` for v13).
2. Iterate `mip = mipCount - 1` down to `0` (smallest mip to full-resolution mip 0):
   - `mipBytes = blockOrPixelSize(mip) * faceCount`
   - `currentFileSize += mipBytes`
   - If `mip < picmipSlots` (`4` for v6, `8` for v13): `fileSizeForPicmip[mip] = currentFileSize`.
3. Write header, then write raw mip buffers in the exact same smallest-to-largest order (`mipCount - 1` down to `0`).

---

## 2. `.xmodel_bin` v7 (`*LZ4*` TLV)

### 2.1 Outer Compression Wrapper
- Bytes `0..5`: ASCII magic `"*LZ4*"`.
- Bytes `5..9`: `uint32` little-endian `uncompressedSize`.
- Bytes `9..EOF`: Raw LZ4 block stream decompressing to `uncompressedSize` bytes.
- If magic `"*LZ4*"` is absent, treat payload as raw uncompressed TLV stream.

### 2.2 TLV Record Stream
Strings are null-terminated UTF-8/ASCII padded with trailing zero bytes to a 4-byte boundary (`pad = (4 - ((len + 1) % 4)) % 4`).

| Tag (`u16`) | Record | Layout After `u16` Tag |
| --- | --- | --- |
| `0xC355` | `COMMENT` | `u16 pad` + 4B-aligned ASCIIZ string |
| `0x46C8` | `MODEL` | `u16 pad` |
| `0x24D1` | `VERSION` | `u16 version` (typically `7`) |
| `0x76BA` | `BONE_COUNT` | `u16 boneCount` |
| `0xF099` | `BONE` | `u16 pad` + `u32 index` + `i32 parent` + 4B-aligned ASCIIZ name |
| `0xDD9A` | `BONE_INDEX` | `u16 boneIndex` (enters bone pose mode) |
| `0x9383` | `OFFSET` | `u16 pad` + `f32[3]` (bone offset or vertex position depending on mode) |
| `0x1C56` | `BONE_SCALE` | `u16 pad` + `f32[3]` |
| `0xDCFD` / `0xCCDC` / `0xFCBF` | `BONE_MATRIX_X/Y/Z` | `i16[3]` divided by `32767.0` (rotation matrix rows 0, 1, 2) |
| `0x950D` | `VERT16_COUNT` | `u16 vertCount` (enters vertex mode) |
| `0x2AEC` | `VERT32_COUNT` | `u16 pad` + `u32 vertCount` (enters vertex mode) |
| `0x8F03` | `VERT16` | `u16 vertIndex` (vertex definition or face corner) |
| `0xB097` | `VERT32` | `u16 pad` + `u32 vertIndex` |
| `0xEA46` | `VERT_WEIGHT_COUNT` | `u16 weightCount` |
| `0xF1AB` | `VERT_WEIGHT` | `u16 boneIndex` + `f32 weight` |
| `0xBE92` | `FACE_COUNT` | `u16 pad` + `u32 faceCount` (enters face mode) |
| `0x562F` / `0x6711` | `TRIANGLE32` / `TRIANGLE16` | `u8 objectIndex` + `u8 materialIndex` (followed by 3 corner groups) |

---

## 3. `.semodel` v1 (DTZxPorter Binary Mesh)

Little-endian binary mesh container:
- **Magic (7 bytes):** `"SEModel"` (`0x53 0x45 0x4D 0x6F 0x64 0x65 0x6C`).
- **Version (`u16`):** `1`.
- **Header Size (`u16`):** Size of fixed header following `headerSize`.
- **Presence Flags (`u8` dataPresence, `u8` bonePresence, `u8` meshPresence):** Indicate optional bone matrices, UVs, normals, vertex colors, skin weights, and materials.
- **Counts:** `boneCount (u32)`, `meshCount (u32)`, `matCount (u32)`.
- **Sections:**
  1. Bone name table (ASCIIZ strings) + bone hierarchy (`parentIndex`, global/local position & quaternion, optional scale).
  2. Mesh blocks: vertex positions (`f32[3]`), optional UV layers (`f32[2]`), optional normals (`f32[3]`), optional RGBA colors (`u8[4]`), optional bone weights (`maxWeightsPerVert`, variable-width bone index + `f32` weight), triangle face indices (`u8`/`u16`/`u32` based on vertex count), and material indices.
  3. Material table: ASCIIZ material name, simple material flag, and texture map slots (diffuse, normal, specular).

---

## 4. `.seanim` v1 (DTZxPorter Binary Animation)

Little-endian binary animation container (36-byte fixed header before bone name strings):

| Offset | Size | Type | Field | Notes |
| --- | --- | --- | --- | --- |
| `0x00` | 6 | `char[6]` | `magic` | `"SEAnim"` |
| `0x06` | 2 | `uint16` | `version` | `1` |
| `0x08` | 2 | `uint16` | `headerSize` | `28` (bytes `0x08..0x24`) |
| `0x0A` | 1 | `uint8` | `animType` | `0=Absolute`, `1=Additive`, `2=Relative`, `3=Delta` |
| `0x0B` | 1 | `uint8` | `looped` | `0` or `1` |
| `0x0C` | 1 | `uint8` | `dataPresence` | Bit `0`: Loc, Bit `1`: Rot, Bit `2`: Scale, Bit `6`: Notetracks |
| `0x0D` | 1 | `uint8` | `dataProperties` | Bit `0`: High precision (`f64` instead of `f32`) |
| `0x0E` | 2 | `uint16` | `reserved` | `0` |
| `0x10` | 4 | `float32` | `fps` | Framerate |
| `0x14` | 4 | `uint32` | `frameCount` | Frame count |
| `0x18` | 4 | `uint32` | `boneCount` | Bone count |
| `0x1C` | 1 | `uint8` | `boneAnimModCount` | Per-bone animType override count |
| `0x1D` | 3 | `uint8[3]` | `reserved` | `0` |
| `0x20` | 4 | `uint32` | `notetrackCount` | Notetrack count |

- **Variable Index Widths:** Bone indices use `u8` (`<= 255`), `u16` (`<= 65535`), or `u32`; frame indices use the same thresholds on `frameCount`.
- **Units:** Modern CoD `.seanim` exports store translations in **centimeters**; CoD-AssetForge scales by `CM_TO_INCH = 1.0 / 2.54` when converting to T4/T5 inches.
- **Rotations:** Quaternions stored as `(x, y, z, w)`.

---

## 5. Compiled XAnim Formats (T5 Version-19 Binary & T4 Version-17)

### 5.1 T5 Version-19 Compiled Binary `xanim`

Loaded directly by OAT v0.32.0 `Linker.exe` and retail Black Ops 1:

1. **Header (10 bytes):** `<HHHBBH>` = `(version=19, numFrames, boneCount, flags, animType, fps)`.
   - `flags & 1` indicates looped animation (`numLoopFrames = numFrames + 1` if looped else `numFrames`).
   - Frame index width `idxSize = 1` if `numLoopFrames <= 256` else `2`.
2. **Bone Bitmaps:**
   - `bitmapSize = (boneCount + 7) / 8`.
   - `flipQuatBits[bitmapSize]`: negates reconstructed quaternion sign when set.
   - `halfQuatBits[bitmapSize]`: selects 2-component Z/W half quaternion (`i16`) vs 3-component X/Y/Z (`i16[3]`). **Invariant:** OAT `CompiledXAnimLoader` asserts `halfQuat == true` whenever `numQuatIndices == 0`.
3. **Bone Name Table:** `boneCount` null-terminated ASCII bone names.
4. **Per-Bone Track Stream (for each bone `0..boneCount`):**
   - **Quaternion Track:**
     - `numQuatIndices (u16)`.
     - If `0`: no payload.
     - If `1`: 1 constant quat (`i16[3]` if full, `i16` if half; scaled by `1 / 32767.0`, `w = sqrt(max(0, 1 - x^2 - y^2 - z^2))`).
     - If `> 1`: if `numQuatIndices < numLoopFrames`, write `numQuatIndices` frame indices (`u8`/`u16`); full frame coverage (`numQuatIndices == numLoopFrames`) omits the index array. Follow with `numQuatIndices` quantized quats.
   - **Translation Track:**
     - `numTransIndices (u16)`.
     - If `0`: no payload.
     - If `1`: constant translation `f32[3]`.
     - If `> 1`: optional frame index array (omitted when `numTransIndices == numLoopFrames`), `smallTrans (u8)` (`1 = u8`, `0 = u16`), `mins (f32[3])`, `spans (f32[3])`, followed by `numTransIndices` quantized `(x, y, z)` tuples (`u8[3]` or `u16[3]`).
     - Quantization constants: `HALF_TRANS_SIZE_SCALE = 1.0 / 255.0` (`0.003921568859368563`), `FULL_TRANS_SIZE_SCALE = 1.0 / 65535.0` (`0.00001525902189314365`).
5. **Notetracks:** `count (u8)` followed by `count` entries of `(ASCIIZ name, frame u16)`.

### 5.2 T4 Version-17 `xanim_export` & Binary
- Text format consumed by OAT T4 `Linker.exe`:
  - Header: `ANIMATION`, `VERSION 17`, `NUMPARTS <N>`, `PART <idx> "<boneName>"`, `FRAMERATE <fps>`, `NUMFRAMES <F>`.
  - Per frame: `FRAME <f>`, followed by `PART <idx>`, `OFFSET <x> <y> <z>`, `SCALE <sx> <sy> <sz>`, `X <x0> <x1> <x2>`, `Y <y0> <y1> <y2>`, `Z <z0> <z1> <z2>`.
  - Trailing `NOTETRACKS` block listing `(part, numNotes, NOTE <frame> "<name>")`.
- Enforces `<= 128` bones, finite orthonormal rotation bases, and CoD Z-up LHC inch coordinates.

---

## 6. FastFile (`IWffu100`) Binary Post-Patches & T5 Two-Zone Weapon Split

OAT v0.32.0 `Linker.exe` emits unsigned FastFiles (`"IWffu100"` 8-byte magic + `u32 LE` version: `387` for T4, `473` for T5, followed by a zlib-compressed `XFile` stream starting with a 36-byte header) with known runtime omissions that `crates/af-packer` automatically patches and `af_zone_verify.exe` enforces.

### 6.1 `patch_t5_ff_gfx_images` (52-Byte `T5::GfxImage` + 12-Byte `GfxImageLoadDef`)
For each external image `<name>` located as `<name>\0` at byte index `idx` inside the decompressed T5 XFile stream (`base = idx - 52`):
- **Signature Match:** `buf[base..base+4] == 0xFEFFFFFF` (`PTR_INSERT` `0xFFFFFFFE` LE) and `buf[base+44..base+48] == 0xFFFFFFFF` (`PTR_FOLLOWING`).
- **Patched Fields:**
  - `base + 0x04` (`u8`): `mapType = 3` (`MAPTYPE_2D`).
  - `base + 0x05` (`u8`): `semantic` (`2 = TS_COLOR_MAP`, `5 = TS_NORMAL_MAP`, `8 = TS_SPECULAR_MAP`).
  - `base + 0x06` (`u8`): `category = 3` (`IMG_CATEGORY_LOAD_FROM_FILE`).
  - `base + 0x07` (`u8`): `delayLoadPixels = 0`.
  - `base + 0x0C..0x14` (`u32[2]`): `cardMemory` / pixel payload size (`max(64, iwiSize - 48)`).
  - `base + 0x14..0x1A` (`u16[3]`): `(width, height, depth)` copied from IWI v13 header.
  - `base + 0x1B` (`u8`): `streaming = 0` (immediate load from `.iwd`).
  - `base + 0x30..0x34` (`u32`): `CRC32(lowercase(name))`.
  - **Trailing 12-byte `T5::GfxImageLoadDef`** immediately after `<name>\0` (if zeroed): `<BBHII>(0, 0, 0, d3dfmt, 0)` where `d3dfmt` maps from IWI format (`0x01 -> 21 A8R8G8B8`, `0x02 -> 22 X8R8G8B8`, `0x0B -> 0x31545844 DXT1`, `0x0C -> 0x33545844 DXT3`, `0x0D -> 0x35545844 DXT5`, `0x0E -> 0x32495441 ATI2/DXN`).

### 6.2 `patch_t4_ff_gfx_images` (36-Byte `T4::GfxImage` + 16-Byte `T4::GfxImageLoadDef`)
Verified against OAT `T4_Assets.h` and `gfximage_t4_load_db.cpp` for T4 FastFiles (`IWffu100`, version `387`), reading metrics from native 28-byte IWI v6 (`IWi\x06`) headers. For each external image `<name>` located as `<name>\0` at byte index `idx` (`base = idx - 36`):
- **Signature Match:** `texture.loadDef` at `base + 0x04..0x08` is `0xFEFFFFFF` (`PTR_INSERT`) or `0xFFFFFFFF` (`PTR_FOLLOWING`), and `name` at `base + 0x20..0x24` is `0xFFFFFFFF` (`PTR_FOLLOWING`).
- **Patched 36-Byte `T4::GfxImage` Fields:**
  - `base + 0x00..0x04` (`u32 LE`): `mapType = 3` (`MAPTYPE_2D`).
  - `base + 0x0B` (`u8`): `semantic` (`2 = TS_COLOR_MAP`, `5 = TS_NORMAL_MAP`, `8 = TS_SPECULAR_MAP`).
  - `base + 0x10..0x18` (`u32[2]`): `cardMemory[2]` (`max(64, iwiSize - 28)`).
  - `base + 0x18..0x1E` (`u16[3]`): `(width, height, depth)` copied from IWI v6 header.
  - `base + 0x1E` (`u8`): `category = 3` (`IMG_CATEGORY_LOAD_FROM_FILE`).
  - `base + 0x1F` (`u8`): `delayLoadPixels = 0`.
- **Trailing 16-Byte `T4::GfxImageLoadDef`** immediately after `<name>\0` (populated when zeroed):
  - `+0x00` (`u8`): `levelCount = 0`.
  - `+0x01` (`u8`): `flags = 0`.
  - `+0x02..0x08` (`u16[3]`): `dimensions[3]` (`width`, `height`, `depth`).
  - `+0x08..0x0C` (`u32 LE`): `format` (`D3DFMT` mapped identically to Section 6.1).
  - `+0x0C..0x10` (`u32 LE`): `resourceSize = 0`.

### 6.3 `patch_t5_ff_xmodel_highmip_bounds` (252-Byte `T5::XModel` & 44-Byte `T5::XBoneInfo`)
Retail `BlackOps.exe` crashes at `r_stream.cpp:2498-2504` when `XModel.streamInfo.highMipBounds == NULL`.
For each compiled T5 XModel `<name>` located as `<name>\0` at index `idx` (`base = idx - 252`):
- **Signature Match:** `buf[base..base+4] == 0xFFFFFFFF`, `1 <= numBones (buf[base+4]) <= 128`, `1 <= numSurfs (buf[base+6]) <= 64`.
- **Bounding Fields Read:** `radius (f32)` at `base + 0xBC`, `mins (f32[3])` at `base + 0xC0`, `maxs (f32[3])` at `base + 0xCC`.
- **Empirically Verified `T5::XBoneInfo` Layout (44 bytes per bone, 4-byte aligned):**

| Offset | Size | Type | Field | Notes |
| --- | --- | --- | --- | --- |
| `+0x00` | 24 | `vec3_t[2]` | `bounds[2]` | Bone local min/max AABB (`f32[6]`) |
| `+0x18` | 12 | `vec3_t` | `offset` | Bone local center offset (`f32[3]`) |
| `+0x24` | 4 | `float32` | `radiusSquared` | Squared bounding sphere radius |
| `+0x28` | 1 | `int8` | `collmap` | Collision map index (`-1` / `0xFF` when unused) |
| `+0x29` | 3 | `uint8[3]` | `_pad` | Alignment padding (`0x00 0x00 0x00`) |

- **Deterministic Stream Walk (`Loader_XModel::Load_XModel` order):** Starting at `base + 252`, `af-packer` walks `<name>\0`, `boneNames` (`2 * nb`), `parentList` (`nb - nroot`), `quats` (`8 * nchild`), `trans` (`16 * nchild`), `partClassification` (`nb`), `baseMat` (`32 * nb`), `XSurface[ns]` (68B headers + `vertsBlend`, `tensionData`, `verts0`, `vertList` + collision trees, `triIndices`), `materialHandles` (`4 * ns`, pre-linked as aliases), `collSurfs` (`44 * numCollSurfs` + `48 * numTris`), and `XBoneInfo[nb]` (`44 * nb`). The terminal bone ends with `0xFF 0x00 0x00 0x00` (`collmap = -1` + 3B pad) immediately before the `highMipBounds` insertion point.
- **StreamInfo Patch (when `buf[base+0xDC..base+0xE0] == 0x00000000`):**
  1. Set `streamInfo.highMipBounds` sentinel at `base + 0xDC..0xE0` to `0xFFFFFFFF` (`PTR_FOLLOWING`).
  2. Set `streamInfo.memUsage` at `base + 0xE0..0xE4` to `u32(max(1024, insertPos - base))`.
  3. Insert `numSurfs * 16` bytes (`T5::XModelHighMipBounds`: `<4f>(cx, cy, cz, r_sq)`) at `insertPos`, where `(cx, cy, cz) = 0.5 * (mins + maxs)` and `r_sq = max(1.0, radius * radius)`.
- **XFile Header Update:** Increment `XFile.size` at `buf[0..4]` and `XFile.blockSize[XFILE_BLOCK_VIRTUAL]` at `buf[24..28]` by `totalBytesAdded`, verify `XFile.size == len(buf) - 36`, and recompress `buf` with zlib after the 12-byte `IWffu100` prefix.

### 6.4 T5 Two-Zone Weapon Split (`XFILE_BLOCK_VIRTUAL` Alias Preservation)
Because `patch_t5_ff_xmodel_highmip_bounds` inserts `numSurfs * 16` bytes inside `XFILE_BLOCK_VIRTUAL`, any non-XModel asset serialized *after* patched XModels in the same FastFile (such as a `WeaponVariantDef` holding intra-zone alias offsets into earlier `xmodel`/`xanim` records) would have its `XFILE_BLOCK_VIRTUAL` alias offsets shifted.

To preserve exact `XFILE_BLOCK_VIRTUAL` alias offsets cleanly, `crates/af-packer` (`build_and_verify_pack_pipeline`) automatically splits T5 packs that contain both custom `xmodels` and custom `weapons` into two linked FastFiles:
1. **Primary Asset Zone (`<zone>.ff`):** Contains `rawfile`, `material`, `image`, `xanim`, and `xmodel` (emitted strictly LAST). Patched in place by `patch_t5_ff_gfx_images` and `patch_t5_ff_xmodel_highmip_bounds`.
2. **Companion Weapon Zone (`<zone>_weapons.ff`):** Linked with `-l <zone>.ff` (plus stock load zones) and a generated `<zone>_weapons_ignore` zone ignoring all Zone 1 assets, so `WeaponVariantDef` entries resolve cleanly against `<zone>.ff` as cross-zone aliases with zero shifted virtual block offsets.

`patch_t5_ff_xmodel_highmip_bounds` also enforces a hard safety guard rejecting any T5 zone where >64 bytes of trailing non-XModel data follow the last patched XModel.

---

## 7. T4 & T5 SoundAlias CSVs

Comma-separated tables under `soundaliases/*.csv` referencing 16-bit PCM WAV files (`44100` or `48000` Hz; mono required for 3D spatial world SFX, stereo for 2D/UI/music):

- **Core Columns:** `name`, `sequence`, `file`, `platform`, `vol_min`, `vol_max`, `dist_min`, `dist_max`, `limit_count`, `limit_type`, `entity_limit_count`, `entity_limit_type`, `pitch_min`, `pitch_max`, `min_priority`, `max_priority`, `min_priority_threshold`, `max_priority_threshold`, `spatialized`, `type`, `probability`, `loop`, `masterslave`, `loadspec`, `subtitle`, `compression`, `secondaryaliasname`, `volumefalloffcurve`, `startdelay`, `speakermap`, `reverb`, `lfe percentage`, `center percentage`, `channel`.
- **LinkerMod-SE OGG Extension:** Optional external `.ogg` audio streams emitted with a sidecar metadata manifest for T5 LinkerMod-SE runtime streaming.

---

## 8. `WEAPONFILE\` Format (T4 & T5)

Single-line backslash-delimited key/value asset file beginning with the literal prefix `WEAPONFILE\`:

```text
WEAPONFILE\displayName\WEAPON_CUSTOM_RIFLE\gunModel\vm_custom_rifle\worldModel\wm_custom_rifle\idleAnim\vm_custom_rifle_idle\fireAnim\vm_custom_rifle_fire\reloadAnim\vm_custom_rifle_reload\...
```

- **Key Capabilities Modeled in `af-audio-weapons`:**
  - Viewmodel (`gunModel`, `gunModel2..16`) and worldmodel (`worldModel`, `worldModel2..16`) bindings.
  - XAnim slot mapping (`idleAnim`, `emptyIdleAnim`, `fireAnim`, `lastShotAnim`, `reloadAnim`, `reloadEmptyAnim`, `raiseAnim`, `dropAnim`, `sprintInAnim`, `sprintLoopAnim`, `sprintOutAnim`, `adsUpAnim`, `adsDownAnim`; T4 exposes 35 slots, T5 adds dual-wield and dive-to-prone slots).
  - Dual-wield RH/LH pair linkage (`dualWieldWeapon`, left-hand animation slots; T5 only).
  - Pack-a-Punch upgraded variant overrides (damage, ammo, clip size, camo/material, fire SFX).
  - Hide-tags (`hideTags` newline/space-delimited bone list; hard ceiling `<= 8` in T4 and `<= 32` in T5) and SoundAlias bindings (`fireSound`, `fireSoundPlayer`, `reloadSound`, etc.).
  - T4 vs T5 schema normalization and translation (including T5 `ammoCountClipRelative` magazine counts vs T4 raw reserve round counts).
- **Verified T4 `playerAnimType` Valid Enum Set (19 values, OAT `T4/Weapon/WeaponStrings.h` / `mp/playeranimtypes.txt`):**
  - `none`, `other`, `pistol`, `smg`, `autorifle`, `mg`, `sniper`, `rocketlauncher`, `explosive`, `grenade`, `turret`, `c4`, `m203`, `hold`, `briefcase`, `gas`, `revivee`, `reviver`, `radio`.
  - OAT T4 `Linker.exe` rejects unknown `playerAnimType` strings (for example, T5 values such as `rifle`, `shotgun`, or `dualwield` are invalid in T4; T4 rifle presets use `autorifle` and shotgun presets use `other`).

---

## 9. LinkerMod-SE `lmse.json` Manifest Format

JSON mod manifest consumed by LinkerMod-SE for T5 mod packs:

```json
{
  "schema_version": 1,
  "name": "my_custom_pack",
  "version": "1.0.0",
  "target_game": "t5",
  "zones": ["mod.ff"],
  "iwds": ["iw_my_custom_pack.iwd"],
  "audio_streams": [],
  "pool_requests": {
    "rawfile": 4096,
    "xanim": 8192,
    "xmodel": 4096,
    "material": 4096,
    "image": 8192
  }
}
```

- `pool_requests` are audited against LinkerMod-SE ceilings in `presets/budgets/pool_ceilings.json`.
- The `weapon` pool remains strictly capped at `<= 254` even under LinkerMod-SE.
