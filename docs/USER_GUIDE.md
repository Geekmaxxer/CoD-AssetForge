# CoD-AssetForge CLI User Guide

This guide covers day-to-day workflows for **`assetforge.exe`** (18 subcommands) and **`af_zone_verify.exe`** (native x64 C++23 FastFile binary verifier), targeting **Call of Duty: World at War (T4)**, **Call of Duty: Black Ops (T5)**, and **LinkerMod-SE v2.1** loose mod packs.

For exhaustive flag tables and JSON output schemas, see [CLI_REFERENCE.md](CLI_REFERENCE.md). For deep engine math, rig conventions, and T4 vs T5 differences, see [T4_T5_PORTING_GUIDE.md](T4_T5_PORTING_GUIDE.md).

---

## 1. Installation & Portable Layout

Download and extract `CoD-AssetForge-v1.0.0.zip` to any writable directory. No installer or registry edits are required:

```text
CoD-AssetForge-v1.0.0/
|-- bin/
|   |-- assetforge.exe        # Main Rust CLI (18 subcommands)
|   +-- af_zone_verify.exe    # Standalone x64 C++23 T4/T5 FastFile verifier
|-- presets/
|   |-- blender/              # Headless Blender .fbx bridge & skinned decimation helpers
|   |-- bonemaps/             # T9/Mixamo -> T4/T5 skeleton remapping JSON presets
|   |-- budgets/              # T4 Stock, T5 Stock & T5 LinkerMod-SE pool ceilings
|   |-- loose/                # sample_loose_spec.json for zero-FastFile LMSE v2.1 packs
|   |-- techsets/             # T4 & T5 OAT material techset definitions
|   +-- weapons/              # T4 & T5 WeaponDef templates
|-- docs/                     # User Guide, CLI Reference, Porting Guide, Architecture, Formats, Benchmarks
|-- README.md
|-- CHANGELOG.md
+-- LICENSE
```

Add the extracted `bin/` folder to your shell `PATH` or invoke `.\bin\assetforge.exe` directly from PowerShell. Every subcommand supports `--json` for scripting and CI automation, plus `--threads <N>` to cap Rayon worker concurrency.

---

## 2. Tool Discovery & `assetforge.toml`

Run `doctor` first to check which optional external tools are available on your machine:

```powershell
.\bin\assetforge.exe doctor
.\bin\assetforge.exe --json doctor
```

External tools are required only for the pipelines that invoke them:

- **OpenAssetTools v0.32.0 (`Linker.exe`, `Unlinker.exe`):** Required for `build-pack` and `verify-pack` FastFile linking/unlinking. Not required for `build-loose`, `bake-material`, `convert-iwi`, `port-model`, `port-anim`, `build-music-stems`, `video-to-flipbook`, `audit-images`, or `audit-asset-pack`.
- **FFmpeg & FFprobe (`ffmpeg.exe`, `ffprobe.exe`):** Required for `port-audio`, `build-music-stems`, sound overrides in `build-loose`, and video/GIF inputs to `video-to-flipbook` (frame-directory flipbooks do not need FFmpeg).
- **Blender 5.x (`blender.exe`):** Required only when importing `.fbx` models or running `--blender-decimate` skinned decimation.
- **`af_zone_verify.exe`:** Bundled in `bin/` alongside `assetforge.exe` and auto-discovered automatically.

### Resolution Priority

CoD-AssetForge never relies on hardcoded personal paths. Every tool is resolved in order:

1. Explicit CLI flag (`--oat-root`, `--linker`, `--unlinker`, `--blender`, `--ffmpeg`, `--ffprobe`, `--zone-verify`).
2. Environment variables (`AF_OAT_ROOT`, `AF_LINKER_EXE`, `AF_UNLINKER_EXE`, `AF_BLENDER_EXE`, `AF_FFMPEG_EXE`, `AF_FFPROBE_EXE`, `AF_ZONE_VERIFY_EXE`).
3. `assetforge.toml` in the working directory (or passed via `--config <PATH>`).
4. Executable-relative `bin/` next to `assetforge.exe`.
5. System `PATH` and standard Windows install locations.

