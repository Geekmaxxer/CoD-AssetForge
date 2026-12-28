# CoD-AssetForge

**CoD-AssetForge** (`v1.0.0`) is a cross-game CLI asset porting toolchain, rig retargeting engine, PBR-to-legacy material and native IWI converter, audio/SoundAlias/WeaponDef compiler, OpenAssetTools (OAT) FastFile (`.ff`) and `.iwd` pack builder, zero-FastFile LinkerMod-SE v2.1 loose-asset and media pipeline, and native x64 C++23 binary zone verifier targeting **Call of Duty: World at War (T4)** and **Call of Duty: Black Ops (T5)**.

Built in pure Rust (`assetforge.exe`) and x64 C++23 (`af_zone_verify.exe`), CoD-AssetForge ingests modern and cross-CoD source formats (`.glb`/`.gltf` 2.0, `.obj`, `.fbx` via headless Blender, `.xmodel_bin` v7 `*LZ4*`, `.xmodel_export`, `.semodel`, `.xanim_bin` `*LZ4*`, `.xanim_export`, `.seanim` v1, `.gdt`, Metallic-Roughness PBR texture sets, `.mp4`/`.webm`/`.gif` clips or frame sequences, `.ttf`/`.otf` fonts, and `.wav`/`.ogg`/`.flac`/`.mp3` audio) and produces either OAT-compiled, binary-patched, verified T4 and T5 FastFiles (`.ff` + `.iwd` + `lmse.json`) or zero-FastFile LinkerMod-SE v2.1 loose mod packs.

> **Copyright Notice:** CoD-AssetForge is a clean-room open-source toolchain and ships **zero** copyrighted Call of Duty game assets.

---

## Core Pipelines

### 1. OAT FastFile (`.ff`) & `.iwd` Porting Pipeline (T4 & T5)

