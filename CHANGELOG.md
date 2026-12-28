# Changelog

All notable changes to **CoD-AssetForge** are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

---

## [1.0.0] - 2026-12-28

Initial public CLI release of **CoD-AssetForge**: a pure-Rust (`assetforge.exe`) and x64 C++23 (`af_zone_verify.exe`) cross-game asset porting toolchain, OpenAssetTools (OAT) FastFile/IWD pack builder, binary zone verifier, and zero-FastFile LinkerMod-SE v2.1 loose-asset and media pipeline targeting **Call of Duty: World at War (T4)** and **Call of Duty: Black Ops (T5)**.

### Added

#### Core IR, Caching & Portable Discovery (`crates/af-core`)
- Canonical Z-up left-handed (LHC) inch-scale Intermediate Representation (`AfMesh`, `AfSkeleton`, `AfAnim`, `AfMaterial`, `AfAudioSpec`, `AfSoundAlias`, `AfWeaponDef`, `AfPackManifest`, `AfDiagnostic`).
- Exact LHC Z-up <-> glTF 2.0 RHC Y-up coordinate, normal, inverse bind matrix, and triangle winding transforms (`CM_TO_INCH = 1.0 / 2.54`).
- Pure-Rust CoD `*LZ4*` block codec with strict bounds validation.
- Deterministic SHA-256 content-addressed cache (`af_cache`) and configurable Rayon thread pool runner.
- Portable external tool discovery (`ToolRegistry`) supporting CLI overrides, `AF_*` environment variables, `assetforge.toml`, executable-relative `bin/`, `PATH`, and standard OS install locations.

#### Multi-Format Importers & Exporters (`crates/af-formats`)
- Mesh readers and writers: `.xmodel_bin` v7 (`*LZ4*` TLV), `.xmodel_export`, `.semodel` v1, `.glb`/`.gltf` 2.0, `.obj`, and headless Blender 5.x `.fbx` bridge (`presets/blender/blender_fbx_bridge.py`).
- Animation readers and writers: `.xanim_bin` (`*LZ4*`), `.xanim_export` (T4 Version-17), `.seanim` v1, and compiled T5 Version-19 / T4 Version-17 binary `xanim` (with OAT `CompiledXAnimLoader` half-quat and quantization parity).
- `.gdt` (Game Data Table) parser and emitter plus OAT JSON exporters (`xmodel/*.json`, `materials/*.json`).

#### Rig Retargeting, Viewhands IK & Decimation (`crates/af-rig`)
- Forward Kinematics Linear Blend Skinning (FK LBS) rest-pose aligner for modern high-bone rigs.
- Weight-preserving `>128 -> <=128` bone collapse enforcing the T4/T5 128-bone ceiling and max-4 renormalized vertex skin weights.
- Target bind-pose global rotation matrix rebinding (`R_target_bind`) to prevent twisted limbs and wrists under stock T4/T5 XAnims.
- Analytical wrist-locked BO1 `viewhands_usmc` 2-bone IK solver (`BO1_TORSO_REST`, `BO1_UPPER_ARM_LEN = 12.0939`, `BO1_FORE_ARM_LEN = 11.5711`, behind-camera shoulder anchors `L: -4.0`, `R: -11.0`, `RX180` parity, elbow pole vectors) supporting `standard`, `ads`, `dw_right`, and `dw_left` modes.
- Articulated weapon preparation preserving functional tags and animated bones with opt-in BO3/CW off-camera swap-geometry stripping.
- Pure-Rust quadric error metric (QEM) LOD decimation and optional headless Blender skinned `COLLAPSE` decimation (`presets/blender/blender_decimate_skinned.py`).

