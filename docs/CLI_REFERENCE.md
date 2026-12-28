# CoD-AssetForge CLI Reference

Complete command-line reference for **`assetforge.exe`** (all 18 subcommands) and **`af_zone_verify.exe`** (native x64 C++23 FastFile binary verifier), verified against CoD-AssetForge v1.0.0.

---

## 1. `assetforge.exe` Global Options

Global flags may appear before or after any subcommand:

```text
assetforge.exe [GLOBAL OPTIONS] <COMMAND> [COMMAND OPTIONS]
```

| Global Flag | Type | Description |
| --- | --- | --- |
| `--json` | bool | Emit structured, machine-readable JSON output to `stdout`. |
| `--config <PATH>` | path | Load an explicit `assetforge.toml` configuration file (defaults to `./assetforge.toml` if present). |
| `--threads <N>` | usize | Override Rayon worker thread count (defaults to logical CPU count). |
| `-h`, `--help` | bool | Print usage help for the CLI or active subcommand. |
| `-V`, `--version` | bool | Print `assetforge` version (`1.0.0`). |

### Exit Codes

- `0`: Command succeeded (and for `verify-pack`, `audit-budget`, `build-loose`, `build-music-stems`, and `audit-images`, all checks and drift/quality gates passed).
- `1`: Command failed, validation error occurred, pool budget overflowed, music stem drift exceeded `0` samples, image/font audit failed, or binary verification reported errors.

---

## 2. Subcommand Reference

### 2.1 `inspect`

Inspect any supported asset file (`.glb`, `.gltf`, `.obj`, `.xmodel_bin`, `.xmodel_export`, `.semodel`, `.xanim_bin`, `.xanim_export`, `.seanim`, `.iwi`, `.ff`, `.iwd`, `.gdt`, `.wav`, `WEAPONFILE`).

```powershell
assetforge.exe inspect <PATH> [--zone-verify <PATH>]
assetforge.exe inspect --input <PATH> [--zone-verify <PATH>]
```

| Flag | Default | Description |
| --- | --- | --- |
| `<PATH>` | required* | Positional asset file path to inspect (`*`unless `-i/--input` is given). |
| `-i, --input <PATH>` | - | Alternative flag form for the input path (mutually exclusive with positional `<PATH>`). |
| `--zone-verify <PATH>` | auto | Explicit path to `af_zone_verify.exe` for deep `.ff` XAsset inspection. |

---

### 2.2 `port-model`

Port, align, collapse (`<= 128` bones), rebind, optionally decimate, and export a 3D model for CoD T4 or T5.

```powershell
assetforge.exe port-model -i <INPUT> -o <OUTPUT> [OPTIONS]
```

| Flag | Default | Description |
| --- | --- | --- |
| `-i, --input <PATH>` | required | Input model (`.glb`, `.gltf`, `.obj`, `.fbx`, `.xmodel_bin`, `.xmodel_export`, `.semodel`). |
| `-o, --output <PATH>` | required | Output model file path or directory. |
| `--target <t4\|t5>` | `t5` | Target CoD engine (`t4` = WaW, `t5` = BO1). |
| `--rig-profile <PROFILE>` | `humanoid` | Retarget profile: `humanoid`, `quadruped`, `viewmodel`, `articulated_weapon` (`articulated-weapon`), `rigid_prop` (`rigid-prop`). |
| `--max-bones <N>` | `128` | Maximum output bone count (hard engine ceiling is `128`). |
| `--decimate-target <N>` | none | Optional target vertex count for decimation. |
| `--blender-decimate` | `false` | Use headless Blender 5.x skinned `COLLAPSE` decimation instead of pure-Rust QEM. |
| `--bonemap <PATH>` | none | Custom bonemap JSON file path. |
| `--bonemap-preset <ID>` | none | Built-in bonemap preset ID (`t9_to_t5_humanoid`, `t9_to_t5_quadruped`, `t9_to_t5_viewmodel`, `t9_to_t4_humanoid`, `mixamo_to_t5`, `mixamo_to_t4`). |
| `--format <FMT>` | inferred | Explicit output format: `glb`, `xmodel_export` (`xmodel-export`), `xmodel_bin` (`xmodel-bin`), `semodel`, `obj`. |
| `--no-strip-offcamera` | `false` | Keep off-camera swap geometry when preparing articulated weapons. |
| `--no-rebind` | `false` | Collapse bones without overwriting target bind-pose rotations (`R_target_bind`). |
| `--oat-json` | `false` | Emit an OAT `xmodel/<name>.json` alongside the exported model. |
| `--name <STR>` | inferred | Override output model asset name. |

---

### 2.3 `port-anim`

Retarget and compile an animation to T4 Version-17 or T5 Version-19 XAnim (including optional BO1 `viewhands_usmc` analytical wrist-locked IK).

```powershell
assetforge.exe port-anim -i <INPUT> -o <OUTPUT> [OPTIONS]
```

