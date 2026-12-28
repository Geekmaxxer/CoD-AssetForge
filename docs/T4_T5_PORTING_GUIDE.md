# Call of Duty T4 (WaW) & T5 (BO1) Practical Porting Guide

This guide covers proven, production-tested workflows for porting modern firearms, viewmodel animations, high-bone enemies, PBR textures, animated camos, and audio into **Call of Duty: World at War (T4)** and **Call of Duty: Black Ops (T5)** using CoD-AssetForge v1.0.0.

---

## 1. Porting Modern Firearms (T5 & T4)

### 1.1 Articulated Bones & Off-Camera Swap Stripping

Never flatten a modern weapon rig to a single rigid bone if you want working reloads, bolts, slides, pumps, triggers, or optic swaps. When running `port-model --rig-profile articulated_weapon` (or `port-weapon`), CoD-AssetForge automatically:

- Preserves articulated weapon bones and functional attachment tags (`j_gun`, `j_gun1`, `tag_weapon`, `tag_flash`, `tag_brass`, `tag_clip`, `tag_optic`, `tag_muzzle`, `tag_bolt_animate`, `tag_slide_animate`, `tag_pump_animate`, `tag_trigger_animate`, `tag_charging_handle_animate`, `tag_drum_animate`).
- Preserves hideable iron-sight tags (`tag_sights_on`, `tag_front_sight_on`, `tag_rear_sight_on`) so optics can hide them via `hideTags`.
- Strips BO3/Cold War off-camera swap geometry (`tag_clip1`, `tag_bullets1`, `tag_ammo_01_animate`..`06`, `tag_sights_off`, `tag_barrel_ext`, `tag_mag_ext`, etc.) by default to stay comfortably below the 128-bone limit (weapon hard prep budget: `<= 125` bones). Pass `--no-strip-offcamera` if your custom animations intentionally use secondary mag swap bones.

```powershell
assetforge.exe port-model `
  --input .\raw\cw_carbine\viewmodel.xmodel_bin `
  --output .\staged\model_export\vm_af_carbine.glb `
  --target t5 `
  --rig-profile articulated_weapon `
  --oat-json
```

### 1.2 Analytical Wrist-Locked BO1 `viewhands_usmc` IK

Modern CoD viewmodel animations (such as T7/T8/T9 `.xanim_bin` or `.seanim`) use different arm lengths, shoulder offsets, and bone axis parity than retail BO1 `viewhands_usmc`. Naively copying rotations causes floating wrists, inverted thumbs, or open sleeve cuffs clipping into the camera.

CoD-AssetForge's analytical 2-bone IK solver (`--viewmodel-ik`) enforces verified BO1 `viewhands_usmc` geometry:

- `BO1_TORSO_REST = (-4.6318, 0.0, -1.3770)` inches
- `BO1_UPPER_ARM_LEN = 12.0939` in, `BO1_FORE_ARM_LEN = 11.5711` in
- Behind-camera shoulder anchors matching retail `viewmodel_commando_idle`:
  - Left shoulder: `(-4.0, 8.4, -2.5)` (`X <= -3.0` clamp)
  - Right shoulder: `(-11.0, -7.2, -5.2)` (`X <= -5.5` clamp)
- Downward-outward elbow pole vectors: Left `(0.15, 0.55, -0.82)`, Right `(0.15, -0.55, -0.82)`
- Local-X 180-degree rotation parity (`RX180 = diag(1, -1, -1)`) applied to shoulders, elbows, wrists, wristtwist, and thumbs (leaving index/middle/ring/pinky fingers unflipped).

```powershell
# Compile T5 Version-19 binary xanim with BO1 viewhands IK
assetforge.exe port-anim `
  --input .\raw\cw_carbine\anims\reload.seanim `
  --output .\staged\xanim\vm_af_carbine_reload `
  --target t5 `
  --viewmodel-ik `
  --viewmodel-mode standard `
  --format compiled

# Compile T4 Version-17 xanim_export
assetforge.exe port-anim `
  --input .\raw\cw_carbine\anims\idle.seanim `
  --output .\staged\xanim_export\vm_af_carbine_idle.xanim_export `
  --target t4 `
  --format xanim_export `
  --looped
```