### Portable `assetforge.toml` Example

Place an `assetforge.toml` file in your project root:

```toml
default_target = "t5"
oat_root = "<PATH_TO_OAT_v0.32.0>"
blender_exe = "<PATH_TO_BLENDER_EXE>"
ffmpeg_exe = "<PATH_TO_FFMPEG_EXE>"
ffprobe_exe = "<PATH_TO_FFPROBE_EXE>"
zone_verify_exe = "./bin/af_zone_verify.exe"
cache_dir = "./.af_cache"
```

---

## 3. Porting Models, Rigs & Animations (T4 & T5)

### Inspecting Source Assets

Inspect bone counts, vertex/surface counts, bounds, animation frame counts, or `.iwi`/`.ff` headers before porting:

```powershell
.\bin\assetforge.exe inspect .\raw\enemy_rig.xmodel_bin
.\bin\assetforge.exe inspect .\raw\vm_carbine_idle.xanim_bin
```

### Porting Skinned Models (`port-model`)

Retail T4 and T5 enforce a hard ceiling of `<= 128` bones per XModel and max 4 skin weights per vertex. `port-model` automatically converts coordinate systems (LHC Z-up <-> RHC Y-up), applies FK LBS rest-pose alignment, collapses excess helper/twist bones upward while renormalizing vertex skin weights, and writes target bind-pose global rotations (`R_target_bind`):

```powershell
# High-bone humanoid character to T5 (BO1)
.\bin\assetforge.exe port-model `
  --input .\raw\heavy_trooper.xmodel_bin `
  --output .\staged\model_export\af_heavy_trooper.glb `
  --target t5 `
  --rig-profile humanoid `
  --bonemap-preset t9_to_t5_humanoid `
  --max-bones 128 `
  --oat-json

# Mixamo humanoid to T4 (WaW) with pure-Rust QEM decimation
.\bin\assetforge.exe port-model `
  --input .\raw\mixamo_soldier.glb `
  --output .\staged\model_export\af_waw_soldier.xmodel_export `
  --target t4 `
  --rig-profile humanoid `
  --bonemap-preset mixamo_to_t4 `
  --max-bones 128 `
  --decimate-target 8500
```

For articulated weapons, use `--rig-profile articulated_weapon` so functional bones (`j_gun`, `tag_clip`, `tag_bolt_animate`, `tag_sights_on`) stay articulated. Off-camera BO3/CW swap geometry is stripped by default (pass `--no-strip-offcamera` to retain it). Add `--blender-decimate` to delegate skinned decimation to headless Blender `COLLAPSE`.

### Porting & Retargeting Animations (`port-anim`)

Compile animations to T5 Version-19 binary `xanim` or T4 Version-17 `xanim_export`:

```powershell
# T5 viewmodel animation with analytical BO1 viewhands_usmc wrist-locked IK
.\bin\assetforge.exe port-anim `
  --input .\raw\vm_carbine_reload.xanim_bin `
  --output .\staged\xanim\vm_af_carbine_reload `
  --target t5 `
  --viewmodel-ik `
  --viewmodel-mode standard `
  --format compiled

# T4 looped character animation
.\bin\assetforge.exe port-anim `
  --input .\raw\zombie_walk.seanim `
  --output .\staged\xanim_export\af_zombie_walk.xanim_export `
  --target t4 `
  --format xanim_export `
  --looped
```

Supported `--viewmodel-mode` options are `standard`, `ads`, `dw_right`, and `dw_left`.

### End-to-End Weapon & Enemy Scaffolding (`port-weapon`, `port-enemy`, `port-audio`)

For full weapon or enemy staging (models + animations + materials + `WEAPONFILE\` + SoundAlias CSV + `PackBuildSpec`):

```powershell
.\bin\assetforge.exe port-weapon `
  --input .\raw\carbine_dir `
  --output .\staged\af_carbine_pkg `
  --target t5 `
  --name af_carbine_zm `
  --template assault_rifle `
  --pap

