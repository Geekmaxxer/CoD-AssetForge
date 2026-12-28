# CoD-AssetForge Architecture

CoD-AssetForge v1.0.0 is a strictly CLI-only multi-crate Rust workspace paired with an x64 C++23 OpenAssetTools binary zone verifier (`af_zone_verify.exe`). All asset conversion, rig retargeting, PBR baking, image/font auditing, flipbook synthesis, multi-stem audio mastering, loose-asset and FastFile packing, readiness triage, and binary verification logic lives in modular Rust library crates orchestrated by `assetforge.exe`.

---

## 1. Crate & Component Dependency Graph

```mermaid
flowchart TD
    Core["crates/af-core (IR, Math, LZ4, SHA-256 Cache, Tool Discovery)"]
    Formats["crates/af-formats (Mesh, Anim, GDT, FBX Bridge)"]
    Rig["crates/af-rig (FK LBS, 128-Bone Collapse, IK, LOD)"]
    Materials["crates/af-materials (PBR Baker/Derive, IWI v6/v13, Fast DXT/BC5, Atlas, Audit, Flipbook)"]
    AudioWpn["crates/af-audio-weapons (FFmpeg, SoundAlias, Overrides, Music Stems, WeaponDef/Profiles, Budgets)"]
    Packer["crates/af-packer (OAT Two-Zone Driver, T5/T4 Patches, IWD, Loose Pack, Readiness Audit, Verify)"]
    Cli["crates/af-cli (assetforge.exe - 18 Subcommands)"]
    Verifier["native/af_zone_verify (x64 C++23 + C SEH Guard + OAT Release_x64 Libs)"]

    Formats --> Core
    Rig --> Core
    Materials --> Core
    AudioWpn --> Core

    Packer --> Core
    Packer --> Formats
    Packer --> Rig
    Packer --> Materials
    Packer --> AudioWpn
    Packer -. "spawns JSON CLI" .-> Verifier

    Cli --> Core
    Cli --> Formats
    Cli --> Rig
    Cli --> Materials
    Cli --> AudioWpn
    Cli --> Packer
```