- **Multi-Format Mesh & Animation I/O (`af-formats`):** Native readers and writers for `.xmodel_bin` v7 (`*LZ4*`), `.xmodel_export`, `.semodel`, `.glb`/`.gltf` 2.0 (exact LHC Z-up <-> RHC Y-up coordinate and triangle winding transforms), `.obj`, `.xanim_bin` (`*LZ4*`), `.xanim_export` (T4 v17), `.seanim` v1, compiled T5 v19 binary `xanim`, `.gdt`, and a headless Blender `.fbx` bridge.
- **Rig Retargeting, Viewhands IK & Decimation (`af-rig`):** Forward Kinematics Linear Blend Skinning (FK LBS) rest-pose alignment, weight-preserving `>128 -> <=128` bone collapse (max 4 renormalized influences per vertex), exact T4/T5 bind-pose global rotation rebinding (`R_target_bind`), analytical wrist-locked BO1 `viewhands_usmc` 2-bone IK solver (`standard`, `ads`, `dw_right`, `dw_left`), articulated weapon preparation with opt-in off-camera swap-geometry stripping, and pure-Rust QEM + optional headless Blender skinned `COLLAPSE` decimation.
- **PBR Baking, Native IWI v6/v13 & Atlassing (`af-materials`):** Metallic-Roughness PBR to T4/T5 `(color, normal, specular+cosine-gloss, emissive)` baking, OpenGL (+Y) / DirectX (-Y) normal normalization, pure-Rust mipmap generation and `DXT1`/`DXT3`/`DXT5`/`BC5`/`BGRA8` codecs, native **T4 IWI v6** (`IWi\x06`, 28-byte header) and **T5 IWI v13** (`IWi\x0D`, 48-byte header) reading/writing, UV-aware texture atlassing with tiling protection, SHA-256 material deduplication, multi-frame animated camos, and PNG QA contact sheets.
- **Audio, SoundAlias, WeaponDef & Pool Budgets (`af-audio-weapons`):** Batch `ffmpeg`/`ffprobe` audio transcoding (T4/T5 16-bit PCM WAV mono 3D / stereo 2D + LinkerMod-SE OGG) with optional EBU R128 LUFS normalization, T4 44-column and T5 63-column SoundAlias CSV generation, T4/T5 `WEAPONFILE\` generation and cross-game translation (dual-wield RH/LH, Pack-a-Punch variants, hide-tags guards), and worst-case stock map pool-budget headroom auditing.
- **OAT Linking, Binary Post-Patches & Deep Verification (`af-packer`, `af_zone_verify.exe`):** Zone staging, OAT v0.32.0 `Linker.exe` orchestration, automatic T5 two-zone weapon split (`<zone>.ff` + `<zone>_weapons.ff`), automatic T5 `GfxImage` and `XModel.highMipBounds` binary post-patches (plus T4 `GfxImage` post-patch), `.iwd` archiving, `lmse.json` manifest emission, and round-trip verification via OAT `Unlinker.exe` and standalone x64 C++23 `af_zone_verify.exe`.

### 2. Zero-FastFile LinkerMod-SE v2.1 Loose-Asset & Media Pipelines

- **Zero-FastFile Loose Mod Packs (`build-loose`):** Compile a `LoosePackSpec` JSON into a ready-to-drop LinkerMod-SE v2.1 loose mod folder with `0` FastFiles and no OAT link step. Processes textures with optional Scharr/Sobel normal (`_n`) and specular/roughness (`_s`, `_r`) derivation in PNG or DDS, virtual weapon profiles for `SE_CreateWeaponProfile` / `SE_LoadWeaponOverride`, 48 kHz `-1.0 dBTP` `.ogg` `SE_OverrideSoundAlias` audio overrides, validated SFNT fonts for `SE_LoadFont`, `lmse.json` / `se_*.json` manifests, and `.gsc` / `.gscpp` bootstrap scripts.
- **Sample-Aligned Adaptive Music Stems (`build-music-stems`):** Master 2 to 8 parallel 48 kHz `.ogg` adaptive music stems with verified `0`-sample drift across `OggS` page headers, optional EBU R128 LUFS normalization, `-1.0 dBTP` soft true-peak limiting, click-free loop-point crossfades, and `SE_AudioMusicCreateGroup` snippets.
- **Video-to-Flipbook Sprite Sheets (`video-to-flipbook`):** Convert `.mp4`/`.webm`/`.gif` clips (via FFmpeg Lanczos scaling) or frame directories into power-of-two flipbook PNG sprite sheets + `.flipbook.json` metadata (`trim`, `pingpong`, or `crossfade` looping) with `SE_LoadAnimatedImage` and `SE_OverlaySprite` snippets.
- **Image & SFNT Font Auditor (`audit-images`):** Automatically validate RGBA alpha transparency, white matte halo ratio, baked fake-checkerboard backgrounds, blank/solid textures, seamless wrap borders (`edge_seam_rms`), dimensions/power-of-two sizing, and `.ttf`/`.otf` SFNT font headers, glyph counts, and Unicode `cmap` coverage.
- **Batch Asset Pack Readiness Triage (`audit-asset-pack`):** Scan extracted Cold War / BO3 or custom asset directories in parallel using Rayon and classify every logical weapon, character, or prop as `READY`, `PARTIAL_REPAIRABLE`, or `INCOMPLETE_BLOCKED` with missing files, auto-repair actions, and blockers.

---

## Repository Layout

All conversion, retargeting, baking, audio, and packing logic lives in six shared Rust library crates exposed through the `assetforge.exe` CLI and paired with the native x64 C++23 `af_zone_verify.exe` binary:

```text
CoD-AssetForge/
|-- crates/
|   |-- af-core/              # Z-up LHC IR, math/quat/mat3/LBS, LZ4, SHA-256 cache, tool discovery
|   |-- af-formats/           # Mesh/anim/GDT binary & text codecs + headless Blender FBX bridge
|   |-- af-rig/               # FK LBS, <=128-bone collapse, bind-pose rebind, viewhands IK, LOD
|   |-- af-materials/         # PBR baker, DXT1/3/5/BC5/BGRA8, native IWI v6/v13, flipbooks, image/font audit
|   |-- af-audio-weapons/     # FFmpeg transcoding, music stems, T4/T5 SoundAlias & WeaponDef, pool budgets
|   |-- af-packer/            # OAT Linker driver, T4/T5 FF post-patches, loose LMSE v2.1, pack triage, verify
|   +-- af-cli/               # assetforge.exe (18 subcommands, human & --json output)
|-- native/af_zone_verify/    # x64 C++23 deep T4/T5 FastFile verifier (OAT Release_x64 libs)
|-- presets/                  # Bonemaps, T4/T5 techsets, pool ceilings, weapon templates, loose spec, Blender scripts
|-- tools/                    # Build, test, benchmark, release packager, mirror sync scripts
|-- tests/                    # Synthetic fixtures, fuzz torture, golden-math parity, E2E scenario runners
+-- docs/                     # User Guide, CLI Reference, Porting Guide, Architecture, Formats, Benchmarks
```

---

## Quickstart

### 1. Using the Portable Release Archive

Extract `CoD-AssetForge-v1.0.0.zip` to any folder. The portable archive contains:

```text
CoD-AssetForge-v1.0.0/
|-- bin/
|   |-- assetforge.exe        # Rust CLI (18 subcommands)
|   +-- af_zone_verify.exe    # Native x64 C++23 T4/T5 FastFile verifier
|-- presets/                  # Bonemaps, techsets, pool ceilings, weapon templates, loose spec, Blender helpers
|-- docs/                     # Complete documentation set
|-- README.md
|-- CHANGELOG.md
+-- LICENSE
```

Verify external tool discovery before running builds:

```powershell
.\bin\assetforge.exe doctor
.\bin\assetforge.exe --json doctor
```

### 2. Building from Source

#### Prerequisites

- **Rust** (`1.80+`, tested on `1.98.0`) and Cargo
- **Visual Studio (MSVC x64)** + **CMake** + an OpenAssetTools `Release_x64` source build (`AF_OAT_SRC_ROOT`) for `native/af_zone_verify`
- **Python 3.10+** (for `tools/build_assetforge.py`)
- Optional runtime tools: **OpenAssetTools v0.32.0** (`Linker.exe`, `Unlinker.exe`), **Blender 5.x** (`.fbx` bridge and skinned decimation), **FFmpeg / FFprobe** (audio transcoding, music stems, video flipbooks)

#### Build Commands (Windows PowerShell)

```powershell
# Full cached release build (Rust CLI + native x64 C++23 af_zone_verify.exe)
python .\tools\build_assetforge.py --release --oat-src-root "<OAT_SRC_ROOT>"