Supported `--viewmodel-mode` options: `standard`, `ads`, `dw_right` (dual-wield right), and `dw_left` (dual-wield left).

### 1.3 WeaponDef Conventions: T5 vs T4, Dual-Wield, PaP & Right-Hand Melee

Use `port-weapon` to emit valid `WEAPONFILE\` definitions:

- **Ammo Count Semantics:**
  - **T5 (BO1):** `maxAmmo` and `startAmmo` are **magazine counts** (`totalReserve = clipSize * maxAmmo`).
  - **T4 (WaW):** `maxAmmo` and `startAmmo` are **raw reserve round counts**.
- **T4 `playerAnimType` Validation:** OAT T4 `Linker.exe` accepts only the 19 retail WaW values (`none`, `other`, `pistol`, `smg`, `autorifle`, `mg`, `sniper`, `rocketlauncher`, `explosive`, `grenade`, `turret`, `c4`, `m203`, `hold`, `briefcase`, `gas`, `revivee`, `reviver`, `radio`). T5 strings such as `rifle`, `shotgun`, or `dualwield` are rejected in T4; CoD-AssetForge automatically maps T4 rifles to `autorifle` and shotguns to `other`.
- **Hide-Tags Limit:** Enforce `<= 8` `hideTags` on T4 and `<= 32` on T5.
- **Dual-Wield RH/LH (`--dual-wield`, T5):** Generates a right-hand weapon (`dualWield = 1`, `DualWieldWeapon = <lh_name>`, `aimDownSight = 0`) paired with a left-hand companion weapon referencing `*AnimLeft` slots.
- **Pack-a-Punch (`--pap`):** Generates a `*_upgraded` variant with scaled damage (`2.0x`), clip & ammo (`1.5x`), fire/reload times (`0.85x`), and PaP audio/muzzleflash overrides.
- **Right-Hand Holdable Melee (`--template melee_right_hand`, T5):** Retail BO1 mounts `weaponType = melee` on left-hand `tag_knife_attach`. Using `weaponType = bullet` with `aimDownSight = 0`, `unlimitedAmmo = 1`, and short melee range (`maxDamageRange = 105`) makes `cg_weapons` mount the weapon cleanly on right-hand `tag_weapon`.

### 1.4 T5 Two-Zone Weapon Split & Automatic Binary Post-Patches

OAT v0.32.0 `Linker.exe` leaves two critical runtime gaps in compiled FastFiles:
1. Zeroed `GfxImage` metadata (`width/height/semantic/D3DFMT`) on disk in both T4 and T5.
2. `NULL` `XModel.streamInfo.highMipBounds` in T5, which crashes retail `BlackOps.exe` at `r_stream.cpp:2498-2504` on the first rendered frame.

Because `patch_t5_ff_xmodel_highmip_bounds` inserts `numSurfs * 16` bytes inside `XFILE_BLOCK_VIRTUAL`, any `WeaponVariantDef` serialized *after* patched XModels in the same FastFile would have shifted virtual alias offsets. `assetforge.exe build-pack` solves this automatically:

1. **Primary Zone (`<zone>.ff`):** Contains `rawfile`, `material`, `image`, `xanim`, and `xmodel` (strictly last), patched by `patch_t5_ff_gfx_images` and `patch_t5_ff_xmodel_highmip_bounds`.
2. **Companion Weapon Zone (`<zone>_weapons.ff`):** Automatically linked with `-l <zone>.ff` (plus stock load zones), resolving all weapon XModel and XAnim pointers as clean cross-zone aliases.

---

## 2. Porting High-Bone Enemies & Characters (`>128 -> <=128`)

Retail T4 and T5 enforce a hard ceiling of **`<= 128` bones** per XModel and **max 4 skin weight influences per vertex**. Modern characters (T7/T8/T9/MW/Mixamo) routinely ship with `160` to `250+` bones and hunched rest poses.

### Recommended 3-Step Rig Retarget Pipeline

`af-rig` executes these three steps in strict order:

1. **FK LBS Rest-Pose Alignment:** Rotates source spine, shoulder, and limb hierarchies into alignment with the target T4/T5 bind pose via Forward Kinematics Linear Blend Skinning *before* discarding any helper bones, preventing collapsed armpits or crooked postures.
2. **Weight-Preserving Bone Collapse (`>128 -> <=128`):** Walks each excess leaf, twist, pouch, armor, or facial helper bone up its parent chain to the nearest kept bone, accumulating its artist-painted vertex weights and renormalizing top-4 weights per vertex to `1.0`. Zero vertices are left unskinned.
3. **Exact Target Bind-Pose Rebinding (`R_target_bind`):** Writes the target game's exact global bind-pose rotation matrices onto output bones so stock T4/T5 locomotion, melee, and crawler animations play without twisted wrists, knees, or ankles.

### Built-In Bonemap Presets

| Preset ID | Source -> Target | Target Bones | Use Case |
| --- | --- | --- | --- |
| `t9_to_t5_humanoid` | Cold War / BO3 -> BO1 | `74` | Standard bipedal zombies & soldiers |
| `t9_to_t5_quadruped` | Cold War / BO3 -> BO1 | `58` | Hellhounds, plaguehounds & quadruped bosses |
| `t9_to_t5_viewmodel` | Cold War / BO3 -> BO1 | `62` | First-person viewmodels & `viewhands_usmc` |
| `t9_to_t4_humanoid` | Cold War / BO3 -> WaW | `67` | World at War bipedal enemies & characters |
| `mixamo_to_t5` | Mixamo -> BO1 | `65` | Custom Mixamo-rigged characters for T5 |
| `mixamo_to_t4` | Mixamo -> WaW | `61` | Custom Mixamo-rigged characters for T4 |

### Skinned Decimation (Pure-Rust QEM vs Headless Blender 5.x)

High-poly modern characters (`40k` to `120k` triangles) should be decimated for smooth T4/T5 frame rates and LOD chains (`LOD0`..`LOD3`):

- **Pure-Rust QEM (`--decimate-target <VERTS>`):** Fast, dependency-free quadric error simplification preserving skin weights.
- **Headless Blender 5.x Skinned `COLLAPSE` (`--decimate-target <VERTS> --blender-decimate`):** Invokes `presets/blender/blender_decimate_skinned.py` in background mode for UV-seam-aware skinned decimation.

```powershell
# Humanoid enemy with Blender skinned decimation
assetforge.exe port-model `
  --input .\raw\cw_enemy\zombie_heavy.xmodel_bin `
  --output .\staged\model_export\char_af_heavy.glb `
  --target t5 `
  --rig-profile humanoid `
  --bonemap-preset t9_to_t5_humanoid `
  --decimate-target 8500 `
  --blender-decimate `
  --oat-json