| Crate / Component | Role | Depends On |
| --- | --- | --- |
| `af-core` | Unified Z-up LHC IR, math/quat/mat3/LBS, pure-Rust LZ4 block codec, SHA-256 `AfCache`, Rayon runner, portable tool discovery, `AfError` & diagnostics | Std + third-party crates |
| `af-formats` | Readers/writers for `.xmodel_bin` v7 (`*LZ4*`), `.xmodel_export`, `.semodel`, `.glb`/`.gltf` 2.0, `.obj`, `.xanim_bin`, `.xanim_export` (T4 v17), `.seanim`, T5 v19 binary `xanim`, strict UTF-8/syntax `.gdt`, Blender FBX bridge | `af-core` |
| `af-rig` | FK LBS rest-pose aligner, `<= 128`-bone weight-preserving collapse, exact T4/T5 bind-pose rotation rebinding, wrist-locked BO1 `viewhands_usmc` IK, weapon articulation/swap stripper, QEM LOD & Blender 5.x skinned decimation | `af-core` |
| `af-materials` | PBR Metallic-Roughness to T4/T5 Spec/Gloss baker, diffuse-only PBR derivation (`pbr_derive`), image and SFNT font quality auditor (`image_audit`), video/frame-sequence flipbook spritesheet builder (`flipbook`), normal normalization, UV-aware texture atlaser & dedup, branchless 2x2 Rayon mip downsampler, fast DXT1/3/5/BC5/BGRA8 codec (`OMATCH5`/`OMATCH6` + `INV_SPAN_20` LUT), streaming mip-by-mip native T4 IWI v6 & T5 IWI v13 encoder/decoder, techsets, animated camos, QA contact sheets | `af-core` |
| `af-audio-weapons` | `ffmpeg`/`ffprobe` batch audio transcoding & EBU R128 normalization, T4/T5 SoundAlias CSV emitter, LinkerMod-SE v2.1 runtime Ogg Vorbis sound overrides (`sound_overrides`), sample-locked 2-to-8-stem adaptive music mastering (`music_stems`), T4/T5 `WEAPONFILE\` parser/translator, zero-FastFile weapon stat/profile overrides (`weapon_profiles`), T4/T5/LMSE pool-budget headroom auditor | `af-core` |
| `af-packer` | OAT v0.32.0 staging (including T5 two-zone weapon split), `Linker.exe` T4/T5 driver, native T4/T5 `GfxImage` & T5 `highMipBounds` post-patches, in-memory deterministic `.iwd` packager, zero-FastFile LinkerMod-SE v2.1 loose mod pack builder (`loose_pack`), parallel asset-pack readiness triage auditor (`readiness_audit`), `lmse.json` emitter, `Unlinker.exe` + `af_zone_verify.exe` verification | `af-core`, `af-formats`, `af-rig`, `af-materials`, `af-audio-weapons` |
| `af-cli` | `assetforge.exe` CLI exposing all 18 subcommands (`inspect`, `port-model`, `port-anim`, `bake-material`, `convert-iwi`, `port-weapon`, `port-enemy`, `port-audio`, `build-pack`, `verify-pack`, `audit-budget`, `bench`, `doctor`, `build-loose`, `build-music-stems`, `video-to-flipbook`, `audit-images`, `audit-asset-pack`) in human & `--json` modes | All `af-*` library crates |
| `native/af_zone_verify` | Standalone x64 C++23 binary with isolated C Win32 SEH guard TU (`seh_guard.c`) and strict zlib/XFile pre-check, linking OAT `Release_x64` static libraries for deep T4/T5 FastFile inspection | Read-only OAT source & `Release_x64/*.lib` |

---

## 2. Unified Z-Up LHC Intermediate Representation (`af-core`)

Every format importer normalizes incoming assets into a canonical in-memory representation before any rig, material, audio, or packing stage runs:

- **Coordinate System:** Left-handed (LHC), Z-up, units in **inches** `(cod_x, cod_y, cod_z)`, matching retail CoD T4 (World at War) and T5 (Black Ops 1).
- **glTF 2.0 / RHC Interop:**
  - `LhcToRhc(x, y, z) = (x, z, -y)`
  - `RhcToLhc(x, y, z) = (x, -z, y)`
  - Triangle winding reverses `(i0, i1, i2) <-> (i2, i1, i0)` across the LHC/RHC boundary so outward normals remain upright and consistent with OAT `GltfLoader`/`GltfWriter`.
  - Metric inputs convert cleanly using `CM_TO_INCH = 1.0 / 2.54` (`M_TO_INCH = 100.0 / 2.54`).
- **Engine Invariants Enforced on IR:**
  - Hard ceiling of `<= 128` bones per exported XModel (`TargetGame::T4` and `TargetGame::T5`).
  - Maximum `4` vertex skin-weight influences per vertex, strictly finite and renormalized to sum to `1.0`.
  - Zero panics on untrusted input: all parsing, math, and packing failures return structured `AfError` variants with actionable diagnostics.
- **Core IR Types (`af-core`):**
  - `TargetGame::{T4, T5}`
  - `AfMesh`, `AfSurface`, `AfVertex`, `AfWeight`
  - `AfSkeleton`, `AfBone`
  - `AfAnim`, `AfAnimTrack`, `AfNotetrack`
  - `AfMaterial`, `AfTexture`, `AfTextureSemantic`, `AfPixelFormat`, `AfIwiFlags`
  - `AfAudioSpec`, `AfSoundAlias`
  - `AfWeaponDef`
  - `AfPackManifest`, `AfDiagnostic`, `AfBudgetReport`

### Caching, Streaming IWI & Parallel Execution
- **Content-Addressed Cache (`AfCache`):** Computes deterministic SHA-256 keys from input asset bytes, normalized conversion parameters, and pipeline schema version so unchanged textures, meshes, animations, and audio transcodes reuse cached outputs instantaneously (`14.78x` verified warm speedup).
- **Streaming Mip-by-Mip IWI Pipeline (`af-materials`):** `encode_rgba_to_iwi_with_mip0` encodes mip level 0 directly from the borrowed input RGBA buffer (avoiding a `64 MiB` mip-0 clone on 4K images), then downsamples via branchless 2x2 Rayon row-parallel passes and immediately drops each previous uncompressed RGBA mip after block encoding. Combined with `OMATCH5`/`OMATCH6` single-color DXT bracketing and the exact `INV_SPAN_20` BC4 reciprocal lookup table, this delivers `156.37 MP/s` Rayon throughput while keeping 4K Peak RSS at `149.78 MiB`.

---

## 3. FastFile & Zero-FastFile LinkerMod-SE v2.1 Pipelines

CoD-AssetForge supports both traditional OAT-compiled FastFile packs (for T4 and T5) and zero-FastFile LinkerMod-SE v2.1 loose-asset workflows (for rapid T5 iteration without running `Linker.exe`).

### 3.1 OAT FastFile Pipeline, T5 Two-Zone Weapon Split & Binary Post-Patching (`af-packer`)

When compiling T4 or T5 FastFiles (including T5 packs with custom `WeaponVariantDef` assets alongside custom XModels, XAnims, Materials, and Images), `crates/af-packer` enforces three production invariants verified against OAT v0.32.0:

1. **T5 Two-Zone Weapon Compilation Split:**
   - **Base Asset Zone (`<zone>.ff`):** Compiles all XModels, XAnims, Materials, GfxImages, SoundAliases, and RawFiles into the primary FastFile (with `xmodel` emitted strictly last).
   - **Companion Weapon Zone (`<zone>_weapons.ff`):** Links custom `weapon` assets against the base asset zone's references so OAT v0.32.0 resolves weapon-to-viewmodel/worldmodel/xanim dependencies cleanly without shifted `XFILE_BLOCK_VIRTUAL` alias offsets, with both zones listed in the emitted `lmse.json` manifest.
2. **Mandatory Native T4 & T5 FastFile Post-Patches (`crates/af-packer/src/ff_patcher.rs`):**
   - `patch_t4_ff_gfx_images` & `patch_t5_ff_gfx_images`: Populate OAT v0.32.0's zeroed disk `GfxImage` metadata (semantic, width/height/depth, D3DFMT matching each external `.iwi`) so retail executables stream `images/<name>.iwi` from `.iwd` cleanly.
   - `patch_t5_ff_xmodel_highmip_bounds`: Populates OAT v0.32.0's `NULL` `XModel.streamInfo.highMipBounds` pointer inside the decompressed XFile stream, updates `XFile.size`, and recompresses the zlib stream so retail `BlackOps.exe` never faults on the first render frame (`r_stream.cpp:2498-2504`).
3. **Deterministic `.iwd` Archiving (`crates/af-packer/src/iwd.rs`):**
   - Sorts normalized forward-slash paths deterministically with fixed DOS timestamps, stages entries in memory with RFC 1951 deflate level 1 (100% T4/T5 compatible), hashes in memory, and writes once to disk (`4.47x` faster than direct disk-seeking ZIP writes).

### 3.2 Zero-FastFile LinkerMod-SE v2.1 Loose-Asset, Multi-Stem Audio, Video Flipbook & Readiness Triage Pipelines

For T5 mods targeting LinkerMod-SE v2.1 runtime overrides, CoD-AssetForge provides end-to-end loose-asset pipelines that emit `0` FastFiles and require zero `Linker.exe` invocations:

- **Loose Mod Pack Builder (`af-packer::loose_pack`, `build-loose`):** Consumes a `LoosePackSpec` JSON file to stage loose textures (with optional diffuse-only normal/specular/roughness derivation via `af-materials::pbr_derive`), animated flipbooks, weapon stat/profile JSON overrides (`af-audio-weapons::weapon_profiles`), 48 kHz Ogg Vorbis sound overrides (`af-audio-weapons::sound_overrides`), sample-locked adaptive music stem groups, and validated SFNT fonts. Emits `lmse.json`, `se_*.json` manifests, `loose_build_receipt.json`, and ready-to-use GSC/GSC++ bootstrap scripts.
- **Multi-Stem Adaptive Music Mastering (`af-audio-weapons::music_stems`, `build-music-stems`):** Aligns 2 to 8 audio stems to an exact shared sample count (`pad` or `trim`), applies optional EBU R128 loudness normalization and `-1.0 dBTP` soft true-peak limiting with click-free seamless loop crossfades, encodes 48 kHz `.ogg` streams via FFmpeg, verifies `0`-sample drift directly from `OggS` page `granulepos` headers, and outputs `music_group.json` plus `SE_AudioMusicCreateGroup` GSC/GSC++ snippets.
- **Video-to-Flipbook Synthesis (`af-materials::flipbook`, `video-to-flipbook`):** Extracts frames from videos/GIFs via FFmpeg Lanczos scaling (or reads image frame directories), synthesizes `trim`, `pingpong`, or `crossfade` loops, packs power-of-two spritesheet PNGs with sibling `<stem>.flipbook.json` metadata, and generates `SE_LoadAnimatedImage` and `SE_OverlaySprite` snippets.
- **Image/Font Quality & Asset-Pack Readiness Triage (`af-materials::image_audit`, `af-packer::readiness_audit`, `audit-images`, `audit-asset-pack`):** Audits raster images for missing alpha, white halos, fake transparency checkerboards, flat/blank outputs, wrap-edge tiling seams, and power-of-two constraints alongside SFNT `.ttf`/`.otf` structural table/cmap validation; scans extracted asset packs in parallel with Rayon to classify each asset as `READY`, `PARTIAL_REPAIRABLE`, or `INCOMPLETE_BLOCKED` with concrete auto-repair actions.

---

## 4. Native x64 C++23 Verifier Boundary (`native/af_zone_verify/`)

Because OAT's zone loaders (`ZoneLoading.lib`, `ZoneCommon.lib`, `ObjCommon.lib`, `Common.lib`, `Parser.lib`, `Cryptography.lib`, `Utils.lib`, `XMemCompress.lib`, `zlib.lib`, `lzx.lib`, `minizip.lib`, `salsa20.lib`, `libtomcrypt.lib`, `libtommath.lib`) are C++ static libraries, CoD-AssetForge isolates that ABI boundary inside `af_zone_verify.exe`:

- **Build Isolation (`CMakeLists.txt`):** Compiles C + C++23 (`project(af_zone_verify LANGUAGES C CXX)`) with MSVC x64 (`/std:c++latest /EHsc /O2 /MD /DWIN32 /DARCH_x64 /DNOMINMAX /DNDEBUG`) using `-DOAT_SRC_ROOT=<path>` or `AF_OAT_SRC_ROOT`.
- **Two-Layer Defense Against Corrupt/Adversarial FastFiles:**
  1. **Strict Zlib & XFile Pre-Check (`src/main.cpp`):** Validates magic (`IWffu100`), game version (T4/T5), bounded zlib decompression, and `XFile` block/asset header sanity before invoking OAT's C++ zone loaders.
  2. **Isolated C Win32 SEH Guard TU (`src/seh_guard.c`):** Because MSVC forbids mixing C++ object unwinding (`/EHsc`) with `__try`/`__except` in the same function, `seh_guard.c` is compiled as pure C exposing `af_disable_crash_dialogs()` and `af_run_with_seh_guard()`. Any hardware access violation inside third-party OAT deserializers is caught cleanly and translated into a valid JSON report (`ok: false`, exit code `1`).
- **Runtime Verification Contract:** Inspects every `XModel` (`numBones <= 128`, surfaces/verts/tris, materials, T5 non-NULL `highMipBounds`), `XAnimParts`, `GfxImage` (semantic, dimensions, D3DFMT, external `.iwi` cross-check inside `--iwd` or `--images-dir`), `Material`, `WeaponVariantDef`/`WeaponDef`, `SoundAlias`, and `RawFile`.

---

## 5. Portable External Tool Discovery Order

CoD-AssetForge ships with zero hardcoded personal or machine-local paths. Every external tool (`Linker.exe`, `Unlinker.exe`, `blender.exe`, `ffmpeg.exe`, `ffprobe.exe`, `af_zone_verify.exe`, and OAT source root for native builds) resolves in strict priority order:

1. **Explicit CLI flag** (`--oat-root`, `--oat-src-root`, `--blender`, `--ffmpeg`, `--zone-verify`).
2. **Project / User config file** (`assetforge.toml` in working directory or user config directory).
3. **Environment variables:** `AF_OAT_ROOT`, `AF_OAT_SRC_ROOT`, `AF_BLENDER_EXE`, `AF_FFMPEG_EXE`, `AF_FFPROBE_EXE`, `AF_ZONE_VERIFY_EXE`.
4. **Relative / bundled probes** (`af_zone_verify.exe` adjacent to `assetforge.exe`, or sibling `../OpenAssetTools` for native source builds).
5. **Standard OS install directories** (`%ProgramFiles%\Blender Foundation\Blender *\blender.exe`, `%ProgramFiles%\CMake\bin\cmake.exe`, Visual Studio via `vswhere.exe`).
6. **System `PATH`** lookup.

`assetforge doctor` reports the exact resolved path, discovery source, and version of every tool.