# Rust workspace only
cargo build --workspace --release
```

Built executables are staged into `build/bin/assetforge.exe` and `build/bin/af_zone_verify.exe`.

---

## CLI Examples

### OAT FastFile & `.iwd` Porting

**Port a high-bone enemy rig (`>128` bones) to T5 BO1 (`<=128` bones with FK LBS and bind-pose rebinding):**

```powershell
.\bin\assetforge.exe port-model `
  --input .\raw\heavy_trooper.xmodel_bin `
  --output .\staged\model_export\af_heavy_trooper.glb `
  --target t5 `
  --rig-profile humanoid `
  --bonemap-preset t9_to_t5_humanoid `
  --max-bones 128 `
  --oat-json
```

**Bake Metallic-Roughness PBR maps into native T5 IWI v13 (or T4 IWI v6) + OAT Material JSON + QA contact sheet:**

```powershell
.\bin\assetforge.exe bake-material `
  --input .\raw\carbine_pbr_dir `
  --output .\staged\materials `
  --target t5 `
  --class weapon_hero `
  --name mc/af_carbine_receiver `
  --max-size 2048
```

**Compile, auto-patch, archive (`.ff` + `.iwd` + `lmse.json`), and binary-verify a T5 pack:**

```powershell
.\bin\assetforge.exe build-pack `
  --spec .\staged\pack_spec.json `
  --out-dir .\out\my_mod_pack `
  --load-zone "<T5_GAME_DIR>\zone\Common\common_zombie.ff"
```

### Zero-FastFile LinkerMod-SE v2.1 & Media Workflows

**Build a zero-FastFile LinkerMod-SE v2.1 loose mod pack (`SE_LoadImage`, `SE_CreateWeaponProfile`, `SE_OverrideSoundAlias`, flipbooks, music stems, fonts):**

```powershell
.\bin\assetforge.exe build-loose `
  --spec .\presets\loose\sample_loose_spec.json `
  --out-dir .\out\my_loose_mod