#### PBR Baking, Native IWI v6/v13, Flipbooks & Image/Font Auditing (`crates/af-materials`)
- Metallic-Roughness PBR to T4/T5 `(color, normal, specular+cosine-gloss, emissive)` baker with explicit OpenGL (+Y) to DirectX (-Y) normal green-channel flip, Z reconstruction, and unit-length mipmap renormalization.
- Native pure-Rust mipmap generator and block codecs (`DXT1`, `DXT3`, `DXT5`/`DXT5nm`, `BC5`/`DXN`, `BGRA8`).
- Native pure-Rust readers and writers for both **T4 IWI v6** (`IWi\x06`, 28-byte header, 4 picmip slots) and **T5 IWI v13** (`IWi\x0D`, 48-byte header, 8 picmip slots) with exact smallest-to-largest mip ordering.
- MaxRects UV-aware texture atlaser with automatic tiling-UV protection, gutter extrusion, UV remapping, and SHA-256 material deduplication.
- T4 and T5 OAT material techset presets (`weapon_hero`, `lit_opaque`, `alpha_cutout`, `alpha_blend`, `reflex_sight`, `emissive_replace`, `emissive_add`, `animated_camo`), multi-frame animated camo sequence generator, and PNG QA contact-sheet / 8x compression-diff generator.
- Diffuse-to-normal (Scharr/Sobel) and diffuse-to-specular/roughness derivation for loose PNG/DDS workflows.
- Video-to-flipbook encoder (`build_video_flipbook`) converting `.mp4`/`.webm`/`.gif` clips (via FFmpeg Lanczos scaling) or frame directories into power-of-two sprite sheets + `.flipbook.json` metadata (`trim`, `pingpong`, `crossfade` looping) with `SE_LoadAnimatedImage` and `SE_OverlaySprite` snippets.
- Image and SFNT font auditor (`audit_images_path`) detecting missing true RGBA alpha, white matte halos (`white_halo_ratio`), baked fake-checkerboard backgrounds (`fake_checkerboard_score`), blank/solid textures (`pixel_std`), non-seamless wrap borders (`edge_seam_rms`, `seam_ratio`), non-power-of-two dimensions, and `.ttf`/`.otf` SFNT header, glyph table, and Unicode `cmap` integrity.