# Quadruped enemy
assetforge.exe port-enemy `
  --input .\raw\cw_hound\plaguehound.xmodel_bin `
  --output .\staged\enemies\plaguehound `
  --target t5 `
  --name char_af_hound `
  --rig-profile quadruped
```

---

## 3. PBR-to-Legacy Materials, Native IWI v6/v13, Atlassing & Animated Camos

### 3.1 Metallic-Roughness PBR to T4/T5 Specular/Cosine-Gloss Baking

`af-materials` converts `(albedo, normal, roughness, metallic, ao, emissive, opacity)` inputs into engine-ready legacy maps:

- **Color (`*_c.iwi`):** Multiplies ambient occlusion subtly into albedo, darkens diffuse reflectance proportionally for metals (`albedo * (1 - metallic * k)`), and retains alpha for cutouts or glass.
- **Normal (`*_n.iwi`):** Converts OpenGL (+Y) to DirectX (-Y) green channel when `--opengl-normal` is set, reconstructs tangent-space Z for 2-channel inputs, renormalizes every generated mip level to unit length, and encodes either **BC5/DXN (`0x0E`)** (preferred on T5 for 2-channel precision) or **DXT5nm (`0x0D`, AG swizzle)** (for broad T4/T5 compatibility).
- **Specular + Gloss (`*_s.iwi`):** Blends dielectric F0 (`0.04`) toward albedo by `metallic` in RGB, and maps perceptual roughness into CoD's cosine-power gloss curve packed into the Alpha channel (DXT5).