.\bin\assetforge.exe port-enemy `
  --input .\raw\heavy_trooper_dir `
  --output .\staged\af_heavy_trooper_pkg `
  --target t5 `
  --name af_heavy_trooper `
  --rig-profile humanoid

.\bin\assetforge.exe port-audio `
  --input .\raw\carbine_sfx `
  --output .\staged\audio `
  --target t5 `
  --format wav `
  --lufs -16.0 `
  --trim-silence
```

---

## 4. Baking PBR Materials, Native IWI v6/v13 & Texture Atlases

### Baking PBR Sets (`bake-material`)

`bake-material` converts Metallic-Roughness PBR textures (`albedo`, `normal`, `roughness`, `metallic`, `ao`, `emissive`, `opacity`) into T4/T5 `(color, normal, specular+cosine-gloss, emissive)` native `.iwi` maps, OAT Material JSON, and a PNG QA contact sheet:

```powershell
# T5 weapon hero material (camo-ready Surface 0 techset + IWI v13)
.\bin\assetforge.exe bake-material `
  --input .\raw\carbine_pbr `
  --output .\staged\materials `
  --target t5 `
  --class weapon_hero `
  --name mc/af_carbine_receiver `
  --max-size 2048

# T4 opaque material with OpenGL (+Y) normal flip and UV-safe texture atlassing
.\bin\assetforge.exe bake-material `
  --input .\raw\prop_pbr `
  --output .\staged\t4_materials `
  --target t4 `
  --class lit_opaque `
  --opengl-normal `
  --atlas `
  --max-size 1024
```

Material classes: `weapon_hero`, `lit_opaque`, `alpha_cutout`, `alpha_blend`, `reflex_sight`, `emissive_replace`, `emissive_add`, and `animated_camo`. When `--atlas` is enabled, surfaces with tiling UVs outside `[0, 1]` are automatically skipped so repeated textures never corrupt.

### Direct IWI v6 & IWI v13 Conversion (`convert-iwi`)

CoD-AssetForge reads and writes both **T4 IWI v6** (`IWi\x06`, 28-byte header) and **T5 IWI v13** (`IWi\x0D`, 48-byte header) natively in pure Rust without calling external image converters:

```powershell
# Encode PNG -> T4 IWI v6 (DXT5)
.\bin\assetforge.exe convert-iwi `
  --input .\raw\crate_c.png `
  --output .\staged\images\af_crate_c.iwi `
  --target t4 `
  --format dxt5

# Encode normal map -> T5 IWI v13 (BC5/DXN with mipmap normal renormalization)
.\bin\assetforge.exe convert-iwi `
  --input .\raw\crate_n.png `
  --output .\staged\images\af_crate_n.iwi `
  --target t5 `
  --format bc5 `
  --normal-map

# Decode any existing T4 or T5 .iwi back to PNG for inspection
.\bin\assetforge.exe convert-iwi `
  --input .\staged\images\af_crate_c.iwi `
  --output .\inspect\af_crate_c.png
```

---

## 5. Building & Verifying OAT FastFiles & `.iwd` Packs (T4 & T5)

### Compiling, Patching & Packaging (`build-pack`)

`build-pack` stages an OAT project from a `PackBuildSpec` JSON, runs the pool-budget gate, invokes OAT `Linker.exe`, applies required binary post-patches automatically, builds the `.iwd` archive and `lmse.json`, and verifies every output FastFile:

```powershell
.\bin\assetforge.exe build-pack `
  --spec .\staged\pack_spec.json `
  --out-dir .\out\af_my_mod `
  --load-zone "<T5_GAME_DIR>\zone\Common\common_zombie.ff"