```

**Master sample-aligned 48 kHz multi-stem `.ogg` adaptive music (`0`-sample drift, `-1.0 dBTP` limiter):**

```powershell
.\bin\assetforge.exe build-music-stems `
  --group-id zm_round_theme `
  --stem ambient=.\music\ambient.wav `
  --stem combat=.\music\combat.wav `
  --stem boss=.\music\boss.wav:-1.5 `
  --out-dir .\out\music_stems
```

**Convert a video clip into a power-of-two flipbook spritesheet (`SE_LoadAnimatedImage` / `SE_OverlaySprite`):**

```powershell
.\bin\assetforge.exe video-to-flipbook `
  --input .\raw\portal_loop.mp4 `
  --out .\out\portal_sheet.png `
  --cols 4 --rows 4 --tile-size 256 --fps 15 --loop-mode pingpong
```

**Audit icons, tileable camos, and SFNT fonts, or triage an extracted asset pack:**

```powershell
.\bin\assetforge.exe audit-images --input .\raw\hud_icons --mode icon --expect-alpha
.\bin\assetforge.exe audit-asset-pack --input .\raw\weapon_pack --kind weapon --out-json .\out\readiness.json
```

See [docs/CLI_REFERENCE.md](docs/CLI_REFERENCE.md) for all 18 `assetforge.exe` subcommands and `af_zone_verify.exe` flags.

---

## External Tool Auto-Discovery & `assetforge.toml`

CoD-AssetForge contains zero hardcoded machine paths. External tools are discovered in priority order:

1. **CLI flags** (`--oat-root`, `--linker`, `--unlinker`, `--blender`, `--ffmpeg`, `--ffprobe`, `--zone-verify`).
2. **Environment variables:** `AF_OAT_ROOT`, `AF_LINKER_EXE`, `AF_UNLINKER_EXE`, `AF_OAT_SRC_ROOT`, `AF_BLENDER_EXE`, `AF_FFMPEG_EXE`, `AF_FFPROBE_EXE`, `AF_ZONE_VERIFY_EXE`.
3. **`assetforge.toml`** in the current working directory (or passed via `--config <PATH>`).
4. **Executable-relative `bin/`** adjacent to `assetforge.exe`.
5. **System `PATH`** and standard OS install directories.

Example portable `assetforge.toml`:

```toml
default_target = "t5"
oat_root = "<OAT_ROOT>"
blender_exe = "<BLENDER_EXE>"
ffmpeg_exe = "<FFMPEG_EXE>"
ffprobe_exe = "<FFPROBE_EXE>"
zone_verify_exe = "./bin/af_zone_verify.exe"
cache_dir = "./.af_cache"
```

---

## Testing & Verification

```powershell
# Rust workspace unit/integration tests and lints
cargo test --workspace
cargo clippy --workspace --all-targets

# Unified offline verification harness (unit + fuzz + golden-math parity)
python .\tools\run_all_tests.py --unit --fuzz --parity

# Performance and memory regression benchmarks
python .\tools\run_benchmarks.py --verify
```

---

## Documentation Index

- [User Guide](docs/USER_GUIDE.md) - End-to-end CLI workflows for installation, OAT FastFile packs, loose LinkerMod-SE v2.1 packs, music stems, flipbooks, and audits
- [CLI Reference](docs/CLI_REFERENCE.md) - Complete reference for all 18 `assetforge.exe` subcommands and `af_zone_verify.exe`
- [T4 & T5 Mod Porting Guide](docs/T4_T5_PORTING_GUIDE.md) - Recipes for weapons, viewhands IK, enemies, PBR/IWI, audio, and pool budgets
- [Architecture](docs/ARCHITECTURE.md) - Workspace crate graph, Z-up LHC IR, caching, and native verifier boundary
- [Binary & Text Format Reference](docs/FORMATS.md) - Byte-level specs for IWI v6/v13, `.xmodel_bin`, `.semodel`, `.seanim`, XAnim v17/v19, T4/T5 FastFile patches, SoundAlias, `WEAPONFILE\`, and `lmse.json`
- [Performance & Memory Benchmarks](docs/BENCHMARKS.md) - Multi-core throughput, cache speedups, and peak RSS regression metrics
- [Changelog](CHANGELOG.md) - Release notes
- [License & Third-Party Attributions](LICENSE) - MIT license and third-party notices