### 3.2 Native T4 IWI v6 & T5 IWI v13

OAT's bundled `ImageConverter.exe` does not support `--t4`. CoD-AssetForge implements native pure-Rust encoding and decoding for both versions with smallest-to-largest mipmap layout:

- **T4 (WaW) IWI v6:** Magic `IWi\x06`, 28-byte header, 4 `fileSizeForPicmip` slots.
- **T5 (BO1) IWI v13:** Magic `IWi\x0D`, 48-byte header (`gamma = 0.0`), 8 `fileSizeForPicmip` slots.

```powershell
# Convert a normal map PNG directly to T4 IWI v6 (DXT5)
assetforge.exe convert-iwi -i .\tex\metal_n.png -o .\images\af_metal_n.iwi --target t4 --format dxt5 --normal-map

# Convert a normal map PNG directly to T5 IWI v13 (BC5/DXN)
assetforge.exe convert-iwi -i .\tex\metal_n.png -o .\images\af_metal_n.iwi --target t5 --format bc5 --normal-map
```

### 3.3 Supported Techset Classes

| `--class` Value | T5 TechniqueSet | T4 TechniqueSet | Best For |
| --- | --- | --- | --- |
| `weapon_hero` | `mc_l_sm_r0c0n0s0_wpn_clrdtl_hero` | `mc_l_sm_r0c0n0s0` | Weapon Surface 0 (Pack-a-Punch camo-ready) |
| `lit_opaque` | `mc_l_sm_r0c0n0s0` | `mc_l_sm_r0c0n0s0` | Standard opaque weapons, props, enemies |
| `alpha_cutout` | `mc_l_sm_t0c0n0s0` | `mc_l_sm_t0c0n0s0` | Hard-edge grates, straps, foliage (`ge128` / `lt128`) |
| `alpha_blend` | `mc_l_sm_b0c0n0s0` | `mc_l_sm_b0c0n0s0` | Translucent glass, lenses, vials |
| `reflex_sight` | `mc_reflexsight` | `mc_unlit_add` | Parallax red-dot / holographic optic reticles |
| `emissive_replace` | `mc_unlit_replace` | `mc_unlit_replace` | Self-lit screens, Wonder Weapon energy cores |
| `emissive_add` | `mc_unlit_add` | `mc_unlit_add` | Additive glow, tritium sights, wall-buy chalk |
| `animated_camo` | `mc_l_sm_r0c0n0s0_wpn_clrdtl_hero` | `mc_l_sm_r0c0n0s0` | Multi-frame scrolling/animated PaP camos |

### 3.4 UV-Aware Texture Atlassing, Tiling Protection & Material Deduplication

Combining small non-tiling weapon or prop surfaces into a shared atlas dramatically lowers `material` and `image` pool usage:

- Pass `--atlas` to `bake-material` to pack eligible materials with MaxRects bin-packing and extruded gutter borders (preventing mipmap bleed).
- **Why Tiling UVs Are Protected:** Any mesh surface containing UVs outside `[0, 1]` wraps across texture boundaries at runtime. Packing a tiling surface into an atlas sub-rectangle would cause hardware UV wrap to bleed into neighboring materials. `af-materials` automatically detects tiling surfaces (`is_surface_tiling`) and leaves them un-atlassed while remapping all non-tiling surfaces safely.
- **SHA-256 Material Deduplication:** Identical material descriptors and baked textures are merged automatically across a mesh or pack.

### 3.5 Animated Camos

For animated Pack-a-Punch or custom camos (`--class animated_camo`), CoD-AssetForge generates numbered frame sequences and scrolling UV / detail-map OAT material definitions compatible with T5 Surface 0 (`weapon_hero`) receivers and community animated camo setups.

---

## 4. Audio Transcoding, SoundAlias CSVs & Engine Pool Budgets

### 4.1 Audio Transcoding & SoundAlias CSV Generation