| Flag | Default | Description |
| --- | --- | --- |
| `-i, --input <PATH>` | required | Input animation (`.xanim_bin`, `.xanim_export`, `.seanim`, compiled `xanim`, or viewhands pose `.json`). |
| `-o, --output <PATH>` | required | Output animation file path or directory. |
| `--target <t4\|t5>` | `t5` | Target CoD engine. |
| `--skeleton <PATH>` | none | Optional target reference skeleton model file. |
| `--viewmodel-ik` | `false` | Enable analytical wrist-locked BO1 `viewhands_usmc` 2-bone IK solver. |
| `--viewmodel-mode <MODE>` | `standard` | Viewmodel retargeting mode: `standard`, `ads`, `dw_right` (`dw-right`), `dw_left` (`dw-left`). |
| `--format <FMT>` | inferred | Explicit output format: `compiled` (`xanim`), `xanim_export` (`xanim-export`), `xanim_bin` (`xanim-bin`), `seanim`. |
| `--fps <F32>` | source | Override animation framerate (FPS). |
| `--looped` | `false` | Mark output animation as looped (`flags \|= 1`). |
| `--name <STR>` | inferred | Override output animation asset name. |

---

### 2.4 `bake-material`

Bake PBR Metallic-Roughness texture sets into T4/T5 `(color, normal, specular+gloss, emissive)` native `.iwi` maps, OAT Material JSON, optional texture atlases, and PNG QA contact sheets.

```powershell
assetforge.exe bake-material -i <INPUT> -o <OUTPUT_DIR> [OPTIONS]
```

| Flag | Default | Description |
| --- | --- | --- |
| `-i, --input <PATH>` | required | Input material JSON, `.gdt` file, PBR texture directory, or single image file. |
| `-o, --output <PATH>` | required | Output directory for baked materials, `.iwi` files, and QA contact sheets. |
| `--target <t4\|t5>` | `t5` | Target CoD engine (`t4` emits IWI v6 + T4 techsets; `t5` emits IWI v13 + T5 techsets). |
| `--class <CLASS>` | `lit_opaque` | Material preset: `weapon_hero`, `lit_opaque`, `alpha_cutout`, `alpha_blend`, `reflex_sight`, `emissive_replace`, `emissive_add`, `animated_camo`. |
| `--name <STR>` | inferred | Override output material name (e.g. `mc/af_carbine`). |
| `--techset <STR>` | preset | Override OAT `techniqueSet` name explicitly. |
| `--opengl-normal` | `false` | Flip OpenGL (+Y) normal map green channel to DirectX (-Y). |
| `--max-size <N>` | `2048` | Maximum output texture dimension (power of two). |
| `--atlas` | `false` | Pack eligible non-tiling materials into a gutter-extruded texture atlas. |
| `--no-contact-sheet` | `false` | Disable PNG QA contact-sheet generation. |
| `--two-sided` | `false` | Emit two-sided (`cullFace = none`) material `stateBits`. |

---

### 2.5 `convert-iwi`

Convert standard raster images (`.png`, `.tga`, `.jpg`, `.bmp`, `.tif`) to native **T4 IWI v6** (`IWi\x06`) or **T5 IWI v13** (`IWi\x0D`), or decode an existing `.iwi` back to PNG/TGA/JPG.

```powershell
assetforge.exe convert-iwi -i <INPUT> -o <OUTPUT> [OPTIONS]
```

| Flag | Default | Description |
| --- | --- | --- |
| `-i, --input <PATH>` | required | Input image (`.png`, `.tga`, `.jpg`, `.bmp`, `.tif`, or `.iwi`). |
| `-o, --output <PATH>` | required | Output path (`.iwi`, `.png`, `.tga`, or `.jpg`). |
| `--target <t4\|t5>` | `t5` | Target IWI version (`t4` -> v6 28B header, `t5` -> v13 48B header). |
| `--format <FMT>` | `dxt5` | Pixel encoding for `.iwi` output: `dxt1`, `dxt3`, `dxt5`, `bc5`, `bgra8`. |
| `--normal-map` | `false` | Renormalize tangent-space normal vectors across generated mip levels. |
| `--no-mipmaps` | `false` | Disable mipmap generation and set `IMG_FLAG_NOMIPMAPS`. |
| `--max-size <N>` | none | Optional maximum power-of-two resize cap. |

---

### 2.6 `port-weapon`