#### Audio, Music Stems, SoundAlias, WeaponDef & Pool Budgets (`crates/af-audio-weapons`)
- Batch `ffmpeg`/`ffprobe` audio converter for T4/T5 16-bit PCM WAV (mono 3D / stereo 2D) and LinkerMod-SE OGG Vorbis with optional EBU R128 LUFS normalization and silence trimming.
- Sample-aligned adaptive music stem mastering (`build_music_stems`) supporting 2 to 8 parallel 48 kHz `.ogg` stems with `0`-sample drift verified across `OggS` page `granulepos` headers, optional EBU R128 LUFS normalization (`-16.0 LUFS` default), `-1.0 dBTP` soft true-peak limiting, seamless loop crossfades, and `SE_AudioMusicCreateGroup` snippets.
- Canonical T4 (44-column) and T5 (63-column) SoundAlias CSV generators and validators.
- T4 and T5 `WEAPONFILE\` parser, generator, and cross-game translator (magazine-count vs raw-reserve conversion, T4 19-value `playerAnimType` enforcement, T4 `<=8` / T5 `<=32` `hideTags` guards, dual-wield RH/LH pair linkage, Pack-a-Punch variants, and right-hand melee templates), plus virtual weapon profile emission for `SE_CreateWeaponProfile` / `SE_LoadWeaponOverride` and `SE_OverrideSoundAlias`.
- Engine pool-budget headroom auditor (`presets/budgets/pool_ceilings.json`) against T4 Stock, T5 Stock, and T5 LinkerMod-SE profiles with worst-case stock map baselines.

#### OAT Packer, Binary Post-Patches, Zero-FastFile Loose Packs & Triage (`crates/af-packer`)
- Complete OAT v0.32.0 project staging and `Linker.exe` build driver for T4 and T5.
- Automatic T5 FastFile (`IWffu100` v473) binary post-patches: `patch_t5_ff_gfx_images` (52B `T5::GfxImage` + 12B `GfxImageLoadDef`) and `patch_t5_ff_xmodel_highmip_bounds` (deterministic `Loader_XModel` walk inserting `numSurfs * 16` `XModelHighMipBounds` bytes and updating `XFile.size` + `XFILE_BLOCK_VIRTUAL`).
- Automatic T5 two-zone weapon split (`<zone>.ff` + `<zone>_weapons.ff` linked with `-l <zone>.ff`) preserving exact `XFILE_BLOCK_VIRTUAL` alias offsets when a pack contains both custom XModels and custom Weapons.
- Automatic T4 FastFile (`IWffu100` v387) binary post-patch: `patch_t4_ff_gfx_images` (36B `T4::GfxImage` + 16B `T4::GfxImageLoadDef` populated from native IWI v6 headers).
- `.iwd` ZIP packager, LinkerMod-SE `lmse.json` manifest generator, and end-to-end `Unlinker.exe` + `af_zone_verify.exe` verification orchestrator.
- Zero-FastFile LinkerMod-SE v2.1 loose pack pipeline (`build_loose_pack_pipeline`) producing ready-to-drop loose mod folders (`0` FastFiles, `lmse.json`, `se_*.json` manifests, `loose_build_receipt.json`, and chunked `.gsc` / `.gscpp` bootstrap scripts).
- Parallel batch asset pack readiness auditor (`audit_asset_pack_pipeline`) classifying extracted Cold War / BO3 or custom asset packs as `READY`, `PARTIAL_REPAIRABLE`, or `INCOMPLETE_BLOCKED`.

#### CLI & Native x64 C++23 Binary Verifier (`crates/af-cli`, `native/af_zone_verify`)
- `assetforge.exe` CLI with 18 subcommands (`inspect`, `port-model`, `port-anim`, `bake-material`, `convert-iwi`, `port-weapon`, `port-enemy`, `port-audio`, `build-pack`, `verify-pack`, `audit-budget`, `bench`, `doctor`, `build-loose`, `build-music-stems`, `video-to-flipbook`, `audit-images`, `audit-asset-pack`), human-readable and `--json` output modes, and strict exit codes.
- Standalone x64 C++23 `af_zone_verify.exe` linking OpenAssetTools `Release_x64` static libraries with zlib pre-validation and Win32 SEH crash guards (`seh_guard.c`) for deep T4/T5 XAsset structural auditing and companion `.iwd` / loose `.iwi` header verification.

#### Presets & Documentation (`presets/`, `docs/`)
- Built-in presets for bonemaps (`t9_to_t5_humanoid`, `t9_to_t5_quadruped`, `t9_to_t5_viewmodel`, `t9_to_t4_humanoid`, `mixamo_to_t5`, `mixamo_to_t4`), T4/T5 techsets, engine pool ceilings, T4/T5 weapon templates, Blender helper scripts, and `presets/loose/sample_loose_spec.json`.
- Shipped documentation suite: `docs/USER_GUIDE.md`, `docs/CLI_REFERENCE.md`, `docs/T4_T5_PORTING_GUIDE.md`, `docs/ARCHITECTURE.md`, `docs/FORMATS.md`, and `docs/BENCHMARKS.md`.

### Performance & Quality Highlights

- **Rayon Parallel IWI Encoding:** `5.5x` multi-threaded speedup (`156.4 MP/s` in-process benchmark; `44.6%` faster post-optimization).
- **Warm SHA-256 Cache Rebuilds:** `14.8x` faster than cold builds (`8.5 ms` warm vs `125.6 ms` cold on 32 cached entries).
- **Memory Footprint:** 4096x4096 13-mip DXT5 IWI v13 encoding completes in `321 ms` with `149.8 MiB` peak RSS.
- **Verification & Parity:** Exact `0.0` position/normal/IBM delta on glTF LHC/RHC round-trip, `< 6e-7 in` BO1 viewhands wrist-lock accuracy, retail T4 IWI v6 & T5 IWI v13 header parity, verified `0`-sample drift on multi-stem `.ogg` music groups, and live offline OAT v0.32.0 T4 & T5 FastFile compilation, patching, unlinking, and `af_zone_verify.exe` inspection with `0` errors.