- **T4 & T5 Stock Audio:** 16-bit PCM `.wav` (`44100` or `48000` Hz). **3D spatialized world SFX (gunshots, reloads, zombie vocals) MUST be mono** so distance attenuation and 3D panning work properly in engine; reserve `--stereo` for 2D UI sounds, stingers, and music.
- **LinkerMod-SE OGG Audio (T5):** Pass `--format ogg` to emit compressed `.ogg` streams with companion metadata for LinkerMod-SE runtime audio loading.
- **Loudness Normalization:** Use `--lufs -16.0` (with optional `--trim-silence`) to keep weapon fire and reload mixes balanced against retail BO1/WaW soundbanks.
- **Exact CSV Schemas:** `port-audio` emits the verified **44-column T4** or **63-column T5** SoundAlias CSV header automatically.

```powershell
# T5 weapon SFX (mono 3D WAV, -16 LUFS, 63-col SoundAlias CSV)
assetforge.exe port-audio `
  --input .\raw\cw_carbine\audio `
  --output .\staged\audio_t5 `
  --target t5 `
  --format wav `
  --sample-rate 44100 `
  --lufs -16.0 `
  --trim-silence `
  --prefix wpn_af_carbine

# T4 weapon SFX (mono 3D WAV, 44-col SoundAlias CSV)
assetforge.exe port-audio `
  --input .\raw\cw_carbine\audio `
  --output .\staged\audio_t4 `
  --target t4 `
  --format wav `
  --prefix wpn_af_carbine
```

### 4.2 Pool-Budget Headroom Management & `lmse.json`

Always audit your mod pack against the heaviest stock maps before releasing so players never hit silent pool crashes mid-game:

| Pool | T4 Stock Cap | T5 Stock Cap | T5 LinkerMod-SE Default | Worst-Case Stock T5 Footprint | Free Headroom (LMSE) |
| --- | --- | --- | --- | --- | --- |
| `weapon` | `128` | `128` | **`254` (hard cap)** | `115` (Call of the Dead / Der Riese) | `139` weapons |
| `material` | `2048` | `2800` | `4096` | `2450` (Ascension) | `1646` materials |
| `image` | `4096` | `3200` | `8192` | `2450` (Ascension) | `5742` images |
| `xmodel` | `1024` | `1000` | `4096` | `620` (Ascension) | `3476` xmodels |
| `xanim` | `4096` | `6000` | `8192` | `3500` (Call of the Dead) | `4692` xanims |
| `rawfile` | `1024` | `1024` | `4096` | - | Expanded via `lmse.json` |
| **XModel Bones** | **`128`** | **`128`** | **`128` (hard cap)** | - | Enforced by `af-rig` & `af_zone_verify` |

Run `audit-budget` against Ascension or Call of the Dead before final packaging:

```powershell
assetforge.exe audit-budget `
  --target t5 `
  --profile t5_linkermod_se `
  --stock-map zombie_cosmodrome `
  --manifest .\staged\pack_spec.json
```

When targeting LinkerMod-SE on T5, `build-pack` writes an audited `lmse.json` manifest requesting only valid expanded pools (while keeping `weapon <= 254`), alongside your compiled `<zone>.ff`, optional `<zone>_weapons.ff`, and companion `.iwd` archive.

---

## 5. Zero-FastFile LinkerMod-SE v2.1 Loose-Asset Workflows

If your T5 mod targets LinkerMod-SE v2.1 runtime overrides (textures with derived PBR maps, animated flipbook spritesheets, weapon stat/profile overrides, 48 kHz Ogg Vorbis sound overrides, sample-locked adaptive music stems, and custom SFNT fonts), you can ship complete mods with `0` FastFiles and no `Linker.exe` compile step using `build-loose`, `build-music-stems`, `video-to-flipbook`, `audit-images`, and `audit-asset-pack`.

- See [USER_GUIDE.md](USER_GUIDE.md) for end-to-end loose-asset, adaptive music, flipbook, and triage walkthroughs.
- See [CLI_REFERENCE.md](CLI_REFERENCE.md) for complete flags, exit codes, and `--json` schemas across all 18 `assetforge.exe` subcommands.