```

What `build-pack` handles automatically:

- **T5 Two-Zone Weapon Split:** When a T5 pack contains both custom XModels and custom Weapons, `build-pack` emits `<zone>.ff` (models/anims/materials/images) and `<zone>_weapons.ff` (linked with `-l <zone>.ff`) so patched XModel `highMipBounds` never shift `XFILE_BLOCK_VIRTUAL` offsets inside `WeaponVariantDef`.
- **T5 Binary Post-Patches:** Runs `patch_t5_ff_gfx_images` (populating OAT v0.32.0's zeroed disk `GfxImage` metadata) and `patch_t5_ff_xmodel_highmip_bounds` (preventing retail BO1 `r_stream.cpp` crashes).
- **T4 Binary Post-Patch:** Runs `patch_t4_ff_gfx_images` using native IWI v6 headers.
- **Packaging:** Packs `images/*.iwi` and audio into `iw_<zone>.iwd` and emits `lmse.json` for T5 LinkerMod-SE packs.

### Standalone Verification (`verify-pack` & `af_zone_verify.exe`)

Verify any compiled T4 or T5 `.ff` and companion `.iwd` directly:

```powershell
# Full verification (header check + OAT Unlinker.exe --skip-obj + af_zone_verify.exe)
.\bin\assetforge.exe verify-pack `
  --ff .\out\af_my_mod\af_my_mod.ff `
  --iwd .\out\af_my_mod\iw_af_my_mod.iwd

# Direct native x64 C++23 verifier invocation (pure JSON to stdout)
.\bin\af_zone_verify.exe .\out\af_my_mod\af_my_mod.ff --iwd .\out\af_my_mod\iw_af_my_mod.iwd --strict
```

Both commands exit `0` when all structural checks pass and `1` if any error is found (such as `XMODEL_TOO_MANY_BONES`, `T5_XMODEL_NULL_HIGHMIP_BOUNDS`, `GFXIMAGE_ZERO_METADATA`, or `IWI_DIMENSION_MISMATCH`).

---

## 6. Zero-FastFile LinkerMod-SE v2.1 Loose Mod Packs (`build-loose`)

When targeting **LinkerMod-SE v2.1**, you can ship custom textures, animated flipbooks, virtual weapon overrides, OGG sound overrides, adaptive music groups, and custom TrueType/OpenType fonts with **`0` FastFiles** and no OAT `Linker.exe` run.

Start from the shipped portable template at `presets/loose/sample_loose_spec.json`:

```json
{
  "mod_name": "my_lmse_loose_mod",
  "author": "ModAuthor",
  "version": "1.0.0",
  "lmse_min_version": "2.1.1",
  "textures": [
    {
      "name": "camo_custom_01",
      "source": "textures/my_camo.png",
      "derive_normal": true,
      "derive_spec_roughness": true,
      "output_format": "png",
      "normal_strength": 1.0,
      "srgb": true
    }
  ],
  "weapon_profiles": [
    {
      "weapon": "m1911_zm",
      "display_name": "Custom M1911",
      "damage": 120,
      "clip_size": 12,
      "max_ammo": 96,
      "fire_time": 0.11,
      "reload_time": 1.45,
      "camo_texture": "camo_custom_01"
    }
  ],
  "sound_overrides": [
    {
      "alias": "wpn_m1911_fire_plr",
      "source": "audio/my_fire.wav",
      "volume": 0.92,
      "output_format": "ogg"
    }
  ],
  "fonts": [
    {
      "name": "objectivefont",
      "source": "fonts/custom_hud.ttf",
      "pixel_height": 32
    }
  ],
  "generate_gsc_bootstrap": true,
  "generate_gscpp_bootstrap": true
}
```

Compile the loose mod folder:

```powershell
.\bin\assetforge.exe build-loose `
  --spec .\my_loose_spec.json `
  --out-dir .\out\my_lmse_loose_mod
```

Outputs produced inside `.\out\my_lmse_loose_mod`:

- `lmse.json` (`format_version: 2`, `zones: []`, `fastFilesCreated: 0`)
- Processed PNG or DDS (`DXT1`/`DXT3`/`DXT5`/`BC5`/`BGRA8`) textures plus optional derived normal (`_n`, Scharr/Sobel) and specular/roughness (`_s`, `_r`) maps
- 48 kHz `-1.0 dBTP` `.ogg` sound overrides (`se_sound_overrides.json` for `SE_OverrideSoundAlias`)
- Virtual weapon profiles (`se_weapon_profiles.json` for `SE_CreateWeaponProfile` / `SE_LoadWeaponOverride`)
- Validated SFNT fonts (`se_fonts.json` for `SE_LoadFont`)
- Flipbook sheets and multi-stem music groups (when declared in the spec)
- Chunked `.gsc` and `.gscpp` bootstrap scripts plus `loose_build_receipt.json`

---

## 7. Sample-Aligned Adaptive Multi-Stem `.ogg` Music (`build-music-stems`)

Adaptive music in LinkerMod-SE (`SE_AudioMusicCreateGroup`) requires every stem layer (for example `ambient`, `combat`, `boss`) to share the exact same sample count so crossfading layers stay locked on beat.

```powershell
.\bin\assetforge.exe build-music-stems `
  --group-id zm_round_theme `
  --stem ambient=.\music\ambient.wav `
  --stem combat=.\music\combat.wav `
  --stem boss=.\music\boss.wav:-1.5 `
  --out-dir .\out\music_stems `
  --sample-rate 48000 `
  --lufs -16.0 `
  --true-peak -1.0 `
  --loop-fade-ms 30 `
  --align pad
```

Key guarantees:

- Accepts 2 to 8 stems (`NAME=PATH` or `NAME=PATH:GAIN_DB` for per-stem trim).
- Aligns mismatched track lengths via `--align pad` (pad to longest) or `--align trim` (trim to shortest).
- Applies optional EBU R128 integrated loudness normalization (`--no-lufs` to disable), a `-1.0 dBTP` soft true-peak limiter, and click-free loop-point crossfading (`--loop-fade-ms`).
- Verifies `0`-sample drift directly from encoded `OggS` page `granulepos` headers (exits `1` if drift is non-zero).
- Writes `music_group.json` alongside ready-to-paste `SE_AudioMusicCreateGroup` and dynamic crossfade GSC/GSC++ snippets.

---

## 8. Video-to-Flipbook Sprite Sheets (`video-to-flipbook`)

Convert an `.mp4`, `.webm`, `.gif`, or a folder of numbered image frames into a power-of-two sprite sheet PNG and `.flipbook.json` manifest for `SE_LoadAnimatedImage` and `SE_OverlaySprite`:

```powershell
.\bin\assetforge.exe video-to-flipbook `
  --input .\raw\teleporter_fx.mp4 `
  --out .\out\textures\teleporter_sheet.png `
  --cols 4 `
  --rows 4 `
  --tile-size 256 `
  --fps 15 `
  --loop-mode crossfade `
  --blend-frames 4 `
  --target-image af_teleporter_screen `
  --overlay-id af_teleporter_hud
```

Loop modes:

- `trim`: Samples evenly across the clip and trims to `cols * rows` frames.
- `pingpong`: Mirrors forward and reverse playback for seamless oscillation.
- `crossfade`: Blends the last `--blend-frames` frames over the opening frames to eliminate loop pops and reports `loopSeamRms` in the receipt.

Ensure `cols * tile-size` and `rows * tile-size` are powers of two and do not exceed `--max-sheet-dim` (default `2048`).

---

## 9. Auditing Images, Icons, Camos & Fonts (`audit-images`)

Catch broken textures, AI-generated transparency defects, bad tileable seams, and corrupt fonts before packing:

```powershell
# Audit HUD/perk icons for true RGBA alpha, white matte halos, and fake checkerboards
.\bin\assetforge.exe audit-images `
  --input .\raw\hud_icons `
  --mode icon `
  --expect-alpha `
  --require-pow2

# Audit tileable camos or environment textures for wrap-edge seams
.\bin\assetforge.exe audit-images `
  --input .\raw\camos `
  --mode tileable `
  --check-seamless `
  --max-seam-rms 0.12

# Validate TrueType (.ttf) and OpenType (.otf) SFNT headers, glyph counts & Unicode cmap
.\bin\assetforge.exe audit-images `
  --input .\raw\fonts `
  --mode font
```

With `--mode auto` (default), `audit-images` inspects both images (`.png`, `.tga`, `.jpg`, `.bmp`, `.tif`, `.dds`, `.iwi`) and fonts (`.ttf`, `.otf`) recursively, inferring icon vs tileable rules from filenames. It returns exit code `0` when all files pass and `1` if any defect is detected.

---

## 10. Batch Asset Pack Readiness Triage (`audit-asset-pack`)

Before porting a large extracted Cold War, BO3, or custom asset dump, run `audit-asset-pack` to classify every asset in parallel:

```powershell
.\bin\assetforge.exe audit-asset-pack `
  --input .\raw\extracted_weapons `
  --kind weapon `
  --max-bones 128 `
  --out-json .\out\weapon_readiness.json
```

Each discovered asset is classified into one of three buckets:

- **`READY`:** Meshes, animations, PBR maps, and bone counts (`<= 128`) are complete and ready to port directly.
- **`PARTIAL_REPAIRABLE`:** Porting can proceed with automated fixes (listed in `autoRepairActions`, such as collapsing `> 128` bones via `af-rig` or deriving missing specular/roughness maps from diffuse).
- **`INCOMPLETE_BLOCKED`:** Missing mandatory source files or corrupt meshes/animations (listed in `missingFiles` and `blockingReasons`) that must be resolved before linking.

Filter by `--kind auto`, `weapon`, `character`, or `prop`.

---

## 11. Troubleshooting & Pool Budget Tips

### Checking Pool Headroom Before Linking (`audit-budget`)

Run `audit-budget` against T4 Stock, T5 Stock, or T5 LinkerMod-SE profiles before compiling large packs:

```powershell
.\bin\assetforge.exe audit-budget `
  --target t5 `
  --profile t5_stock `
  --stock-map Ascension `
  --weapons 24 --materials 180 --images 420 --xmodels 64 --xanims 210 --max-bones 128
```

Hard ceilings to keep in mind:

| Engine Profile | `weapon` | `material` | `image` | `xmodel` | `xanim` | Max Bones / XModel |
| --- | --- | --- | --- | --- | --- | --- |
| **T4 WaW Stock** | `128` | `2048` | `4096` | `1024` | `4096` | `128` |
| **T5 BO1 Stock** | `254` | `4096` | `8192` | `4096` | `8192` | `128` |
| **T5 LinkerMod-SE** | `254` (hard cap) | Expanded | Expanded | Expanded | `8192` | `128` |

### Common Issues & Fixes

| Symptom | Cause & Resolution |
| --- | --- |
| `doctor` reports `linker` or `unlinker` missing | Point `AF_OAT_ROOT` (or `oat_root` in `assetforge.toml`) to your OpenAssetTools v0.32.0 directory, or pass `--linker` / `--unlinker` explicitly. |
| `.fbx` import or `--blender-decimate` fails | Install Blender 5.x and set `AF_BLENDER_EXE` or `blender_exe` in `assetforge.toml` (Blender is not added to Windows `PATH` by default). |
| `port-audio`, `build-music-stems`, or video `video-to-flipbook` fails | Install FFmpeg (including `ffprobe.exe`) on `PATH` or set `AF_FFMPEG_EXE` and `AF_FFPROBE_EXE` in `assetforge.toml`. |
| `build-pack` fails with budget overflow | Reduce custom weapons (`<= 254` total on T5, `<= 128` on T4), enable `--atlas` during `bake-material` to shrink `material`/`image` counts, or target `t5_linkermod_se` when shipping for LinkerMod-SE. |
| `af_zone_verify.exe` flags `GFXIMAGE_ZERO_METADATA` or `T5_XMODEL_NULL_HIGHMIP_BOUNDS` | Do not pass `--skip-patch` to `build-pack`; keep automatic T4/T5 binary post-patches enabled. |
| `af_zone_verify.exe` flags `IWI_MISSING` | Ensure every custom `.iwi` is packed under `images/<name>.iwi` inside your companion `.iwd` and pass `--iwd` (or `--images-dir`) when verifying. |
| `audit-images` flags `fake_checkerboard_score` or `white_halo_ratio` | Re-export HUD/perk icons with true RGBA transparency instead of a baked grey/white checkerboard background and clean white fringe pixels along alpha edges. |
| `build-music-stems` exits `1` on stem count or alignment | Supply between `2` and `8` `--stem` flags and confirm every input audio file decodes cleanly with `ffprobe`. |