Port a complete weapon package (articulated view/world models, XAnims, baked materials, `WEAPONFILE\`, SoundAlias CSV, and `PackBuildSpec` JSON).

```powershell
assetforge.exe port-weapon -i <INPUT> -o <OUTPUT_DIR> --name <WEAPON_NAME> [OPTIONS]
```

| Flag | Default | Description |
| --- | --- | --- |
| `-i, --input <PATH>` | required | Weapon source directory, model file, or `.gdt` file. |
| `-o, --output <PATH>` | required | Output staged weapon package directory. |
| `--target <t4\|t5>` | `t5` | Target CoD engine. |
| `--name <STR>` | required | Output weapon identifier (for example `af_m4_zm`). |
| `--template <TPL>` | `assault_rifle` | WeaponDef template preset (`assault_rifle`, `smg`, `pistol`, `shotgun`, `sniper`, `lmg`, `wonder_weapon`, `melee_right_hand`). |
| `--dual-wield` | `false` | Emit linked dual-wield right-hand and left-hand weapon variants (T5). |
| `--pap` | `false` | Emit Pack-a-Punch upgraded variant (`*_upgraded`). |
| `--no-strip-offcamera` | `false` | Retain off-camera swap geometry on weapon meshes. |

---

### 2.7 `port-enemy`

Port a skinned character or enemy rig (humanoid or quadruped) onto the target T4 or T5 skeleton with FK LBS alignment, `<= 128`-bone collapse, and target bind-pose rebinding.

```powershell
assetforge.exe port-enemy -i <INPUT> -o <OUTPUT_DIR> --name <MODEL_NAME> [OPTIONS]
```

| Flag | Default | Description |
| --- | --- | --- |
| `-i, --input <PATH>` | required | Enemy source model or asset directory. |
| `-o, --output <PATH>` | required | Output staged enemy package directory. |
| `--target <t4\|t5>` | `t5` | Target CoD engine. |
| `--name <STR>` | required | Output character/enemy model name. |
| `--bonemap <PATH>` | preset | Optional custom bonemap JSON file path. |
| `--rig-profile <PROFILE>` | `humanoid` | Rig profile (`humanoid` or `quadruped`). |
| `--decimate-target <N>` | none | Optional decimation vertex target. |

---

### 2.8 `port-audio`

Batch-transcode audio files via `ffmpeg`/`ffprobe` and generate T4 (44-column) or T5 (63-column) SoundAlias CSV entries.

```powershell
assetforge.exe port-audio -i <INPUT> -o <OUTPUT_DIR> [OPTIONS]
```

| Flag | Default | Description |
| --- | --- | --- |
| `-i, --input <PATH>` | required | Input audio file or directory (`.wav`, `.ogg`, `.flac`, `.mp3`). |
| `-o, --output <PATH>` | required | Output directory for converted audio and `soundaliases/*.csv`. |
| `--target <t4\|t5>` | `t5` | Target CoD engine (determines 44-col T4 vs 63-col T5 SoundAlias CSV). |
| `--format <wav\|ogg>` | `wav` | Output format (`wav` = 16-bit PCM for T4/T5 stock, `ogg` = OGG Vorbis for LinkerMod-SE). |
| `--lufs <F32>` | none | Optional EBU R128 integrated loudness target in LUFS (for example `-16.0`). |
| `--sample-rate <HZ>` | `44100`/`48000` | Target sample rate in Hz (defaults to `44100` for WAV, `48000` for OGG). |
| `--stereo` | `false` | Preserve stereo channels (2D UI/music) instead of downmixing 3D SFX to mono. |
| `--trim-silence` | `false` | Trim leading and trailing silence. |
| `--looping` | `false` | Mark emitted SoundAlias entries as looping. |
| `--prefix <STR>` | none | Optional SoundAlias name prefix. |
| `--bus <STR>` | none | Optional SoundAlias bus name. |

---

### 2.9 `build-pack`

Stage an OAT project from a `PackBuildSpec` JSON, run the pool-budget gate, invoke OAT `Linker.exe`, apply automatic T4/T5 binary post-patches (including T5 two-zone weapon splitting when both custom XModels and Weapons are present), build the `.iwd` archive and `lmse.json`, and run `Unlinker.exe` + `af_zone_verify.exe` verification.

```powershell
assetforge.exe build-pack --spec <PACK_SPEC.json> --out-dir <OUT_DIR> [OPTIONS]
```

| Flag | Default | Description |
| --- | --- | --- |
| `-s, --spec <PATH>` | required | Path to `PackBuildSpec` JSON file. |
| `-o, --out-dir <PATH>` | required | Output directory for staged OAT project, compiled `.ff`, `.iwd`, and `lmse.json`. |
| `--load-zone <PATH>` | none | Dependency FastFile passed to OAT `Linker.exe -l <zone>`. Repeatable. |
| `--search-path <PATH>` | none | Extra asset search directory passed to OAT `Linker.exe`. Repeatable. |
| `--linker <PATH>` | auto | Explicit path to OAT `Linker.exe`. |
| `--unlinker <PATH>` | auto | Explicit path to OAT `Unlinker.exe`. |
| `--zone-verify <PATH>` | auto | Explicit path to `af_zone_verify.exe`. |
| `--iwd-out <PATH>` | auto | Override output path for the packaged `.iwd` archive. |
| `--lmse-manifest <PATH>` | auto | Override output path for `lmse.json`. |
| `--skip-link` | `false` | Stage project files, `.iwd`, and `lmse.json` without running OAT `Linker.exe`. |
| `--skip-patch` | `false` | Skip automatic T4/T5 `GfxImage` and T5 `highMipBounds` binary post-patches. |
| `--skip-verify` | `false` | Skip post-build `Unlinker.exe` and `af_zone_verify.exe` checks. |
| `--allow-budget-overflow` | `false` | Allow build to proceed even if pool-budget audit reports an overflow. |

---

### 2.10 `verify-pack`

Verify a compiled T4 or T5 FastFile (`.ff`) and optional `.iwd` archive via FastFile header checks, OAT `Unlinker.exe --skip-obj`, and native x64 C++23 `af_zone_verify.exe`.

```powershell
assetforge.exe verify-pack --ff <ZONE.ff> [OPTIONS]
```

| Flag | Default | Description |
| --- | --- | --- |
| `--ff <PATH>` | required | Path to the compiled T4 or T5 FastFile (`.ff`). |
| `--iwd <PATH>` | none | Optional companion `.iwd` archive to validate external `images/*.iwi` files. |
| `--images-dir <PATH>` | none | Optional loose images directory passed to `af_zone_verify.exe`. |
| `--load-zone <PATH>` | none | Dependency FastFile passed to `Unlinker.exe -l`. Repeatable. |
| `--unlinker <PATH>` | auto | Explicit path to OAT `Unlinker.exe`. |
| `--zone-verify <PATH>` | auto | Explicit path to `af_zone_verify.exe`. |
| `--scratch-dir <PATH>` | temp | Scratch directory for temporary `Unlinker.exe` output. |
| `--skip-unlinker` | `false` | Skip running OAT `Unlinker.exe` even if discovered. |
| `--skip-zone-verify` | `false` | Skip running `af_zone_verify.exe` even if discovered. |

---

### 2.11 `audit-budget`

Audit mod asset counts (from CLI counts, a `PackBuildSpec`/manifest JSON, or a compiled `.ff`) against T4 Stock, T5 Stock, or T5 LinkerMod-SE pool ceilings and worst-case stock map footprints.

```powershell
assetforge.exe audit-budget [OPTIONS]
```

| Flag | Default | Description |
| --- | --- | --- |
| `--target <t4\|t5>` | `t5` | Target CoD engine. |
| `--profile <PROFILE>` | `t5_stock` | Pool profile: `t4_stock` (`t4-stock`), `t5_stock` (`t5-stock`), `t5_linkermod_se` (`t5-linkermod-se`, `t5-linker-mod-se`). |
| `--stock-map <NAME>` | worst-case | Optional stock map baseline (e.g. `zombie_cosmodrome`, `Ascension`, `zombie_coast`, `nazi_zombie_factory`). |
| `--manifest <PATH>` | none | Optional `PackBuildSpec` or pack manifest JSON path. |
| `--ff <PATH>` | none | Optional compiled FastFile path to inspect for asset counts. |
| `--weapons <N>` | `0` | Explicit mod weapon count to add. |
| `--materials <N>` | `0` | Explicit mod material count to add. |
| `--images <N>` | `0` | Explicit mod image count to add. |
| `--xmodels <N>` | `0` | Explicit mod xmodel count to add. |
| `--xanims <N>` | `0` | Explicit mod xanim count to add. |
| `--max-bones <N>` | `0` | Peak bone count across mod xmodels (hard ceiling: `128`). |
| `--zone-verify <PATH>` | auto | Explicit path to `af_zone_verify.exe` when inspecting `--ff`. |

---

### 2.12 `bench`

Run built-in micro-benchmarks across CoD-AssetForge subsystems (`lz4`, `iwi`, `rig`, `xanim`, `cache`, `packer`).

```powershell
assetforge.exe [--json] bench [--suite <SUITE>] [--iterations <N>]
```

| Flag | Default | Description |
| --- | --- | --- |
| `--suite <SUITE>` | `all` | Suite to run: `all`, `lz4`, `iwi`, `rig`, `xanim`, `cache`, `packer`. |
| `--iterations <N>` | `3` | Number of measured iterations per benchmark. |

---

### 2.13 `doctor`

Report resolved external tool paths, discovery sources, and pipeline readiness (`ready_for_oat_pack`, `ready_for_full_pipeline`).

```powershell
assetforge.exe [--json] doctor [OPTIONS]
```

| Flag | Default | Description |
| --- | --- | --- |
| `--oat-root <PATH>` | auto | Override OAT binary directory. |
| `--oat-src-root <PATH>` | auto | Override OAT source checkout directory. |
| `--linker <PATH>` | auto | Override `Linker.exe` path. |
| `--unlinker <PATH>` | auto | Override `Unlinker.exe` path. |
| `--blender <PATH>` | auto | Override `blender.exe` path. |
| `--ffmpeg <PATH>` | auto | Override `ffmpeg.exe` path. |
| `--ffprobe <PATH>` | auto | Override `ffprobe.exe` path. |
| `--zone-verify <PATH>` | auto | Override `af_zone_verify.exe` path. |

---

### 2.14 `build-loose`

Build a zero-FastFile LinkerMod-SE v2.1.1 loose mod pack from a `LoosePackSpec` JSON file (`0` FastFiles created; no OAT `Linker.exe` invocation required). Processes static textures (with optional normal/specular/roughness derivation and PNG/DDS encoding), animated flipbooks, weapon profile overrides, 48 kHz Ogg Vorbis sound overrides, sample-locked music stem groups, and validated SFNT fonts, then writes `lmse.json`, `se_*.json` manifests, `loose_build_receipt.json`, and GSC/GSC++ bootstrap scripts.

```powershell
assetforge.exe [--json] build-loose --spec <LOOSE_SPEC.json> --out-dir <DIR>
```

| Flag | Default | Description |
| --- | --- | --- |
| `-s, --spec <PATH>` | required | Path to a `LoosePackSpec` JSON file describing textures, animated images, weapon profiles, sound overrides, music groups, and fonts. |
| `-o, --out-dir <DIR>` | required | Output mod directory where loose assets, `lmse.json`, `se_*.json` manifests, and bootstrap scripts are written. |

**Exit Codes:** `0` when `ok == true`; `1` on spec validation failure, missing source assets, or audit/encoding errors.

**JSON Output Schema (`--json`):**

```json
{
  "ok": true,
  "outDir": "out/my_loose_mod",
  "modName": "my_loose_mod",
  "lmseManifestPath": "out/my_loose_mod/lmse.json",
  "texturesCount": 2,
  "weaponProfilesCount": 1,
  "soundOverridesCount": 2,
  "flipbooksCount": 1,
  "musicGroupsCount": 1,
  "fontsCount": 1,
  "fastFilesCreated": 0,
  "generatedFiles": [
    "lmse.json",
    "se_textures.json",
    "se_weapon_profiles.json",
    "se_sound_overrides.json",
    "se_fonts.json",
    "scripts/my_loose_mod_bootstrap.gsc"
  ],
  "gscBootstrapSnippet": "SE_LoadImage(\"mc_weapon_camo\", \"textures/camo_c.png\");\n...",
  "gscppBootstrapSnippet": "se::load_image(\"mc_weapon_camo\", \"textures/camo_c.png\");\n...",
  "imageAudits": [],
  "warnings": []
}
```

---

### 2.15 `build-music-stems`

Master 2 to 8 sample-aligned Ogg Vorbis adaptive music stems for LinkerMod-SE v2.1.1 (`SE_AudioMusicCreateGroup`). Aligns all stems to an exact shared frame count (`pad` or `trim`), applies optional EBU R128 loudness normalization and a `-1.0 dBTP` soft true-peak limiter, applies click-free seamless loop crossfades, encodes 48 kHz `.ogg` files via FFmpeg, verifies `0`-sample drift directly from `OggS` page `granulepos` headers, and writes `music_group.json` with ready-to-paste GSC/GSC++ snippets.

```powershell
assetforge.exe [--json] build-music-stems `
  --group-id <ID> `
  --stem <NAME=PATH[:GAIN_DB]> `
  --stem <NAME=PATH[:GAIN_DB]> `
  --out-dir <DIR> [OPTIONS]
```

| Flag | Default | Description |
| --- | --- | --- |
| `--group-id <ID>` | required | Music group identifier used in `SE_AudioMusicCreateGroup`. |
| `--stem <NAME=PATH>` | required (2..=8) | Stem specification as `NAME=PATH` or `NAME=PATH:GAIN_DB` (repeatable; 2 to 8 stems required). |
| `-o, --out-dir <DIR>` | required | Output directory for aligned `.ogg` stems and `music_group.json`. |
| `--rel-prefix <STR>` | `audio/music` | Relative mod audio prefix embedded in `music_group.json` and generated GSC/GSC++ snippets. |
| `--sample-rate <HZ>` | `48000` | Output sample rate in Hz. |
| `--loop-fade-ms <MS>` | `30` | Seamless loop crossfade duration in milliseconds. |
| `--lufs <F32>` | `-16.0` | Integrated loudness normalization target in LUFS (mutually exclusive with `--no-lufs`). |
| `--no-lufs` | `false` | Disable integrated LUFS loudness normalization. |
| `--true-peak <F32>` | `-1.0` | Soft true-peak limiter ceiling in dBTP. |
| `--align <MODE>` | `pad` | Duration alignment when stems differ in length: `pad` (aliases `pad_to_longest`, `pad-to-longest`) or `trim` (aliases `trim_to_shortest`, `trim-to-shortest`). |
| `--quality <F32>` | `6.0` | Ogg Vorbis encoding quality (`-q:a`). |
| `--no-loop` | `false` | Disable seamless loop flag in emitted manifest and snippets. |

**Exit Codes:** `0` when `zeroSampleDrift == true` (`maxDriftSamples == 0`); `1` if drift is detected, fewer than 2 or more than 8 stems are provided, or FFmpeg fails.

**JSON Output Schema (`--json`):**

```json
{
  "groupId": "zm_round_theme",
  "sampleRate": 48000,
  "channels": 2,
  "frameCount": 1440000,
  "durationSec": 30.0,
  "maxDriftSamples": 0,
  "zeroSampleDrift": true,
  "loopFadeMs": 30,
  "loopEnabled": true,
  "targetLufs": -16.0,
  "truePeakLimitDb": -1.0,
  "manifestPath": "out/music_stems/music_group.json",
  "stems": [
    {
      "name": "ambient",
      "file": "out/music_stems/zm_round_theme_ambient.ogg",
      "relPath": "audio/music/zm_round_theme_ambient.ogg",
      "frameCount": 1440000,
      "peakDb": -1.02,
      "lufs": -16.0,
      "bytes": 412864
    }
  ],
  "snippets": {
    "gscCreateGroup": "SE_AudioMusicCreateGroup(\"zm_round_theme\", ...);",
    "gscCrossfadeExample": "SE_AudioMusicSetLayerVolume(\"zm_round_theme\", \"combat\", 1.0, 1.5);",
    "gscppCreateGroup": "se::audio_music_create_group(\"zm_round_theme\", ...);"
  }
}
```

---

### 2.16 `video-to-flipbook`

Convert a video/GIF file (via FFmpeg Lanczos scaling) or a directory of image frames into a power-of-two flipbook spritesheet PNG and sibling `<stem>.flipbook.json` metadata with LinkerMod-SE v2.1.1 `SE_LoadAnimatedImage` and `SE_OverlaySprite` snippets.

```powershell
assetforge.exe [--json] video-to-flipbook --input <PATH> --out <SHEET.png> [OPTIONS]
```

| Flag | Default | Description |
| --- | --- | --- |
| `-i, --input <PATH>` | required | Input video/GIF file (`.mp4`, `.webm`, `.gif`, etc.) or directory of image frames (`.png`, `.jpg`, `.bmp`, `.tga`). |
| `-o, --out <PNG>` | required | Output power-of-two flipbook spritesheet PNG path (alias `--output`). |
| `--meta-json <PATH>` | `<stem>.flipbook.json` | Optional custom metadata JSON output path (defaults to sibling `<stem>.flipbook.json`). |
| `--cols <N>` | `4` | Number of columns in the flipbook grid. |
| `--rows <N>` | `4` | Number of rows in the flipbook grid. |
| `--fps <F32>` | `15.0` | Playback frame rate in frames per second. |
| `--tile-size <PX>` | `256` | Width and height of each square frame tile in pixels. |
| `--loop-mode <MODE>` | `trim` | Loop synthesis mode: `trim`, `pingpong` (aliases `ping_pong`, `ping-pong`), or `crossfade`. |
| `--blend-frames <N>` | `4` | Number of overlap frames blended when `--loop-mode crossfade` is active. |
| `--max-sheet-dim <PX>` | `2048` | Maximum allowed output sheet width/height in pixels. |
| `--target-image <NAME>` | none | Optional `SE_LoadAnimatedImage` target `GfxImage` name. |
| `--overlay-id <ID>` | none | Optional `SE_OverlaySprite` overlay ID. |
| `--rel-path <REL>` | inferred | Optional relative asset path embedded in generated GSC/C++ snippets. |

**Exit Codes:** `0` on success; `1` on invalid grid/sheet dimensions, missing frames, or FFmpeg extraction failure.

**JSON Output Schema (`--json`):**

```json
{
  "sheetPath": "out/portal_sheet.png",
  "metaJsonPath": "out/portal_sheet.flipbook.json",
  "relSheetPath": "textures/portal_sheet.png",
  "cols": 4,
  "rows": 4,
  "fps": 15.0,
  "frameCount": 16,
  "tileWidth": 256,
  "tileHeight": 256,
  "sheetWidth": 1024,
  "sheetHeight": 1024,
  "loopMode": "ping_pong",
  "loopSeamRms": 0.014,
  "sourceFramesExtracted": 48,
  "snippets": {
    "gscAnimatedImage": "SE_LoadAnimatedImage(\"af_portal_screen\", \"textures/portal_sheet.png\", 4, 4, 15.0);",
    "gscOverlaySprite": "SE_OverlaySprite(\"af_portal_hud\", \"textures/portal_sheet.png\", 4, 4, 15.0);",
    "cppAnimatedImage": "se::load_animated_image(\"af_portal_screen\", \"textures/portal_sheet.png\", 4, 4, 15.0f);"
  }
}
```

---

### 2.17 `audit-images`

Audit single files or recursive directories of images (`.png`, `.tga`, `.jpg`, `.bmp`, `.tif`, `.dds`, `.iwi`) and SFNT fonts (`.ttf`, `.otf`) for AI-generation defects, alpha/matte issues, wrap-edge tiling seams, dimensions, and font integrity.

```powershell
assetforge.exe [--json] audit-images --input <PATH> [OPTIONS]
```

| Flag | Default | Description |
| --- | --- | --- |
| `-i, --input <PATH>` | required | Single image/font file or directory to audit recursively. |
| `--mode <MODE>` | `auto` | Classification mode: `auto` (infers icon/tileable from filename + validates fonts), `icon`, `tileable`, `texture`, or `font`. |
| `--expect-alpha` | mode default | Require true RGBA alpha transparency and run icon halo/fake-checkerboard checks (conflicts with `--no-expect-alpha`). |
| `--no-expect-alpha` | `false` | Explicitly disable alpha transparency requirement. |
| `--check-seamless` | mode default | Force wrap-edge seamlessness check (conflicts with `--no-check-seamless`). |
| `--no-check-seamless` | `false` | Explicitly disable wrap-edge seamlessness check. |
| `--max-seam-rms <F64>` | `0.12` | Maximum allowed normalized border seam RMS for tileable textures. |
| `--min-pixel-std <F64>` | `1.5` | Minimum RGB pixel standard deviation required to avoid blank/solid flagging. |
| `--expected-width <PX>` | none | Optional exact expected image width in pixels. |
| `--expected-height <PX>` | none | Optional exact expected image height in pixels. |
| `--expected-aspect <F64>` | none | Optional expected aspect ratio (`width / height`). |
| `--require-pow2` | `false` | Require both width and height to be powers of two. |

**Exit Codes:** `0` when `passed == true` (`failed_count == 0`); `1` if one or more images or fonts fail validation or cannot be decoded.

**JSON Output Schema (`--json`):**

```json
{
  "passed": true,
  "total_files": 2,
  "passed_count": 2,
  "failed_count": 0,
  "warning_count": 0,
  "images": [
    {
      "path": "assets/ui/perk_icon.png",
      "width": 256,
      "height": 256,
      "is_pow2": true,
      "has_alpha_channel": true,
      "transparent_ratio": 0.42,
      "white_halo_ratio": 0.002,
      "fake_checkerboard_score": 0.0,
      "pixel_std": 58.4,
      "horizontal_seam_rms": 0.09,
      "vertical_seam_rms": 0.11,
      "edge_seam_rms": 0.10,
      "seam_ratio": 1.08,
      "passed": true,
      "issues": []
    }
  ],
  "fonts": [
    {
      "path": "assets/fonts/hud_display.ttf",
      "sfnt_flavor": "truetype",
      "num_tables": 14,
      "num_glyphs": 624,
      "units_per_em": 2048,
      "has_unicode_cmap": true,
      "passed": true,
      "issues": []
    }
  ]
}
```

---

### 2.18 `audit-asset-pack`

Recursively scan an extracted Cold War, BO3, or custom asset pack directory in parallel using Rayon, group related meshes, animations, textures, and GDT files into logical assets, and classify each asset as `READY`, `PARTIAL_REPAIRABLE`, or `INCOMPLETE_BLOCKED` with missing files, auto-repair recommendations, and blocking reasons.

```powershell
assetforge.exe [--json] audit-asset-pack --input <DIR> [OPTIONS]
```

| Flag | Default | Description |
| --- | --- | --- |
| `-i, --input <DIR>` | required | Root asset pack directory to recursively inspect and triage. |
| `--kind <KIND>` | `auto` | Asset kind classification filter: `auto`, `weapon`, `character`, or `prop`. |
| `--max-bones <N>` | `128` | Maximum skeleton bone count threshold before flagging bone collapse. |
| `--out-json <PATH>` | none | Optional path to also write the full JSON readiness report to disk. |

**Exit Codes:** `0` when the directory scan completes (check `readyCount`, `partialRepairableCount`, and `incompleteBlockedCount` in the output); `1` if the input directory does not exist or cannot be read.

**JSON Output Schema (`--json`):**

```json
{
  "rootDir": "packs/weapon_pack",
  "scannedFiles": 42,
  "totalAssets": 3,
  "readyCount": 1,
  "partialRepairableCount": 1,
  "incompleteBlockedCount": 1,
  "assets": [
    {
      "name": "carbine_t9",
      "relDir": "carbine_t9",
      "kind": "weapon",
      "status": "PARTIAL_REPAIRABLE",
      "meshCount": 2,
      "corruptMeshCount": 0,
      "animCount": 14,
      "corruptAnimCount": 0,
      "textureCount": 6,
      "gdtCount": 1,
      "maxBoneCount": 148,
      "hasDiffuse": true,
      "hasNormal": true,
      "hasSpecRough": false,
      "hasIdleAnim": true,
      "hasFireAnim": true,
      "hasReloadAnim": true,
      "missingFiles": ["specular_or_roughness_map"],
      "autoRepairActions": [
        "Collapse skeleton from 148 bones to <= 128 via af-rig",
        "Derive specular/roughness map from diffuse"
      ],
      "blockingReasons": []
    }
  ]
}
```

---

## 3. `af_zone_verify.exe` Reference (Native x64 C++23 Verifier)

`af_zone_verify.exe` deserializes T4 (`IWffu100` v387) and T5 (`IWffu100` v473) FastFiles in memory using OpenAssetTools `ZoneLoading` wrapped in zlib pre-validation and Win32 SEH crash guards, and writes pure JSON to `stdout`.

### Usage & Flags

```powershell
af_zone_verify.exe <zone.ff> [--json] [--iwd <path.iwd>] [--images-dir <dir>] [--strict]
```

| Flag | Repeatable | Description |
| --- | --- | --- |
| `<zone.ff>` | no (required) | Path to the T4 or T5 FastFile to verify. |
| `--json` | no | Emit JSON report to `stdout` (enabled by default). |
| `--iwd <PATH>` | yes | Companion `.iwd` archive(s) searched for `images/<name>.iwi` header verification. |
| `--images-dir <DIR>` | yes | Loose image directory (or parent containing `images/`) searched for `<name>.iwi`. |
| `--strict` | no | Enforce strict validation rules on optional/warning conditions. |
| `-h`, `--help` | no | Print usage summary and exit `0`. |

### JSON Output Schema

```json
{
  "ok": true,
  "game": "T5",
  "zone_name": "af_my_mod",
  "ff_path": "out/af_my_mod.ff",
  "asset_counts": {
    "total_including_refs": 18,
    "total_non_ref": 7,
    "xmodels": 1,
    "xanims": 1,
    "images": 3,
    "materials": 2,
    "weapons": 0,
    "sounds": 0,
    "sound_patches": 0,
    "rawfiles": 0
  },
  "errors": [],
  "warnings": [],
  "xmodels": [
    {
      "name": "vm_af_carbine",
      "num_bones": 42,
      "num_surfs": 3,
      "num_lods": 1,
      "total_verts": 6420,
      "total_tris": 9840,
      "radius": 18.4,
      "mins": [-4.2, -2.1, -3.5],
      "maxs": [22.1, 2.1, 6.4],
      "has_surfs": true,
      "has_material_handles": true,
      "bounds_finite": true,
      "has_highmip_bounds": true
    }
  ],
  "images": [
    {
      "name": "af_carbine_c",
      "map_type": 3,
      "semantic": 2,
      "category": 3,
      "delay_load_pixels": false,
      "width": 1024,
      "height": 1024,
      "depth": 1,
      "has_load_def": true,
      "load_def_format": 894720068,
      "load_def_resource_size": 0,
      "iwi": {
        "found": true,
        "valid": true,
        "source": "out/iw_af_my_mod.iwd::images/af_carbine_c.iwi",
        "version": 13,
        "format": 13,
        "width": 1024,
        "height": 1024,
        "depth": 1,
        "picmip0_size": 1398144,
        "file_size": 1398144
      }
    }
  ],
  "xanims": [
    {
      "name": "vm_af_carbine_idle",
      "bone_count": 42,
      "num_frames": 30,
      "framerate": 30,
      "loop": true,
      "delta": false,
      "notify_count": 0,
      "has_names": true
    }
  ],
  "materials": [
    {
      "name": "mc/af_carbine_receiver",
      "techset": "mc_l_sm_r0c0n0s0_wpn_clrdtl_hero",
      "texture_count": 5,
      "valid_textures": 5
    }
  ],
  "weapons": [],
  "sounds": [],
  "rawfiles": []
}
```

### Key Diagnostic Error Codes

- **Container & Pre-Validation:** `FASTFILE_OPEN_FAILED`, `INVALID_FASTFILE_HEADER`, `CORRUPT_ZLIB_STREAM`, `INVALID_XFILE_HEADER`, `ZONE_LOAD_FAILED`, `ZONE_LOAD_SEH_CRASH`.
- **XModel Checks:** `XMODEL_TOO_MANY_BONES` (`> 128`), `T5_XMODEL_NULL_HIGHMIP_BOUNDS` (missing `highMipBounds` post-patch), `XMODEL_NONFINITE_BOUNDS`.
- **GfxImage & External IWI Checks:** `GFXIMAGE_ZERO_METADATA`, `IWI_MISSING`, `IWI_BAD_MAGIC`, `IWI_WRONG_VERSION` (expected `6` for T4 or `13` for T5), `IWI_DIMENSION_MISMATCH`, `IWI_PICMIP0_SIZE_MISMATCH`.
- **Exit Code:** `0` when `ok == true` (`errors` is empty), `1` otherwise.
