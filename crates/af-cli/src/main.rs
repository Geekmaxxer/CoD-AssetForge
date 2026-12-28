use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use af_audio_weapons::{
    build_music_stems, BudgetStatus, MusicStemInput, MusicStemsOptions, StemAlignMode,
};
use af_core::{
    build_thread_pool, compress_cod_lz4, configure_thread_pool, decompress_cod_lz4, AfAnim,
    AfAnimBoneTrack, AfAnimType, AfAudioFormat, AfBone, AfCache, AfError, AfIwiFlags,
    AfMaterialRef, AfMesh, AfPixelFormat, AfResult, AfSkeleton, AfSurface, AfVertex,
    AssetForgeConfig, BoneWeight, BudgetProfile, CacheKey, Mat3, PoolCounts, Quat, RigProfile,
    TargetGame, ToolOverrides, ToolRegistry, Vec2, Vec3,
};
use af_formats::{write_compiled_xanim, write_glb};
use af_materials::{
    audit_images_path, build_video_flipbook, encode_rgba_to_iwi, FlipbookLoopMode, ImageAuditMode,
    ImageAuditOptions, ImageAuditSeverity, RgbaImageBuf, VideoToFlipbookOptions,
};
use af_packer::{
    audit_asset_pack_pipeline, audit_budget_pipeline, bake_material_pipeline,
    build_and_verify_pack_pipeline, build_iwd_archive, build_loose_pack_pipeline,
    compress_fastfile, convert_iwi_pipeline, decompress_fastfile_payload, inspect_path,
    load_builtin_bonemap, parse_material_class, port_anim_pipeline, port_audio_pipeline,
    port_enemy_pipeline, port_model_pipeline, port_weapon_pipeline, verify_pack_end_to_end,
    AnimOutputFormat, AssetKindFilter, AssetPackAuditOptions, BakeMaterialOptions,
    ConvertIwiOptions, IwdEntry, LoosePackSpec, ModelOutputFormat, PackBuildOptions, PackBuildSpec,
    PortAnimOptions, PortAudioOptions, PortEnemyOptions, PortModelOptions, PortWeaponOptions,
    ReadinessStatus, FASTFILE_MAGIC, T5_FASTFILE_VERSION, XFILE_HEADER_SIZE,
};
use af_rig::{rebind_to_target_bind_pose, AlignOptions, ViewmodelAnimMode};
use clap::{Args, Parser, Subcommand, ValueEnum};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Parser)]
#[command(
    name = "assetforge",
    version,
    about = "CoD-AssetForge: Cross-game asset porting, retargeting, PBR/IWI baking, and FastFile packing for CoD T4 (WaW) and T5 (BO1)"
)]
pub struct Cli {
    /// Emit structured JSON output to stdout.
    #[arg(long, global = true)]
    pub json: bool,

    /// Optional path to an assetforge.toml configuration file.
    #[arg(long, global = true, value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// Override Rayon worker thread count.
    #[arg(long, global = true, value_name = "N")]
    pub threads: Option<usize>,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum TargetArg {
    T4,
    T5,
}

impl From<TargetArg> for TargetGame {
    fn from(value: TargetArg) -> Self {
        match value {
            TargetArg::T4 => Self::T4,
            TargetArg::T5 => Self::T5,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum BudgetProfileArg {
    #[value(name = "t4_stock", alias = "t4-stock")]
    T4Stock,
    #[value(name = "t5_stock", alias = "t5-stock")]
    T5Stock,
    #[value(
        name = "t5_linkermod_se",
        alias = "t5-linkermod-se",
        alias = "t5-linker-mod-se"
    )]
    T5LinkerModSe,
}

impl From<BudgetProfileArg> for BudgetProfile {
    fn from(value: BudgetProfileArg) -> Self {
        match value {
            BudgetProfileArg::T4Stock => Self::T4Stock,
            BudgetProfileArg::T5Stock => Self::T5Stock,
            BudgetProfileArg::T5LinkerModSe => Self::T5LinkerModSe,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum RigProfileArg {
    Humanoid,
    Quadruped,
    Viewmodel,
    #[value(name = "articulated_weapon", alias = "articulated-weapon")]
    ArticulatedWeapon,
    #[value(name = "rigid_prop", alias = "rigid-prop")]
    RigidProp,
}

impl From<RigProfileArg> for RigProfile {
    fn from(value: RigProfileArg) -> Self {
        match value {
            RigProfileArg::Humanoid => Self::Humanoid,
            RigProfileArg::Quadruped => Self::Quadruped,
            RigProfileArg::Viewmodel => Self::Viewmodel,
            RigProfileArg::ArticulatedWeapon => Self::ArticulatedWeapon,
            RigProfileArg::RigidProp => Self::RigidProp,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ModelFormatArg {
    Glb,
    #[value(name = "xmodel_export", alias = "xmodel-export")]
    XModelExport,
    #[value(name = "xmodel_bin", alias = "xmodel-bin")]
    XModelBin,
    Semodel,
    Obj,
}

impl From<ModelFormatArg> for ModelOutputFormat {
    fn from(value: ModelFormatArg) -> Self {
        match value {
            ModelFormatArg::Glb => Self::Glb,
            ModelFormatArg::XModelExport => Self::XModelExport,
            ModelFormatArg::XModelBin => Self::XModelBin,
            ModelFormatArg::Semodel => Self::SeModel,
            ModelFormatArg::Obj => Self::Obj,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum AnimFormatArg {
    #[value(name = "compiled", alias = "xanim")]
    Compiled,
    #[value(name = "xanim_export", alias = "xanim-export")]
    XAnimExport,
    #[value(name = "xanim_bin", alias = "xanim-bin")]
    XAnimBin,
    Seanim,
}

impl From<AnimFormatArg> for AnimOutputFormat {
    fn from(value: AnimFormatArg) -> Self {
        match value {
            AnimFormatArg::Compiled => Self::CompiledXAnim,
            AnimFormatArg::XAnimExport => Self::XAnimExport,
            AnimFormatArg::XAnimBin => Self::XAnimBin,
            AnimFormatArg::Seanim => Self::SeAnim,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ViewmodelModeArg {
    Standard,
    Ads,
    #[value(name = "dw_right", alias = "dw-right")]
    DwRight,
    #[value(name = "dw_left", alias = "dw-left")]
    DwLeft,
}

impl From<ViewmodelModeArg> for ViewmodelAnimMode {
    fn from(value: ViewmodelModeArg) -> Self {
        match value {
            ViewmodelModeArg::Standard => Self::Standard,
            ViewmodelModeArg::Ads => Self::Ads,
            ViewmodelModeArg::DwRight => Self::DwRight,
            ViewmodelModeArg::DwLeft => Self::DwLeft,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum IwiFormatArg {
    Dxt1,
    Dxt3,
    Dxt5,
    Bc5,
    Bgra8,
}

impl From<IwiFormatArg> for AfPixelFormat {
    fn from(value: IwiFormatArg) -> Self {
        match value {
            IwiFormatArg::Dxt1 => Self::Dxt1,
            IwiFormatArg::Dxt3 => Self::Dxt3,
            IwiFormatArg::Dxt5 => Self::Dxt5,
            IwiFormatArg::Bc5 => Self::Bc5,
            IwiFormatArg::Bgra8 => Self::Bgra8,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum AudioFormatArg {
    Wav,
    Ogg,
}

impl From<AudioFormatArg> for AfAudioFormat {
    fn from(value: AudioFormatArg) -> Self {
        match value {
            AudioFormatArg::Wav => Self::Wav16Pcm,
            AudioFormatArg::Ogg => Self::OggVorbis,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum BenchSuiteArg {
    All,
    Lz4,
    Iwi,
    Rig,
    Xanim,
    Cache,
    Packer,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum StemAlignArg {
    #[value(name = "pad", alias = "pad_to_longest", alias = "pad-to-longest")]
    Pad,
    #[value(name = "trim", alias = "trim_to_shortest", alias = "trim-to-shortest")]
    Trim,
}

impl From<StemAlignArg> for StemAlignMode {
    fn from(value: StemAlignArg) -> Self {
        match value {
            StemAlignArg::Pad => Self::PadToLongest,
            StemAlignArg::Trim => Self::TrimToShortest,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum FlipbookLoopModeArg {
    Trim,
    #[value(name = "pingpong", alias = "ping_pong", alias = "ping-pong")]
    PingPong,
    Crossfade,
}

impl FlipbookLoopModeArg {
    fn into_mode(self, blend_frames: u32) -> FlipbookLoopMode {
        match self {
            Self::Trim => FlipbookLoopMode::Trim,
            Self::PingPong => FlipbookLoopMode::PingPong,
            Self::Crossfade => FlipbookLoopMode::Crossfade { blend_frames },
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ImageAuditModeArg {
    Auto,
    Icon,
    Tileable,
    Texture,
    Font,
}

impl From<ImageAuditModeArg> for ImageAuditMode {
    fn from(value: ImageAuditModeArg) -> Self {
        match value {
            ImageAuditModeArg::Auto => Self::Auto,
            ImageAuditModeArg::Icon => Self::Icon,
            ImageAuditModeArg::Tileable => Self::Tileable,
            ImageAuditModeArg::Texture => Self::Texture,
            ImageAuditModeArg::Font => Self::Font,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum AssetKindArg {
    Auto,
    Weapon,
    Character,
    Prop,
}

impl From<AssetKindArg> for AssetKindFilter {
    fn from(value: AssetKindArg) -> Self {
        match value {
            AssetKindArg::Auto => Self::Auto,
            AssetKindArg::Weapon => Self::Weapon,
            AssetKindArg::Character => Self::Character,
            AssetKindArg::Prop => Self::Prop,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Inspect an asset file (.glb, .xmodel_bin, .xmodel_export, .xanim_bin, .iwi, .ff, .iwd, .gdt, .wav, WEAPONFILE).
    Inspect(InspectArgs),
    /// Port and retarget a 3D model to CoD T4 or T5.
    PortModel(PortModelArgs),
    /// Retarget and compile an animation to T4 v17 or T5 v19 XAnim.
    PortAnim(PortAnimArgs),
    /// Bake PBR Metallic-Roughness textures into T4/T5 color, normal, and specular/gloss IWI maps + OAT JSON.
    BakeMaterial(BakeMaterialArgs),
    /// Convert images to or from native T4 IWI v6 and T5 IWI v13 formats.
    ConvertIwi(ConvertIwiArgs),
    /// Port a weapon package (view/world models, XAnims, materials, WeaponDef, SoundAlias, PackBuildSpec).
    PortWeapon(PortWeaponArgs),
    /// Port a skinned character or enemy rig to the target T4/T5 skeleton.
    PortEnemy(PortEnemyArgs),
    /// Batch-convert audio assets and emit T4/T5 SoundAlias CSV entries.
    PortAudio(PortAudioArgs),
    /// Stage an OAT project, enforce pool budgets, link FastFile, apply T4/T5 post-patches, pack IWD and LMSE manifest.
    BuildPack(BuildPackArgs),
    /// Verify a compiled FastFile and optional IWD via header checks, OAT Unlinker, and af_zone_verify.
    VerifyPack(VerifyPackArgs),
    /// Audit asset counts against T4 stock, T5 stock, or T5 LinkerMod-SE pool budgets.
    AuditBudget(AuditBudgetArgs),
    /// Run performance and memory micro-benchmarks across CoD-AssetForge subsystems.
    Bench(BenchArgs),
    /// Check external tool discovery (OAT Linker/Unlinker, Blender, FFmpeg/FFprobe, af_zone_verify).
    Doctor(DoctorArgs),
    /// Build a zero-FastFile LinkerMod-SE v2.1.1 loose mod pack from a LoosePackSpec JSON file.
    BuildLoose(BuildLooseArgs),
    /// Build a zero-sample-drift multi-stem Ogg Vorbis music group for LinkerMod-SE v2.1.1.
    BuildMusicStems(BuildMusicStemsArgs),
    /// Convert a video, GIF, or frame directory into a power-of-two flipbook PNG + metadata JSON.
    VideoToFlipbook(VideoToFlipbookArgs),
    /// Audit images (anti-slop, alpha/halo, seamlessness) and SFNT TrueType/OpenType fonts.
    AuditImages(AuditImagesArgs),
    /// Scan an asset pack directory and classify every logical asset as READY, PARTIAL_REPAIRABLE, or INCOMPLETE_BLOCKED.
    AuditAssetPack(AuditAssetPackArgs),
}

#[derive(Debug, Args)]
pub struct InspectArgs {
    /// Positional asset file path to inspect.
    #[arg(value_name = "PATH", required_unless_present = "input")]
    pub path: Option<PathBuf>,
    /// Asset file path to inspect (alternative flag form).
    #[arg(short, long, value_name = "PATH", conflicts_with = "path")]
    pub input: Option<PathBuf>,
    /// Explicit path to af_zone_verify.exe for deep FastFile inspection.
    #[arg(long, value_name = "PATH")]
    pub zone_verify: Option<PathBuf>,
}

impl InspectArgs {
    fn resolved_path(&self) -> AfResult<&Path> {
        self.path
            .as_deref()
            .or(self.input.as_deref())
            .ok_or_else(|| AfError::invalid_input("inspect requires an input file path"))
    }
}

#[derive(Debug, Args)]
pub struct PortModelArgs {
    /// Input model path (.glb, .gltf, .obj, .fbx, .xmodel_bin, .xmodel_export, .semodel).
    #[arg(short, long, value_name = "PATH")]
    pub input: PathBuf,
    /// Output directory or model path.
    #[arg(short, long, value_name = "PATH")]
    pub output: PathBuf,
    /// Target CoD engine (t4 or t5).
    #[arg(long, value_enum, default_value_t = TargetArg::T5)]
    pub target: TargetArg,
    /// Skeleton retargeting profile.
    #[arg(long, value_enum, default_value_t = RigProfileArg::Humanoid)]
    pub rig_profile: RigProfileArg,
    /// Maximum bone count (hard engine ceiling is 128).
    #[arg(long, default_value_t = 128)]
    pub max_bones: u16,
    /// Optional decimation vertex target.
    #[arg(long)]
    pub decimate_target: Option<u32>,
    /// Use headless Blender COLLAPSE decimation instead of pure-Rust QEM.
    #[arg(long)]
    pub blender_decimate: bool,
    /// Optional custom bonemap JSON path.
    #[arg(long, value_name = "PATH")]
    pub bonemap: Option<PathBuf>,
    /// Optional built-in bonemap preset ID (e.g. t9_to_t5_humanoid, mixamo_to_t5).
    #[arg(long)]
    pub bonemap_preset: Option<String>,
    /// Explicit output model format.
    #[arg(long, value_enum)]
    pub format: Option<ModelFormatArg>,
    /// Keep off-camera swap geometry when preparing articulated weapons.
    #[arg(long)]
    pub no_strip_offcamera: bool,
    /// Collapse bones without overwriting target bind-pose rotations.
    #[arg(long)]
    pub no_rebind: bool,
    /// Emit an OAT xmodel/<name>.json alongside the exported model.
    #[arg(long)]
    pub oat_json: bool,
    /// Optional model asset name override.
    #[arg(long)]
    pub name: Option<String>,
}

#[derive(Debug, Args)]
pub struct PortAnimArgs {
    /// Input animation path (.xanim_bin, .xanim_export, .seanim, compiled xanim, or viewhands pose .json).
    #[arg(short, long, value_name = "PATH")]
    pub input: PathBuf,
    /// Output animation path or directory.
    #[arg(short, long, value_name = "PATH")]
    pub output: PathBuf,
    /// Target CoD engine (t4 or t5).
    #[arg(long, value_enum, default_value_t = TargetArg::T5)]
    pub target: TargetArg,
    /// Optional target reference skeleton model file.
    #[arg(long, value_name = "PATH")]
    pub skeleton: Option<PathBuf>,
    /// Enable analytical wrist-locked viewhands IK solver.
    #[arg(long)]
    pub viewmodel_ik: bool,
    /// Viewmodel retargeting mode (standard, ads, dw_right, dw_left).
    #[arg(long, value_enum, default_value_t = ViewmodelModeArg::Standard)]
    pub viewmodel_mode: ViewmodelModeArg,
    /// Explicit output animation format.
    #[arg(long, value_enum)]
    pub format: Option<AnimFormatArg>,
    /// Optional FPS override.
    #[arg(long)]
    pub fps: Option<f32>,
    /// Mark animation as looped.
    #[arg(long)]
    pub looped: bool,
    /// Optional animation asset name override.
    #[arg(long)]
    pub name: Option<String>,
}

#[derive(Debug, Args)]
pub struct BakeMaterialArgs {
    /// Input material JSON, GDT file, PBR texture directory, or single image file.
    #[arg(short, long, value_name = "PATH")]
    pub input: PathBuf,
    /// Output directory for baked materials, IWI files, and QA contact sheets.
    #[arg(short, long, value_name = "PATH")]
    pub output: PathBuf,
    /// Target CoD engine (t4 or t5).
    #[arg(long, value_enum, default_value_t = TargetArg::T5)]
    pub target: TargetArg,
    /// Material class preset (weapon_hero, lit_opaque, alpha_cutout, alpha_blend, reflex_sight, emissive_replace, emissive_add, animated_camo).
    #[arg(long, default_value = "lit_opaque")]
    pub class: String,
    /// Optional material name override.
    #[arg(long)]
    pub name: Option<String>,
    /// Optional explicit OAT techniqueSet name override.
    #[arg(long)]
    pub techset: Option<String>,
    /// Flip OpenGL (+Y) normal green channel to DirectX (-Y).
    #[arg(long)]
    pub opengl_normal: bool,
    /// Maximum output texture dimension (power of two).
    #[arg(long, default_value_t = 2048)]
    pub max_size: u32,
    /// Pack eligible non-tiling materials into a texture atlas.
    #[arg(long)]
    pub atlas: bool,
    /// Disable QA contact-sheet PNG generation.
    #[arg(long)]
    pub no_contact_sheet: bool,
    /// Emit two-sided (cullFace = none) material stateBits.
    #[arg(long)]
    pub two_sided: bool,
}

#[derive(Debug, Args)]
pub struct ConvertIwiArgs {
    /// Input image path (.png, .tga, .jpg, .bmp, .tif, .iwi).
    #[arg(short, long, value_name = "PATH")]
    pub input: PathBuf,
    /// Output path (.iwi or .png/.tga/.jpg).
    #[arg(short, long, value_name = "PATH")]
    pub output: PathBuf,
    /// Target IWI game version (t4 -> v6, t5 -> v13).
    #[arg(long, value_enum, default_value_t = TargetArg::T5)]
    pub target: TargetArg,
    /// Pixel format for IWI encoding.
    #[arg(long, value_enum, default_value_t = IwiFormatArg::Dxt5)]
    pub format: IwiFormatArg,
    /// Renormalize tangent-space normals across generated mip levels.
    #[arg(long)]
    pub normal_map: bool,
    /// Disable mipmap generation (sets NOMIPMAPS IWI flag).
    #[arg(long)]
    pub no_mipmaps: bool,
    /// Optional maximum power-of-two resize cap.
    #[arg(long)]
    pub max_size: Option<u32>,
}

#[derive(Debug, Args)]
pub struct PortWeaponArgs {
    /// Weapon source directory, model, or GDT file.
    #[arg(short, long, value_name = "PATH")]
    pub input: PathBuf,
    /// Output staged weapon package directory.
    #[arg(short, long, value_name = "PATH")]
    pub output: PathBuf,
    /// Target CoD engine (t4 or t5).
    #[arg(long, value_enum, default_value_t = TargetArg::T5)]
    pub target: TargetArg,
    /// Output weapon identifier (e.g. af_m4_zm).
    #[arg(long)]
    pub name: String,
    /// WeaponDef template preset (assault_rifle, smg, pistol, shotgun, sniper, lmg, wonder_weapon, melee_right_hand).
    #[arg(long, default_value = "assault_rifle")]
    pub template: String,
    /// Emit dual-wield RH/LH variants.
    #[arg(long)]
    pub dual_wield: bool,
    /// Emit Pack-a-Punch upgraded weapon variant.
    #[arg(long)]
    pub pap: bool,
    /// Keep off-camera swap geometry on weapon meshes.
    #[arg(long)]
    pub no_strip_offcamera: bool,
}

#[derive(Debug, Args)]
pub struct PortEnemyArgs {
    /// Enemy source model or directory.
    #[arg(short, long, value_name = "PATH")]
    pub input: PathBuf,
    /// Output staged enemy package directory.
    #[arg(short, long, value_name = "PATH")]
    pub output: PathBuf,
    /// Target CoD engine (t4 or t5).
    #[arg(long, value_enum, default_value_t = TargetArg::T5)]
    pub target: TargetArg,
    /// Output character/enemy model name.
    #[arg(long)]
    pub name: String,
    /// Optional custom bonemap JSON path.
    #[arg(long, value_name = "PATH")]
    pub bonemap: Option<PathBuf>,
    /// Rig profile (humanoid or quadruped).
    #[arg(long, value_enum, default_value_t = RigProfileArg::Humanoid)]
    pub rig_profile: RigProfileArg,
    /// Optional decimation vertex target.
    #[arg(long)]
    pub decimate_target: Option<u32>,
}

#[derive(Debug, Args)]
pub struct PortAudioArgs {
    /// Input audio file or directory.
    #[arg(short, long, value_name = "PATH")]
    pub input: PathBuf,
    /// Output audio and SoundAlias CSV directory.
    #[arg(short, long, value_name = "PATH")]
    pub output: PathBuf,
    /// Target CoD engine (t4 or t5).
    #[arg(long, value_enum, default_value_t = TargetArg::T5)]
    pub target: TargetArg,
    /// Output audio format (wav for T4/T5 stock, ogg for LMSE).
    #[arg(long, value_enum, default_value_t = AudioFormatArg::Wav)]
    pub format: AudioFormatArg,
    /// Optional integrated loudness normalization target in LUFS (e.g. -16.0).
    #[arg(long)]
    pub lufs: Option<f32>,
    /// Target sample rate in Hz (default 44100 for WAV, 48000 for OGG).
    #[arg(long)]
    pub sample_rate: Option<u32>,
    /// Preserve stereo channels instead of downmixing 3D SFX to mono.
    #[arg(long)]
    pub stereo: bool,
    /// Trim leading and trailing silence.
    #[arg(long)]
    pub trim_silence: bool,
    /// Mark SoundAlias entries as looping.
    #[arg(long)]
    pub looping: bool,
    /// Optional SoundAlias name prefix.
    #[arg(long)]
    pub prefix: Option<String>,
    /// Optional SoundAlias bus name.
    #[arg(long)]
    pub bus: Option<String>,
}

#[derive(Debug, Args)]
pub struct BuildPackArgs {
    /// Path to a PackBuildSpec JSON file describing the zone staging, patches, IWD, and LMSE manifest.
    #[arg(short, long, value_name = "PATH")]
    pub spec: PathBuf,
    /// Job and output directory where OAT project files and pack outputs are written.
    #[arg(short, long, value_name = "PATH")]
    pub out_dir: PathBuf,
    /// Stock or dependency FastFiles passed to OAT Linker (`-l <zone>`). Repeatable.
    #[arg(long = "load-zone", value_name = "PATH")]
    pub load_zones: Vec<PathBuf>,
    /// Extra asset search directories passed to OAT Linker. Repeatable.
    #[arg(long = "search-path", value_name = "PATH")]
    pub search_paths: Vec<PathBuf>,
    /// Explicit path to OAT Linker.exe (overrides discovery).
    #[arg(long, value_name = "PATH")]
    pub linker: Option<PathBuf>,
    /// Explicit path to OAT Unlinker.exe (overrides discovery).
    #[arg(long, value_name = "PATH")]
    pub unlinker: Option<PathBuf>,
    /// Explicit path to af_zone_verify.exe (overrides discovery).
    #[arg(long, value_name = "PATH")]
    pub zone_verify: Option<PathBuf>,
    /// Optional output path for the built `.iwd` archive.
    #[arg(long, value_name = "PATH")]
    pub iwd_out: Option<PathBuf>,
    /// Optional output path for `lmse.json`.
    #[arg(long, value_name = "PATH")]
    pub lmse_manifest: Option<PathBuf>,
    /// Stage project files, IWD, and LMSE manifest without invoking OAT Linker.exe.
    #[arg(long)]
    pub skip_link: bool,
    /// Skip FastFile GfxImage and T5 highMipBounds post-link binary patches.
    #[arg(long)]
    pub skip_patch: bool,
    /// Skip post-build Unlinker and af_zone_verify verification.
    #[arg(long)]
    pub skip_verify: bool,
    /// Explicitly allow proceeding even if pool-budget audit reports overflow.
    #[arg(long)]
    pub allow_budget_overflow: bool,
}

#[derive(Debug, Args)]
pub struct VerifyPackArgs {
    /// Path to the compiled T4 or T5 FastFile (`.ff`).
    #[arg(long, value_name = "PATH")]
    pub ff: PathBuf,
    /// Optional companion `.iwd` archive to verify alongside the FastFile.
    #[arg(long, value_name = "PATH")]
    pub iwd: Option<PathBuf>,
    /// Optional loose images directory passed to `af_zone_verify.exe`.
    #[arg(long, value_name = "PATH")]
    pub images_dir: Option<PathBuf>,
    /// Dependency FastFiles passed to `Unlinker.exe -l`. Repeatable.
    #[arg(long = "load-zone", value_name = "PATH")]
    pub load_zones: Vec<PathBuf>,
    /// Explicit path to OAT Unlinker.exe (overrides discovery).
    #[arg(long, value_name = "PATH")]
    pub unlinker: Option<PathBuf>,
    /// Explicit path to af_zone_verify.exe (overrides discovery).
    #[arg(long, value_name = "PATH")]
    pub zone_verify: Option<PathBuf>,
    /// Scratch directory for temporary Unlinker output.
    #[arg(long, value_name = "PATH")]
    pub scratch_dir: Option<PathBuf>,
    /// Skip invoking OAT Unlinker.exe even if discovered.
    #[arg(long)]
    pub skip_unlinker: bool,
    /// Skip invoking native af_zone_verify.exe even if discovered.
    #[arg(long)]
    pub skip_zone_verify: bool,
}

#[derive(Debug, Args)]
pub struct AuditBudgetArgs {
    /// Target CoD engine (t4 or t5).
    #[arg(long, value_enum, default_value_t = TargetArg::T5)]
    pub target: TargetArg,
    /// Pool budget profile to evaluate.
    #[arg(long, value_enum, default_value_t = BudgetProfileArg::T5Stock)]
    pub profile: BudgetProfileArg,
    /// Optional stock map baseline (e.g. zombie_cosmodrome, Ascension).
    #[arg(long)]
    pub stock_map: Option<String>,
    /// Optional pack manifest or PackBuildSpec JSON path.
    #[arg(long, value_name = "PATH")]
    pub manifest: Option<PathBuf>,
    /// Optional compiled FastFile path to inspect.
    #[arg(long, value_name = "PATH")]
    pub ff: Option<PathBuf>,
    /// Explicit mod weapon count to add to audit.
    #[arg(long, default_value_t = 0)]
    pub weapons: u32,
    /// Explicit mod material count to add to audit.
    #[arg(long, default_value_t = 0)]
    pub materials: u32,
    /// Explicit mod image count to add to audit.
    #[arg(long, default_value_t = 0)]
    pub images: u32,
    /// Explicit mod xmodel count to add to audit.
    #[arg(long, default_value_t = 0)]
    pub xmodels: u32,
    /// Explicit mod xanim count to add to audit.
    #[arg(long, default_value_t = 0)]
    pub xanims: u32,
    /// Maximum bone count across mod xmodels (hard ceiling: 128).
    #[arg(long, default_value_t = 0)]
    pub max_bones: usize,
    /// Explicit path to af_zone_verify.exe for FastFile inspection.
    #[arg(long, value_name = "PATH")]
    pub zone_verify: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct BenchArgs {
    /// Benchmark suite to run (all, lz4, iwi, rig, xanim, cache, packer).
    #[arg(long, value_enum, default_value_t = BenchSuiteArg::All)]
    pub suite: BenchSuiteArg,
    /// Number of benchmark iterations.
    #[arg(long, default_value_t = 3)]
    pub iterations: u32,
}

#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// Override OAT binary directory.
    #[arg(long, value_name = "PATH")]
    pub oat_root: Option<PathBuf>,
    /// Override OAT source root directory.
    #[arg(long, value_name = "PATH")]
    pub oat_src_root: Option<PathBuf>,
    /// Override Linker.exe path.
    #[arg(long, value_name = "PATH")]
    pub linker: Option<PathBuf>,
    /// Override Unlinker.exe path.
    #[arg(long, value_name = "PATH")]
    pub unlinker: Option<PathBuf>,
    /// Override blender.exe path.
    #[arg(long, value_name = "PATH")]
    pub blender: Option<PathBuf>,
    /// Override ffmpeg.exe path.
    #[arg(long, value_name = "PATH")]
    pub ffmpeg: Option<PathBuf>,
    /// Override ffprobe.exe path.
    #[arg(long, value_name = "PATH")]
    pub ffprobe: Option<PathBuf>,
    /// Override af_zone_verify.exe path.
    #[arg(long, value_name = "PATH")]
    pub zone_verify: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct BuildLooseArgs {
    /// Path to a JSON LoosePackSpec file describing textures, profiles, sounds, flipbooks, music, and fonts.
    #[arg(short, long, value_name = "PATH")]
    pub spec: PathBuf,
    /// Output mod directory where loose assets, manifests, and bootstrap scripts are written.
    #[arg(short, long, value_name = "DIR")]
    pub out_dir: PathBuf,
}

#[derive(Debug, Args)]
pub struct BuildMusicStemsArgs {
    /// Music group identifier used in SE_AudioMusicCreateGroup.
    #[arg(long, value_name = "ID")]
    pub group_id: String,
    /// Music stem specification as NAME=PATH or NAME=PATH:GAIN_DB (repeatable, 2..=8 stems).
    #[arg(long = "stem", value_name = "NAME=PATH", required = true)]
    pub stems: Vec<String>,
    /// Output directory for aligned .ogg stems and music_group.json.
    #[arg(short, long, value_name = "DIR")]
    pub out_dir: PathBuf,
    /// Relative mod audio prefix used in manifest and generated GSC/GSC++ snippets.
    #[arg(long, default_value = "audio/music")]
    pub rel_prefix: String,
    /// Output sample rate in Hz.
    #[arg(long, default_value_t = 48_000)]
    pub sample_rate: u32,
    /// Seamless loop crossfade duration in milliseconds.
    #[arg(long, default_value_t = 30)]
    pub loop_fade_ms: u32,
    /// Integrated loudness normalization target in LUFS (defaults to -16.0 unless --no-lufs is set).
    #[arg(long, allow_hyphen_values = true, conflicts_with = "no_lufs")]
    pub lufs: Option<f32>,
    /// Disable integrated LUFS loudness normalization.
    #[arg(long)]
    pub no_lufs: bool,
    /// Soft true-peak limiter ceiling in dBTP.
    #[arg(long, default_value_t = -1.0, allow_hyphen_values = true)]
    pub true_peak: f32,
    /// Duration alignment strategy when stem lengths differ (pad or trim).
    #[arg(long, value_enum, default_value_t = StemAlignArg::Pad)]
    pub align: StemAlignArg,
    /// Ogg Vorbis encoding quality (-q:a).
    #[arg(long, default_value_t = 6.0)]
    pub quality: f32,
    /// Disable seamless loop flag in generated manifest and snippets.
    #[arg(long)]
    pub no_loop: bool,
}

#[derive(Debug, Args)]
pub struct VideoToFlipbookArgs {
    /// Input video/GIF file or directory of image frames.
    #[arg(short, long, value_name = "PATH")]
    pub input: PathBuf,
    /// Output power-of-two flipbook spritesheet PNG path.
    #[arg(short, long, alias = "output", value_name = "PNG")]
    pub out: PathBuf,
    /// Optional custom metadata JSON output path (defaults to sibling <stem>.flipbook.json).
    #[arg(long, value_name = "PATH")]
    pub meta_json: Option<PathBuf>,
    /// Number of columns in the flipbook grid.
    #[arg(long, default_value_t = 4)]
    pub cols: u32,
    /// Number of rows in the flipbook grid.
    #[arg(long, default_value_t = 4)]
    pub rows: u32,
    /// Playback frame rate in frames per second.
    #[arg(long, default_value_t = 15.0)]
    pub fps: f32,
    /// Width and height of each square frame tile in pixels.
    #[arg(long, default_value_t = 256)]
    pub tile_size: u32,
    /// Loop synthesis mode (trim, pingpong, crossfade).
    #[arg(long, value_enum, default_value_t = FlipbookLoopModeArg::Trim)]
    pub loop_mode: FlipbookLoopModeArg,
    /// Number of overlap frames used when --loop-mode crossfade is selected.
    #[arg(long, default_value_t = 4)]
    pub blend_frames: u32,
    /// Maximum allowed output sheet width/height in pixels.
    #[arg(long, default_value_t = 2048)]
    pub max_sheet_dim: u32,
    /// Optional SE_LoadAnimatedImage target GfxImage name.
    #[arg(long, value_name = "NAME")]
    pub target_image: Option<String>,
    /// Optional SE_OverlaySprite overlay ID.
    #[arg(long, value_name = "ID")]
    pub overlay_id: Option<String>,
    /// Optional relative asset path embedded in generated GSC/C++ snippets.
    #[arg(long, value_name = "REL")]
    pub rel_path: Option<String>,
}

#[derive(Debug, Args)]
pub struct AuditImagesArgs {
    /// Single image/font file or directory to audit recursively.
    #[arg(short, long, value_name = "PATH")]
    pub input: PathBuf,
    /// Classification mode (auto, icon, tileable, texture, font).
    #[arg(long, value_enum, default_value_t = ImageAuditModeArg::Auto)]
    pub mode: ImageAuditModeArg,
    /// Require real alpha transparency and run icon anti-slop checks.
    #[arg(long, conflicts_with = "no_expect_alpha")]
    pub expect_alpha: bool,
    /// Explicitly disable alpha transparency requirement.
    #[arg(long)]
    pub no_expect_alpha: bool,
    /// Force wrap-edge seamlessness check.
    #[arg(long, conflicts_with = "no_check_seamless")]
    pub check_seamless: bool,
    /// Explicitly disable wrap-edge seamlessness check.
    #[arg(long)]
    pub no_check_seamless: bool,
    /// Maximum allowed normalized border seam RMS for tileable textures.
    #[arg(long, default_value_t = 0.12)]
    pub max_seam_rms: f64,
    /// Minimum RGB pixel standard deviation required to avoid blank/solid flagging.
    #[arg(long, default_value_t = 1.5)]
    pub min_pixel_std: f64,
    /// Optional exact expected image width in pixels.
    #[arg(long)]
    pub expected_width: Option<u32>,
    /// Optional exact expected image height in pixels.
    #[arg(long)]
    pub expected_height: Option<u32>,
    /// Optional expected aspect ratio (width / height).
    #[arg(long)]
    pub expected_aspect: Option<f64>,
    /// Require both width and height to be powers of two.
    #[arg(long)]
    pub require_pow2: bool,
}

#[derive(Debug, Args)]
pub struct AuditAssetPackArgs {
    /// Root asset pack directory to recursively inspect and triage.
    #[arg(short, long, value_name = "DIR")]
    pub input: PathBuf,
    /// Asset kind classification filter (auto, weapon, character, prop).
    #[arg(long, value_enum, default_value_t = AssetKindArg::Auto)]
    pub kind: AssetKindArg,
    /// Maximum skeleton bone count threshold (default 128).
    #[arg(long, default_value_t = 128)]
    pub max_bones: usize,
    /// Optional path to also write the readiness report JSON to disk.
    #[arg(long, value_name = "PATH")]
    pub out_json: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DoctorReport {
    pub version: String,
    pub config_loaded: Option<PathBuf>,
    pub tools: ToolRegistry,
    pub ready_for_oat_pack: bool,
    pub ready_for_full_pipeline: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BenchReport {
    pub ok: bool,
    pub suite: String,
    pub iterations: u32,
    pub cpu_threads: usize,
    pub results: Vec<BenchEntry>,
    pub total_elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BenchEntry {
    pub name: String,
    pub elapsed_ms: f64,
    pub throughput_label: String,
    pub metrics: serde_json::Value,
}

#[derive(Debug)]
struct CliRenderedOutput {
    pub exit_ok: bool,
    pub text: String,
}

fn load_config(config_arg: Option<&Path>) -> AfResult<(AssetForgeConfig, Option<PathBuf>)> {
    if let Some(p) = config_arg {
        let cfg = AssetForgeConfig::load_from_file(p)?;
        Ok((cfg, Some(p.to_path_buf())))
    } else {
        let local = Path::new("assetforge.toml");
        if local.is_file() {
            Ok((
                AssetForgeConfig::load_from_file(local)?,
                Some(local.to_path_buf()),
            ))
        } else {
            Ok((AssetForgeConfig::default(), None))
        }
    }
}

fn run_doctor(
    args: &DoctorArgs,
    cfg: &AssetForgeConfig,
    cfg_path: Option<PathBuf>,
    json_mode: bool,
) -> AfResult<CliRenderedOutput> {
    let overrides = ToolOverrides {
        oat_root: args.oat_root.clone(),
        oat_src_root: args.oat_src_root.clone(),
        linker: args.linker.clone(),
        unlinker: args.unlinker.clone(),
        blender: args.blender.clone(),
        ffmpeg: args.ffmpeg.clone(),
        ffprobe: args.ffprobe.clone(),
        af_zone_verify: args.zone_verify.clone(),
    };
    let tools = ToolRegistry::discover_with_overrides(cfg, &overrides);
    let ready_for_oat_pack = tools.linker.found && tools.unlinker.found;
    let ready_for_full_pipeline =
        ready_for_oat_pack && tools.blender.found && tools.ffmpeg.found && tools.ffprobe.found;

    let report = DoctorReport {
        version: env!("CARGO_PKG_VERSION").to_string(),
        config_loaded: cfg_path,
        tools,
        ready_for_oat_pack,
        ready_for_full_pipeline,
    };

    let text = if json_mode {
        serde_json::to_string_pretty(&report)?
    } else {
        let mut lines = Vec::new();
        lines.push(format!("CoD-AssetForge v{} Doctor", report.version));
        if let Some(ref cp) = report.config_loaded {
            lines.push(format!("Config: {}", cp.display()));
        } else {
            lines.push(String::from("Config: (defaults)"));
        }
        for st in report.tools.all_statuses() {
            if st.found {
                let path_str = st
                    .path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                lines.push(format!(
                    "  [OK]      {:16} {} ({:?})",
                    st.name, path_str, st.source
                ));
            } else {
                let note = st.notes.as_deref().unwrap_or("not found");
                lines.push(format!("  [MISSING] {:16} {}", st.name, note));
            }
        }
        if let Some(ref src) = report.tools.oat_src_root {
            lines.push(format!("  [INFO]    oat_src_root     {}", src.display()));
        }
        lines.push(format!(
            "Summary: oat_pack_ready={}, full_pipeline_ready={}",
            report.ready_for_oat_pack, report.ready_for_full_pipeline
        ));
        lines.join("\n")
    };

    Ok(CliRenderedOutput {
        exit_ok: true,
        text,
    })
}

fn run_inspect(
    args: &InspectArgs,
    cfg: &AssetForgeConfig,
    json_mode: bool,
) -> AfResult<CliRenderedOutput> {
    let target_path = args.resolved_path()?;
    let overrides = ToolOverrides {
        af_zone_verify: args.zone_verify.clone(),
        ..Default::default()
    };
    let tools = ToolRegistry::discover_with_overrides(cfg, &overrides);
    let info = inspect_path(target_path, &tools)?;

    let text = if json_mode {
        serde_json::to_string_pretty(&info)?
    } else {
        let kind = info["kind"].as_str().unwrap_or("unknown");
        let name = info["file_name"].as_str().unwrap_or("");
        let size = info["file_size"].as_u64().unwrap_or(0);
        let sha = info["sha256"].as_str().unwrap_or("");
        let sha_short = &sha[..sha.len().min(16)];
        let mut lines = vec![format!(
            "inspect [{}] {} ({} bytes, sha256={})",
            kind, name, size, sha_short
        )];
        match kind {
            "xmodel" => {
                lines.push(format!(
                    "  model: {} | format={} | bones={} (limit_ok={}) | surfaces={} | verts={} | tris={} | materials={}",
                    info["name"].as_str().unwrap_or(""),
                    info["format"].as_str().unwrap_or(""),
                    info["bone_count"].as_u64().unwrap_or(0),
                    info["within_cod_bone_limit"].as_bool().unwrap_or(false),
                    info["surface_count"].as_u64().unwrap_or(0),
                    info["vertex_count"].as_u64().unwrap_or(0),
                    info["triangle_count"].as_u64().unwrap_or(0),
                    info["material_count"].as_u64().unwrap_or(0),
                ));
            }
            "xanim" => {
                lines.push(format!(
                    "  anim: {} | format={} | fps={} | frames={} | tracks={} | notetracks={} | looped={}",
                    info["name"].as_str().unwrap_or(""),
                    info["format"].as_str().unwrap_or(""),
                    info["fps"].as_f64().unwrap_or(0.0),
                    info["frame_count"].as_u64().unwrap_or(0),
                    info["track_count"].as_u64().unwrap_or(0),
                    info["notetrack_count"].as_u64().unwrap_or(0),
                    info["looped"].as_bool().unwrap_or(false),
                ));
            }
            "iwi" => {
                lines.push(format!(
                    "  iwi: v{} ({}) | {}x{}x{} | format={} | mips={} | flags=0x{:02X}",
                    info["iwi_version"].as_u64().unwrap_or(0),
                    info["target"].as_str().unwrap_or(""),
                    info["width"].as_u64().unwrap_or(0),
                    info["height"].as_u64().unwrap_or(0),
                    info["depth"].as_u64().unwrap_or(1),
                    info["format"].as_str().unwrap_or(""),
                    info["mip_count"].as_u64().unwrap_or(0),
                    info["flags"].as_u64().unwrap_or(0),
                ));
            }
            "gdt" => {
                lines.push(format!(
                    "  gdt: entries={} | images={} | materials={} | weapons={}",
                    info["entry_count"].as_u64().unwrap_or(0),
                    info["image_count"].as_u64().unwrap_or(0),
                    info["material_count"].as_u64().unwrap_or(0),
                    info["weapon_count"].as_u64().unwrap_or(0),
                ));
            }
            "audio" => {
                lines.push(format!(
                    "  audio: codec={} | {} Hz | {} ch | {:.3} s",
                    info["codec"].as_str().unwrap_or(""),
                    info["sample_rate"].as_u64().unwrap_or(0),
                    info["channels"].as_u64().unwrap_or(0),
                    info["duration_secs"].as_f64().unwrap_or(0.0),
                ));
            }
            "fastfile" => {
                lines.push(format!(
                    "  fastfile: target={} | version={}",
                    info["target"].as_str().unwrap_or(""),
                    info["version"].as_u64().unwrap_or(0),
                ));
            }
            "iwd" => {
                lines.push(format!(
                    "  iwd: entries={}",
                    info["entry_count"].as_u64().unwrap_or(0),
                ));
            }
            "weapondef" => {
                lines.push(format!(
                    "  weapondef: {} ({}) | vm={} | wm={} | dmg={} | clip={} | hide_tags={}",
                    info["name"].as_str().unwrap_or(""),
                    info["weapon_class"].as_str().unwrap_or(""),
                    info["view_model"].as_str().unwrap_or(""),
                    info["world_model"].as_str().unwrap_or(""),
                    info["damage"].as_u64().unwrap_or(0),
                    info["clip_size"].as_u64().unwrap_or(0),
                    info["hide_tags"].as_array().map_or(0, Vec::len),
                ));
            }
            _ => {
                lines.push(format!("  details: {}", info));
            }
        }
        lines.join("\n")
    };

    Ok(CliRenderedOutput {
        exit_ok: true,
        text,
    })
}

fn run_port_model(
    args: &PortModelArgs,
    cfg: &AssetForgeConfig,
    json_mode: bool,
) -> AfResult<CliRenderedOutput> {
    let tools = ToolRegistry::discover(cfg);
    let opts = PortModelOptions {
        input: args.input.clone(),
        output: args.output.clone(),
        target: args.target.into(),
        rig_profile: args.rig_profile.into(),
        max_bones: usize::from(args.max_bones),
        bonemap_path: args.bonemap.clone(),
        bonemap_preset: args.bonemap_preset.clone(),
        strip_offcamera: !args.no_strip_offcamera,
        rebind_target_pose: !args.no_rebind,
        decimate_target_verts: args.decimate_target,
        use_blender_decimate: args.blender_decimate,
        output_format: args.format.map(Into::into),
        emit_oat_xmodel_json: args.oat_json,
        model_name: args.name.clone(),
        ..Default::default()
    };
    let receipt = port_model_pipeline(&opts, &tools)?;

    let text = if json_mode {
        serde_json::to_string_pretty(&receipt)?
    } else {
        format!(
            "port-model [OK] {} ({}, {:?}) -> {} ({} bytes, {} ms)\n  bones: {} -> {} | verts: {} -> {} | tris: {} -> {} | materials: {} -> {}",
            receipt.model_name,
            receipt.target,
            receipt.rig_profile,
            receipt.output_path.display(),
            receipt.output_bytes,
            receipt.elapsed_ms,
            receipt.original_bones,
            receipt.final_bones,
            receipt.original_verts,
            receipt.final_verts,
            receipt.original_tris,
            receipt.final_tris,
            receipt.original_materials,
            receipt.final_materials,
        )
    };

    Ok(CliRenderedOutput {
        exit_ok: receipt.ok,
        text,
    })
}

fn run_port_anim(args: &PortAnimArgs, json_mode: bool) -> AfResult<CliRenderedOutput> {
    let opts = PortAnimOptions {
        input: args.input.clone(),
        output: args.output.clone(),
        target: args.target.into(),
        output_format: args.format.map(Into::into),
        viewmodel_ik: args.viewmodel_ik,
        viewmodel_mode: args.viewmodel_mode.into(),
        fps_override: args.fps,
        looped: if args.looped { Some(true) } else { None },
        anim_name: args.name.clone(),
        skeleton_path: args.skeleton.clone(),
    };
    let receipt = port_anim_pipeline(&opts)?;

    let text = if json_mode {
        serde_json::to_string_pretty(&receipt)?
    } else {
        let ver_note = receipt
            .compiled_version
            .map(|v| format!(" v{v}"))
            .unwrap_or_default();
        format!(
            "port-anim [OK] {} ({}{ver_note}) -> {} ({} bytes, {} ms)\n  frames={} | fps={} | tracks={} | notetracks={} | viewmodel_ik={}",
            receipt.anim_name,
            receipt.target,
            receipt.output_path.display(),
            receipt.output_bytes,
            receipt.elapsed_ms,
            receipt.frame_count,
            receipt.fps,
            receipt.track_count,
            receipt.notetrack_count,
            receipt.viewmodel_ik_applied,
        )
    };

    Ok(CliRenderedOutput {
        exit_ok: receipt.ok,
        text,
    })
}

fn run_bake_material(args: &BakeMaterialArgs, json_mode: bool) -> AfResult<CliRenderedOutput> {
    let class = parse_material_class(&args.class)?;
    let opts = BakeMaterialOptions {
        input: args.input.clone(),
        output_dir: args.output.clone(),
        target: args.target.into(),
        material_name: args.name.clone(),
        class,
        techset_override: args.techset.clone(),
        normal_is_opengl: args.opengl_normal,
        max_size: args.max_size,
        emit_contact_sheet: !args.no_contact_sheet,
        atlas: args.atlas,
        two_sided: args.two_sided,
        ..Default::default()
    };
    let receipt = bake_material_pipeline(&opts)?;

    let text = if json_mode {
        serde_json::to_string_pretty(&receipt)?
    } else {
        let mut lines = vec![format!(
            "bake-material [OK] {} ({}, {:?}) ({} ms)",
            receipt.material_name, receipt.target, receipt.class, receipt.elapsed_ms
        )];
        lines.push(format!(
            "  material json: {}",
            receipt.material_json_path.display()
        ));
        for img in &receipt.images {
            lines.push(format!(
                "  image: {} (IWI v{}, {:?}, {}x{}, {} bytes, PSNR={:.2} dB)",
                img.name, img.iwi_version, img.format, img.width, img.height, img.bytes, img.psnr_db
            ));
        }
        if let Some(ref qa) = receipt.contact_sheet_path {
            lines.push(format!("  qa contact sheet: {}", qa.display()));
        }
        if let Some(ref atl) = receipt.atlas_png_path {
            lines.push(format!("  atlas: {}", atl.display()));
        }
        lines.join("\n")
    };

    Ok(CliRenderedOutput {
        exit_ok: receipt.ok,
        text,
    })
}

fn run_convert_iwi(args: &ConvertIwiArgs, json_mode: bool) -> AfResult<CliRenderedOutput> {
    let flags = if args.no_mipmaps {
        AfIwiFlags::NOMIPMAPS
    } else {
        AfIwiFlags::NONE
    };
    let opts = ConvertIwiOptions {
        input: args.input.clone(),
        output: args.output.clone(),
        target: args.target.into(),
        format: args.format.into(),
        flags,
        is_normal_map: args.normal_map,
        max_size: args.max_size,
    };
    let receipt = convert_iwi_pipeline(&opts)?;

    let text = if json_mode {
        serde_json::to_string_pretty(&receipt)?
    } else {
        let psnr_str = receipt
            .psnr_db
            .map(|p| format!(", PSNR={p:.2} dB"))
            .unwrap_or_default();
        format!(
            "convert-iwi [OK] {} (IWI v{}, {:?}, {}x{}, {} mips{}) -> {} ({} bytes, {} ms)",
            receipt.direction,
            receipt.iwi_version,
            receipt.format,
            receipt.width,
            receipt.height,
            receipt.mip_count,
            psnr_str,
            receipt.output_path.display(),
            receipt.output_bytes,
            receipt.elapsed_ms,
        )
    };

    Ok(CliRenderedOutput {
        exit_ok: receipt.ok,
        text,
    })
}

fn run_port_weapon(
    args: &PortWeaponArgs,
    cfg: &AssetForgeConfig,
    json_mode: bool,
) -> AfResult<CliRenderedOutput> {
    let tools = ToolRegistry::discover(cfg);
    let opts = PortWeaponOptions {
        input: args.input.clone(),
        output_dir: args.output.clone(),
        target: args.target.into(),
        name: args.name.clone(),
        template: args.template.clone(),
        dual_wield: args.dual_wield,
        pap: args.pap,
        strip_offcamera: !args.no_strip_offcamera,
        display_name: None,
    };
    let receipt = port_weapon_pipeline(&opts, &tools)?;

    let text = if json_mode {
        serde_json::to_string_pretty(&receipt)?
    } else {
        format!(
            "port-weapon [{}] {} ({}) -> {} ({} ms)\n  models: vm={}, wm={} | anims={} | materials={} | weapondefs={} | budget={:?}\n  pack_spec: {}",
            if receipt.ok { "OK" } else { "FAILED" },
            receipt.weapon_name,
            receipt.target,
            receipt.output_dir.display(),
            receipt.elapsed_ms,
            receipt.viewmodel.is_some(),
            receipt.worldmodel.is_some(),
            receipt.anims.len(),
            receipt.materials.len(),
            receipt.weapondef_paths.len(),
            receipt.budget_audit.overall_status,
            receipt.pack_spec_path.display(),
        )
    };

    Ok(CliRenderedOutput {
        exit_ok: receipt.ok,
        text,
    })
}

fn run_port_enemy(
    args: &PortEnemyArgs,
    cfg: &AssetForgeConfig,
    json_mode: bool,
) -> AfResult<CliRenderedOutput> {
    let tools = ToolRegistry::discover(cfg);
    let opts = PortEnemyOptions {
        input: args.input.clone(),
        output_dir: args.output.clone(),
        target: args.target.into(),
        name: args.name.clone(),
        rig_profile: args.rig_profile.into(),
        bonemap_path: args.bonemap.clone(),
        bonemap_preset: None,
        decimate_target_verts: args.decimate_target,
        lod_ratios: Vec::new(),
    };
    let receipt = port_enemy_pipeline(&opts, &tools)?;

    let text = if json_mode {
        serde_json::to_string_pretty(&receipt)?
    } else {
        format!(
            "port-enemy [{}] {} ({}) -> {} ({} ms)\n  bones: {} -> {} | tris: {} | materials={} | budget={:?}\n  pack_spec: {}",
            if receipt.ok { "OK" } else { "FAILED" },
            receipt.enemy_name,
            receipt.target,
            receipt.output_dir.display(),
            receipt.elapsed_ms,
            receipt.model.original_bones,
            receipt.model.final_bones,
            receipt.model.final_tris,
            receipt.materials.len(),
            receipt.budget_audit.overall_status,
            receipt.pack_spec_path.display(),
        )
    };

    Ok(CliRenderedOutput {
        exit_ok: receipt.ok,
        text,
    })
}

fn run_port_audio(
    args: &PortAudioArgs,
    cfg: &AssetForgeConfig,
    json_mode: bool,
) -> AfResult<CliRenderedOutput> {
    let tools = ToolRegistry::discover(cfg);
    let format: AfAudioFormat = args.format.into();
    let sample_rate = args.sample_rate.unwrap_or(match format {
        AfAudioFormat::Wav16Pcm => 44_100,
        AfAudioFormat::OggVorbis => 48_000,
    });
    let opts = PortAudioOptions {
        input: args.input.clone(),
        output_dir: args.output.clone(),
        target: args.target.into(),
        format,
        sample_rate,
        spatial_3d_mono: !args.stereo && format == AfAudioFormat::Wav16Pcm,
        normalize_lufs: args.lufs,
        trim_silence: args.trim_silence,
        alias_prefix: args.prefix.clone(),
        bus: args.bus.clone(),
        looping: args.looping,
        csv_name: None,
    };
    let receipt = port_audio_pipeline(&opts, &tools)?;

    let text = if json_mode {
        serde_json::to_string_pretty(&receipt)?
    } else {
        format!(
            "port-audio [OK] target={} format={:?} transcoded={} aliases={} ({} ms)\n  csv: {}",
            receipt.target,
            receipt.format,
            receipt.transcoded_count,
            receipt.alias_count,
            receipt.elapsed_ms,
            receipt.soundalias_csv_path.display(),
        )
    };

    Ok(CliRenderedOutput {
        exit_ok: receipt.ok,
        text,
    })
}

fn run_build_pack(
    args: &BuildPackArgs,
    cfg: &AssetForgeConfig,
    json_mode: bool,
) -> AfResult<CliRenderedOutput> {
    if !args.spec.is_file() {
        return Err(AfError::invalid_input(format!(
            "pack spec file '{}' does not exist",
            args.spec.display()
        )));
    }
    let spec_raw = fs::read_to_string(&args.spec)?;
    let spec: PackBuildSpec = serde_json::from_str(&spec_raw)?;

    let overrides = ToolOverrides {
        linker: args.linker.clone(),
        unlinker: args.unlinker.clone(),
        af_zone_verify: args.zone_verify.clone(),
        ..Default::default()
    };
    let tools = ToolRegistry::discover_with_overrides(cfg, &overrides);

    let opts = PackBuildOptions {
        out_dir: args.out_dir.clone(),
        load_zones: args.load_zones.clone(),
        search_paths: args.search_paths.clone(),
        iwd_out: args.iwd_out.clone(),
        lmse_manifest: args.lmse_manifest.clone(),
        skip_link: args.skip_link,
        skip_patch: args.skip_patch,
        skip_verify: args.skip_verify,
        allow_budget_overflow: args.allow_budget_overflow,
    };
    let report = build_and_verify_pack_pipeline(&spec, &opts, &tools)?;

    let text = if json_mode {
        serde_json::to_string_pretty(&report)?
    } else {
        let mut lines = Vec::new();
        lines.push(format!(
            "build-pack [{}] zone={} target={} budget={:?} ({} ms)",
            if report.ok { "OK" } else { "FAILED" },
            report.zone_name,
            report.target,
            report.budget_audit.overall_status,
            report.elapsed_ms
        ));
        lines.push(format!("  zone file: {}", report.staged.zone_file.display()));
        if let Some(ref lr) = report.linker {
            lines.push(format!(
                "  linked ff: {} ({} bytes, {} ms)",
                lr.output_ff.display(),
                lr.ff_size_bytes,
                lr.elapsed_ms
            ));
        } else {
            lines.push(String::from("  linked ff: (skipped via --skip-link)"));
        }
        if let Some(ref gp) = report.gfx_image_patch {
            lines.push(format!(
                "  gfx_image patch: {} images patched",
                gp.patched_count
            ));
        }
        if let Some(ref hp) = report.highmip_patch {
            lines.push(format!(
                "  highMipBounds patch: {} models patched (+{} bytes)",
                hp.patched_count, hp.total_bytes_added
            ));
        }
        if let Some(ref iwd) = report.iwd {
            lines.push(format!(
                "  iwd archive: {} ({} entries, {} bytes, sha256={})",
                iwd.output_path.display(),
                iwd.entry_count,
                iwd.archive_bytes,
                &iwd.sha256[..16]
            ));
        }
        if let Some(ref lmse) = report.lmse_manifest_path {
            lines.push(format!("  lmse manifest: {}", lmse.display()));
        }
        if let Some(ref vr) = report.verification {
            lines.push(format!(
                "  verify: ok={} ff_sha256={}",
                vr.ok,
                &vr.ff_sha256[..16]
            ));
        }
        lines.join("\n")
    };

    Ok(CliRenderedOutput {
        exit_ok: report.ok,
        text,
    })
}

fn run_verify_pack(
    args: &VerifyPackArgs,
    cfg: &AssetForgeConfig,
    json_mode: bool,
) -> AfResult<CliRenderedOutput> {
    let overrides = ToolOverrides {
        unlinker: args.unlinker.clone(),
        af_zone_verify: args.zone_verify.clone(),
        ..Default::default()
    };
    let tools = ToolRegistry::discover_with_overrides(cfg, &overrides);

    let scratch_dir = args.scratch_dir.clone().unwrap_or_else(|| {
        std::env::temp_dir().join(format!("assetforge_verify_{}", std::process::id()))
    });

    let unlinker_opt = if args.skip_unlinker {
        None
    } else {
        tools.unlinker.path.as_deref()
    };
    let verifier_opt = if args.skip_zone_verify {
        None
    } else {
        tools.af_zone_verify.path.as_deref()
    };

    let receipt = verify_pack_end_to_end(
        &args.ff,
        args.iwd.as_deref(),
        args.images_dir.as_deref(),
        unlinker_opt,
        verifier_opt,
        &args.load_zones,
        &scratch_dir,
    )?;

    let text = if json_mode {
        serde_json::to_string_pretty(&receipt)?
    } else {
        let mut lines = Vec::new();
        lines.push(format!(
            "verify-pack [{}] {} (target={}, version={})",
            if receipt.ok { "OK" } else { "FAILED" },
            receipt.ff_path.display(),
            receipt.target,
            receipt.ff_version
        ));
        lines.push(format!(
            "  fastfile: {} bytes, sha256={}",
            receipt.ff_bytes, receipt.ff_sha256
        ));
        if let Some(ref iwd) = receipt.iwd_path {
            lines.push(format!(
                "  iwd: {} ({} entries, {} bytes, sha256={})",
                iwd.display(),
                receipt.iwd_entry_count.unwrap_or(0),
                receipt.iwd_bytes.unwrap_or(0),
                receipt.iwd_sha256.as_deref().unwrap_or("")
            ));
        }
        if let Some(ref u) = receipt.unlink_result {
            lines.push(format!(
                "  unlinker: succeeded={} assets={} ({} ms)",
                u.succeeded,
                u.assets.len(),
                u.elapsed_ms
            ));
        }
        if let Some(ref z) = receipt.zone_verify_report {
            lines.push(format!(
                "  af_zone_verify: ok={} total_assets={} errors={} warnings={} ({} ms)",
                z.ok,
                z.total_assets,
                z.errors.len(),
                z.warnings.len(),
                z.elapsed_ms
            ));
        }
        for d in &receipt.diagnostics {
            lines.push(format!("  note: {d}"));
        }
        lines.join("\n")
    };

    Ok(CliRenderedOutput {
        exit_ok: receipt.ok,
        text,
    })
}

fn run_audit_budget(
    args: &AuditBudgetArgs,
    cfg: &AssetForgeConfig,
    json_mode: bool,
) -> AfResult<CliRenderedOutput> {
    let overrides = ToolOverrides {
        af_zone_verify: args.zone_verify.clone(),
        ..Default::default()
    };
    let tools = ToolRegistry::discover_with_overrides(cfg, &overrides);

    let profile: BudgetProfile = match (args.target, args.profile) {
        (TargetArg::T4, BudgetProfileArg::T5Stock) => BudgetProfile::T4Stock,
        (_, p) => p.into(),
    };

    let explicit = PoolCounts {
        weapon: args.weapons,
        material: args.materials,
        image: args.images,
        xmodel: args.xmodels,
        xanim: args.xanims,
        sound_alias: 0,
        rawfile: 0,
        fx: 0,
    };

    let report = audit_budget_pipeline(
        profile,
        args.stock_map.clone(),
        args.manifest.as_deref(),
        args.ff.as_deref(),
        Some(explicit),
        Some(args.max_bones),
        &tools,
    )?;

    let text = if json_mode {
        serde_json::to_string_pretty(&report)?
    } else {
        let mut lines = vec![format!(
            "audit-budget [{:?}] profile={} baseline={} bones={}/{}",
            report.overall_status,
            report.profile_label,
            report.baseline_map,
            report.max_model_bones,
            report.max_model_bones_limit,
        )];
        for m in &report.meters {
            let tag = match m.status {
                BudgetStatus::Pass => "PASS",
                BudgetStatus::Warn => "WARN",
                BudgetStatus::Fail => "FAIL",
            };
            lines.push(format!(
                "  [{tag}] {:10} stock={:5} + mod={:5} = {:5} / {:5} ({:5.1}%, headroom={:+})",
                m.name, m.stock_used, m.mod_added, m.total, m.ceiling, m.pct, m.headroom
            ));
        }
        for d in &report.diagnostics {
            lines.push(format!("  [{:?}] {}: {}", d.severity, d.code, d.message));
        }
        lines.join("\n")
    };

    Ok(CliRenderedOutput {
        exit_ok: report.passed,
        text,
    })
}

fn bench_lz4(iterations: u32) -> AfResult<BenchEntry> {
    let iters = iterations.max(1);
    let mut payload = Vec::with_capacity(256 * 1024);
    let mut state: u32 = 0xCAFE_BABE;
    for i in 0..(64 * 1024) {
        if i % 4 == 0 {
            payload.extend_from_slice(b"VERT");
        } else {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            payload.extend_from_slice(&state.to_le_bytes());
        }
    }

    let t0 = Instant::now();
    let mut compressed_len = 0usize;
    for _ in 0..iters {
        let comp = compress_cod_lz4(&payload);
        compressed_len = comp.len();
        let dec = decompress_cod_lz4(&comp)?;
        if dec.len() != payload.len() {
            return Err(AfError::verify("LZ4 benchmark roundtrip length mismatch"));
        }
    }
    let elapsed_s = t0.elapsed().as_secs_f64().max(1e-6);
    let total_mb = (payload.len() as f64 * iters as f64) / (1024.0 * 1024.0);
    let mb_per_sec = total_mb / elapsed_s;
    let ratio = compressed_len as f64 / payload.len() as f64;

    Ok(BenchEntry {
        name: String::from("lz4_roundtrip_256k"),
        elapsed_ms: elapsed_s * 1000.0,
        throughput_label: format!("{mb_per_sec:.1} MB/s (ratio={ratio:.2})"),
        metrics: serde_json::json!({
            "payload_bytes": payload.len(),
            "compressed_bytes": compressed_len,
            "compression_ratio": ratio,
            "iterations": iters,
            "throughput_mb_s": mb_per_sec,
        }),
    })
}

fn make_bench_texture(w: u32, h: u32, seed: u32) -> RgbaImageBuf {
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let r = ((x * 3 + seed * 17) & 0xFF) as u8;
            let g = ((y * 5 + seed * 31) & 0xFF) as u8;
            let b = (((x ^ y) * 7 + seed * 13) & 0xFF) as u8;
            let a = (((x + y) * 2 + 128) & 0xFF) as u8;
            data.extend_from_slice(&[r, g, b, a]);
        }
    }
    RgbaImageBuf::new(w, h, data).expect("bench texture")
}

fn bench_iwi_dxt_parallel(iterations: u32) -> AfResult<BenchEntry> {
    let iters = iterations.max(1);
    let batch_count = 16usize;
    let dim = 256u32;
    let imgs: Vec<RgbaImageBuf> = (0..batch_count)
        .map(|i| make_bench_texture(dim, dim, i as u32))
        .collect();

    let single_pool = build_thread_pool(1)?;
    let num_threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let multi_pool = build_thread_pool(num_threads)?;

    // 1-thread baseline
    let t_single = Instant::now();
    let mut total_bytes = 0usize;
    for _ in 0..iters {
        let encoded: Vec<Vec<u8>> = single_pool.install(|| {
            imgs.par_iter()
                .enumerate()
                .map(|(i, img)| {
                    let fmt = if i % 2 == 0 {
                        AfPixelFormat::Dxt5
                    } else {
                        AfPixelFormat::Bc5
                    };
                    encode_rgba_to_iwi(img, fmt, TargetGame::T5, AfIwiFlags::NONE, i % 2 == 1)
                        .expect("encode iwi")
                })
                .collect()
        });
        total_bytes = encoded.iter().map(Vec::len).sum();
    }
    let single_ms = t_single.elapsed().as_secs_f64() * 1000.0;

    // Multi-thread Rayon run
    let t_multi = Instant::now();
    for _ in 0..iters {
        let _encoded: Vec<Vec<u8>> = multi_pool.install(|| {
            imgs.par_iter()
                .enumerate()
                .map(|(i, img)| {
                    let fmt = if i % 2 == 0 {
                        AfPixelFormat::Dxt5
                    } else {
                        AfPixelFormat::Bc5
                    };
                    encode_rgba_to_iwi(img, fmt, TargetGame::T5, AfIwiFlags::NONE, i % 2 == 1)
                        .expect("encode iwi")
                })
                .collect()
        });
    }
    let multi_ms = t_multi.elapsed().as_secs_f64() * 1000.0;

    let speedup = single_ms / multi_ms.max(1e-3);
    let total_mp = (batch_count as f64 * (dim * dim) as f64 * iters as f64) / 1_000_000.0;
    let mp_per_sec = total_mp / (multi_ms / 1000.0).max(1e-6);

    Ok(BenchEntry {
        name: String::from("iwi_v13_dxt5_bc5_batch_16x256"),
        elapsed_ms: multi_ms,
        throughput_label: format!(
            "{mp_per_sec:.2} MP/s (1T={single_ms:.1} ms, {num_threads}T={multi_ms:.1} ms, {speedup:.2}x)"
        ),
        metrics: serde_json::json!({
            "textures_per_batch": batch_count,
            "dimension": dim,
            "iterations": iters,
            "single_thread_ms": single_ms,
            "multi_thread_ms": multi_ms,
            "threads": num_threads,
            "speedup": speedup,
            "megapixels_per_sec": mp_per_sec,
            "batch_iwi_bytes": total_bytes,
        }),
    })
}

fn bench_rig_collapse_glb(iterations: u32) -> AfResult<BenchEntry> {
    let iters = iterations.max(1);
    let preset = load_builtin_bonemap("t9_to_t5_humanoid")?;
    let target_skel = preset.build_target_skeleton()?;

    // Build synthetic 160-bone skinned humanoid (74 target bones + 86 helper bones, 1,200 verts)
    let mut bones = target_skel.bones.clone();
    let head_idx = target_skel.bone_index("j_head").unwrap_or(0) as i32;
    let spine_idx = target_skel.bone_index("j_spine4").unwrap_or(0) as i32;
    for extra in 0..86 {
        bones.push(AfBone {
            name: format!("j_helper_{extra:02}"),
            parent: if extra % 2 == 0 { head_idx } else { spine_idx },
            global_pos: Vec3::new(0.0, 0.0, 45.0 + extra as f32 * 0.1),
            global_rot: Mat3::IDENTITY,
            scale: Vec3::ONE,
        });
    }
    let mut verts = Vec::with_capacity(1200);
    let mut tris = Vec::with_capacity(400);
    for i in 0..400u32 {
        let b0 = ((i as usize) % 160) as u16;
        let b1 = ((i as usize * 3 + 7) % 160) as u16;
        let base = i * 3;
        for k in 0..3 {
            verts.push(AfVertex {
                pos: Vec3::new(k as f32 * 0.5, (i % 20) as f32 * 0.4, (i / 20) as f32 * 3.0),
                normal: Vec3::X,
                uv: Vec2::new(0.5, 0.5),
                weights: vec![
                    BoneWeight {
                        bone_index: b0,
                        weight: 0.65,
                    },
                    BoneWeight {
                        bone_index: b1,
                        weight: 0.35,
                    },
                ],
                ..Default::default()
            });
        }
        tris.push([base, base + 1, base + 2]);
    }

    let template_mesh = AfMesh {
        name: String::from("bench_humanoid_160"),
        skeleton: AfSkeleton::new(bones),
        surfaces: vec![AfSurface {
            name: String::from("body"),
            material_index: 0,
            vertices: verts,
            triangles: tris,
            hideable_sight: false,
        }],
        materials: vec![AfMaterialRef {
            name: String::from("mtl_bench_body"),
            ..Default::default()
        }],
        lod_distance: 0.0,
    };

    let t0 = Instant::now();
    let mut final_bones = 0usize;
    let mut glb_bytes = 0usize;
    let align_opts = AlignOptions {
        target_pelvis_z: Some(37.0),
        ..Default::default()
    };
    for _ in 0..iters {
        let mut m = template_mesh.clone();
        let rep = rebind_to_target_bind_pose(&mut m, &target_skel, &preset, &align_opts)?;
        final_bones = rep.target_bone_count;
        let glb = write_glb(&m)?;
        glb_bytes = glb.len();
    }
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let ms_per_op = elapsed_ms / iters as f64;

    Ok(BenchEntry {
        name: String::from("rig_160_to_74_rebind_and_glb"),
        elapsed_ms,
        throughput_label: format!("{ms_per_op:.2} ms/model (160 -> {final_bones} bones)"),
        metrics: serde_json::json!({
            "original_bones": 160,
            "final_bones": final_bones,
            "vertices": 1200,
            "triangles": 400,
            "glb_bytes": glb_bytes,
            "iterations": iters,
            "ms_per_op": ms_per_op,
        }),
    })
}

fn bench_xanim_v19_batch(iterations: u32) -> AfResult<BenchEntry> {
    let iters = iterations.max(1);
    let anim_count = 32usize;
    let frames = 60u32;
    let bones = 48usize;

    let mut tracks = Vec::with_capacity(bones);
    for b in 0..bones {
        let mut rotations = Vec::with_capacity(frames as usize);
        let mut translations = Vec::with_capacity(frames as usize);
        for f in 0..frames {
            let t = f as f32 * 0.05 + b as f32 * 0.01;
            rotations.push((f, Quat::from_axis_angle(Vec3::Z, t)));
            translations.push((f, Vec3::new(t.sin() * 2.0, t.cos(), f as f32 * 0.02)));
        }
        tracks.push(AfAnimBoneTrack {
            bone_name: format!("j_bone_{b:02}"),
            rotations,
            translations,
            scales: Vec::new(),
            world_space: false,
        });
    }
    let sample_anim = AfAnim {
        name: String::from("bench_anim_v19"),
        fps: 30.0,
        frame_count: frames,
        looped: true,
        anim_type: AfAnimType::Relative,
        tracks,
        ..Default::default()
    };

    let t0 = Instant::now();
    let mut anim_bytes = 0usize;
    for _ in 0..iters {
        let encoded: Vec<usize> = (0..anim_count)
            .into_par_iter()
            .map(|_| {
                write_compiled_xanim(&sample_anim, TargetGame::T5)
                    .expect("compile xanim v19")
                    .len()
            })
            .collect();
        anim_bytes = encoded[0];
    }
    let elapsed_s = t0.elapsed().as_secs_f64().max(1e-6);
    let total_anims = anim_count as f64 * iters as f64;
    let anims_per_sec = total_anims / elapsed_s;

    Ok(BenchEntry {
        name: String::from("xanim_t5_v19_batch_32x60f_48b"),
        elapsed_ms: elapsed_s * 1000.0,
        throughput_label: format!("{anims_per_sec:.1} anims/s ({anim_bytes} bytes/anim)"),
        metrics: serde_json::json!({
            "anims_per_batch": anim_count,
            "frames": frames,
            "bones": bones,
            "compiled_bytes": anim_bytes,
            "iterations": iters,
            "anims_per_sec": anims_per_sec,
        }),
    })
}

fn bench_cache_warm_vs_cold(iterations: u32) -> AfResult<BenchEntry> {
    let iters = iterations.max(1);
    let entries = 32usize;
    let payload = vec![0x5Au8; 64 * 1024];
    let dir = std::env::temp_dir().join(format!("af_bench_cache_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let cache = AfCache::new(&dir)?;

    let keys: Vec<_> = (0..entries)
        .map(|i| {
            CacheKey::new("bench_iwi")
                .with_str(&format!("asset_{i:03}"))
                .with_bytes(&payload[..128])
                .finish()
        })
        .collect();

    // Cold write pass
    let t_cold = Instant::now();
    for _ in 0..iters {
        for k in &keys {
            cache.put_bytes(k, &payload)?;
        }
    }
    let cold_ms = t_cold.elapsed().as_secs_f64() * 1000.0;

    // Warm read pass
    let t_warm = Instant::now();
    let mut hits = 0usize;
    for _ in 0..iters {
        for k in &keys {
            if let Some(bytes) = cache.get_bytes(k)? {
                if bytes.len() == payload.len() {
                    hits += 1;
                }
            }
        }
    }
    let warm_ms = t_warm.elapsed().as_secs_f64() * 1000.0;
    let _ = fs::remove_dir_all(&dir);

    let speedup = cold_ms / warm_ms.max(1e-3);
    Ok(BenchEntry {
        name: String::from("sha256_cache_cold_vs_warm_32x64k"),
        elapsed_ms: cold_ms + warm_ms,
        throughput_label: format!(
            "cold={cold_ms:.2} ms, warm={warm_ms:.2} ms ({speedup:.2}x faster, hits={hits})"
        ),
        metrics: serde_json::json!({
            "entries": entries,
            "entry_bytes": payload.len(),
            "iterations": iters,
            "cold_ms": cold_ms,
            "warm_ms": warm_ms,
            "warm_speedup": speedup,
            "hits": hits,
        }),
    })
}

fn bench_packer_ff_and_iwd(iterations: u32) -> AfResult<BenchEntry> {
    let iters = iterations.max(1);
    let mut hdr = [0u8; 12];
    hdr[0..8].copy_from_slice(FASTFILE_MAGIC);
    hdr[8..12].copy_from_slice(&T5_FASTFILE_VERSION.to_le_bytes());

    let mut xfile = vec![0u8; XFILE_HEADER_SIZE + 512 * 1024];
    for (i, b) in xfile[XFILE_HEADER_SIZE..].iter_mut().enumerate() {
        *b = ((i * 7 + (i >> 5)) & 0xFF) as u8;
    }

    let tmp_iwd = std::env::temp_dir().join(format!("af_bench_{}.iwd", std::process::id()));
    let entries: Vec<IwdEntry> = (0..8)
        .map(|i| IwdEntry::from_bytes(format!("images/bench_{i:02}.iwi"), vec![0x33u8; 32 * 1024]))
        .collect();

    let t0 = Instant::now();
    let mut ff_compressed = 0usize;
    let mut iwd_bytes = 0u64;
    for _ in 0..iters {
        let ff = compress_fastfile(&hdr, &xfile)?;
        ff_compressed = ff.len();
        let dec = decompress_fastfile_payload(&ff, TargetGame::T5)?;
        if dec.len() != xfile.len() {
            return Err(AfError::verify("FastFile zlib roundtrip mismatch"));
        }
        let rec = build_iwd_archive(&tmp_iwd, &entries, true)?;
        iwd_bytes = rec.archive_bytes;
    }
    let _ = fs::remove_file(&tmp_iwd);
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let ms_per_op = elapsed_ms / iters as f64;

    Ok(BenchEntry {
        name: String::from("packer_ff_zlib_512k_and_iwd"),
        elapsed_ms,
        throughput_label: format!("{ms_per_op:.2} ms/pack (ff={ff_compressed} B, iwd={iwd_bytes} B)"),
        metrics: serde_json::json!({
            "xfile_bytes": xfile.len(),
            "ff_compressed_bytes": ff_compressed,
            "iwd_bytes": iwd_bytes,
            "iterations": iters,
            "ms_per_op": ms_per_op,
        }),
    })
}

fn run_bench(args: &BenchArgs, json_mode: bool) -> AfResult<CliRenderedOutput> {
    let start = Instant::now();
    let iters = args.iterations.max(1);
    let mut results = Vec::new();

    match args.suite {
        BenchSuiteArg::All => {
            results.push(bench_lz4(iters)?);
            results.push(bench_iwi_dxt_parallel(iters)?);
            results.push(bench_rig_collapse_glb(iters)?);
            results.push(bench_xanim_v19_batch(iters)?);
            results.push(bench_cache_warm_vs_cold(iters)?);
            results.push(bench_packer_ff_and_iwd(iters)?);
        }
        BenchSuiteArg::Lz4 => results.push(bench_lz4(iters)?),
        BenchSuiteArg::Iwi => results.push(bench_iwi_dxt_parallel(iters)?),
        BenchSuiteArg::Rig => results.push(bench_rig_collapse_glb(iters)?),
        BenchSuiteArg::Xanim => results.push(bench_xanim_v19_batch(iters)?),
        BenchSuiteArg::Cache => results.push(bench_cache_warm_vs_cold(iters)?),
        BenchSuiteArg::Packer => results.push(bench_packer_ff_and_iwd(iters)?),
    }

    let report = BenchReport {
        ok: true,
        suite: format!("{:?}", args.suite).to_ascii_lowercase(),
        iterations: iters,
        cpu_threads: std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1),
        results,
        total_elapsed_ms: start.elapsed().as_millis() as u64,
    };

    let text = if json_mode {
        serde_json::to_string_pretty(&report)?
    } else {
        let mut lines = vec![format!(
            "CoD-AssetForge Benchmarks (suite={}, iterations={}, threads={}, total={} ms)",
            report.suite, report.iterations, report.cpu_threads, report.total_elapsed_ms
        )];
        for r in &report.results {
            lines.push(format!(
                "  {:34} {:8.2} ms | {}",
                r.name, r.elapsed_ms, r.throughput_label
            ));
        }
        lines.join("\n")
    };

    Ok(CliRenderedOutput {
        exit_ok: true,
        text,
    })
}

fn parse_music_stem_arg(raw: &str) -> AfResult<MusicStemInput> {
    let Some((raw_name, raw_rhs)) = raw.split_once('=') else {
        return Err(AfError::invalid_input(format!(
            "invalid --stem '{raw}' (expected NAME=PATH or NAME=PATH:GAIN_DB)"
        )));
    };
    let name = raw_name.trim();
    let rhs = raw_rhs.trim();
    if name.is_empty() || rhs.is_empty() {
        return Err(AfError::invalid_input(format!(
            "invalid --stem '{raw}' (both NAME and PATH must be non-empty)"
        )));
    }

    let mut input_path = PathBuf::from(rhs);
    let mut gain_db = 0.0f32;
    if !input_path.exists() {
        if let Some((path_part, gain_str)) = rhs.rsplit_once(':') {
            if path_part.len() > 1 && !gain_str.contains('/') && !gain_str.contains('\\') {
                if let Ok(parsed_gain) = gain_str.parse::<f32>() {
                    if parsed_gain.is_finite() {
                        input_path = PathBuf::from(path_part);
                        gain_db = parsed_gain;
                    }
                }
            }
        }
    }

    Ok(MusicStemInput {
        name: name.to_string(),
        input_path,
        gain_db,
    })
}

fn run_build_loose(
    args: &BuildLooseArgs,
    cfg: &AssetForgeConfig,
    json_mode: bool,
) -> AfResult<CliRenderedOutput> {
    if !args.spec.is_file() {
        return Err(AfError::invalid_input(format!(
            "loose pack spec file '{}' does not exist",
            args.spec.display()
        )));
    }
    let spec_raw = fs::read_to_string(&args.spec)?;
    let spec: LoosePackSpec = serde_json::from_str(&spec_raw)?;
    let tools = ToolRegistry::discover(cfg);

    let receipt = build_loose_pack_pipeline(&spec, args.spec.parent(), &args.out_dir, &tools)?;

    let text = if json_mode {
        serde_json::to_string_pretty(&receipt)?
    } else {
        let mut lines = vec![format!(
            "build-loose [{}] {} -> {}",
            if receipt.ok { "OK" } else { "FAILED" },
            receipt.mod_name,
            receipt.out_dir
        )];
        lines.push(format!(
            "  textures={} | profiles={} | overrides={} | flipbooks={} | music={} | fonts={} | fastFilesCreated={}",
            receipt.textures_count,
            receipt.weapon_profiles_count,
            receipt.sound_overrides_count,
            receipt.flipbooks_count,
            receipt.music_groups_count,
            receipt.fonts_count,
            receipt.fast_files_created
        ));
        lines.push(format!("  lmse manifest: {}", receipt.lmse_manifest_path));
        if !receipt.warnings.is_empty() {
            for w in &receipt.warnings {
                lines.push(format!("  warning: {w}"));
            }
        }
        lines.join("\n")
    };

    Ok(CliRenderedOutput {
        exit_ok: receipt.ok,
        text,
    })
}

fn run_build_music_stems(
    args: &BuildMusicStemsArgs,
    cfg: &AssetForgeConfig,
    json_mode: bool,
) -> AfResult<CliRenderedOutput> {
    if args.stems.len() < 2 || args.stems.len() > 8 {
        return Err(AfError::validation(format!(
            "build-music-stems requires between 2 and 8 --stem entries (got {})",
            args.stems.len()
        )));
    }
    let mut stems = Vec::with_capacity(args.stems.len());
    for raw in &args.stems {
        stems.push(parse_music_stem_arg(raw)?);
    }

    let tools = ToolRegistry::discover(cfg);
    let ffmpeg = tools.require_ffmpeg()?;
    let ffprobe = tools
        .ffprobe
        .path
        .as_deref()
        .unwrap_or_else(|| Path::new(""));

    let target_lufs = if args.no_lufs {
        None
    } else {
        Some(args.lufs.unwrap_or(-16.0))
    };

    let opts = MusicStemsOptions {
        group_id: args.group_id.clone(),
        stems,
        out_dir: args.out_dir.clone(),
        rel_audio_prefix: args.rel_prefix.clone(),
        sample_rate: args.sample_rate,
        target_lufs,
        true_peak_db: args.true_peak,
        loop_fade_ms: args.loop_fade_ms,
        align_mode: args.align.into(),
        ogg_quality: args.quality,
        loop_enabled: !args.no_loop,
    };

    let receipt = build_music_stems(ffmpeg, ffprobe, &opts)?;

    let text = if json_mode {
        serde_json::to_string_pretty(&receipt)?
    } else {
        let mut lines = vec![format!(
            "build-music-stems [{}] {} ({} stems, {} Hz, {} ch, {} frames, {:.2}s, drift={})",
            if receipt.zero_sample_drift {
                "OK"
            } else {
                "DRIFT"
            },
            receipt.group_id,
            receipt.stems.len(),
            receipt.sample_rate,
            receipt.channels,
            receipt.frame_count,
            receipt.duration_sec,
            receipt.max_drift_samples
        )];
        lines.push(format!("  manifest: {}", receipt.manifest_path));
        for stem in &receipt.stems {
            lines.push(format!(
                "  stem: {:16} {} ({} bytes, peak={:.2} dB, lufs={:.2})",
                stem.name, stem.rel_path, stem.bytes, stem.peak_db, stem.lufs
            ));
        }
        lines.join("\n")
    };

    Ok(CliRenderedOutput {
        exit_ok: receipt.zero_sample_drift,
        text,
    })
}

fn run_video_to_flipbook(
    args: &VideoToFlipbookArgs,
    cfg: &AssetForgeConfig,
    json_mode: bool,
) -> AfResult<CliRenderedOutput> {
    let tools = ToolRegistry::discover(cfg);
    let ffmpeg = if args.input.is_dir() {
        tools.ffmpeg.path.as_deref().unwrap_or_else(|| Path::new(""))
    } else {
        tools.require_ffmpeg()?
    };

    let opts = VideoToFlipbookOptions {
        input: args.input.clone(),
        output_sheet: args.out.clone(),
        output_meta_json: args.meta_json.clone(),
        target_gfx_image: args.target_image.clone(),
        overlay_id: args.overlay_id.clone(),
        rel_sheet_path: args.rel_path.clone(),
        cols: args.cols,
        rows: args.rows,
        fps: args.fps,
        tile_size: args.tile_size,
        loop_mode: args.loop_mode.into_mode(args.blend_frames),
        max_sheet_dim: args.max_sheet_dim,
    };

    let receipt = build_video_flipbook(ffmpeg, &opts)?;

    let text = if json_mode {
        serde_json::to_string_pretty(&receipt)?
    } else {
        let mut lines = vec![format!(
            "video-to-flipbook [OK] {} ({}x{}, {}x{} grid, {} frames @ {} fps, mode={})",
            receipt.sheet_path,
            receipt.sheet_width,
            receipt.sheet_height,
            receipt.cols,
            receipt.rows,
            receipt.frame_count,
            receipt.fps,
            receipt.loop_mode
        )];
        if let Some(ref meta) = receipt.meta_json_path {
            lines.push(format!("  metadata: {meta}"));
        }
        lines.push(format!(
            "  source frames: {} | loop_seam_rms={:.4}",
            receipt.source_frames_extracted, receipt.loop_seam_rms
        ));
        lines.join("\n")
    };

    Ok(CliRenderedOutput {
        exit_ok: true,
        text,
    })
}

fn run_audit_images(args: &AuditImagesArgs, json_mode: bool) -> AfResult<CliRenderedOutput> {
    let expect_alpha = if args.expect_alpha {
        Some(true)
    } else if args.no_expect_alpha {
        Some(false)
    } else {
        None
    };
    let check_seamless = if args.check_seamless {
        Some(true)
    } else if args.no_check_seamless {
        Some(false)
    } else {
        None
    };

    let opts = ImageAuditOptions {
        mode: args.mode.into(),
        expect_alpha,
        check_seamless,
        max_seam_rms: args.max_seam_rms,
        min_pixel_std: args.min_pixel_std,
        expected_width: args.expected_width,
        expected_height: args.expected_height,
        expected_aspect: args.expected_aspect,
        require_pow2: args.require_pow2,
    };

    let report = audit_images_path(&args.input, &opts)?;

    let text = if json_mode {
        serde_json::to_string_pretty(&report)?
    } else {
        let mut lines = vec![format!(
            "audit-images [{}] files={} passed={} failed={} warnings={}",
            if report.passed { "PASS" } else { "FAIL" },
            report.total_files,
            report.passed_count,
            report.failed_count,
            report.warning_count
        )];
        for img in &report.images {
            let tag = if img.passed { "PASS" } else { "FAIL" };
            lines.push(format!(
                "  [{tag}] {} ({}x{}, std={:.2}, seam={:.3})",
                img.path, img.width, img.height, img.pixel_std, img.edge_seam_rms
            ));
            for issue in &img.issues {
                let sev = match issue.severity {
                    ImageAuditSeverity::Error => "ERR",
                    ImageAuditSeverity::Warning => "WARN",
                };
                lines.push(format!("    [{sev}] {}: {}", issue.code, issue.message));
            }
        }
        for font in &report.fonts {
            let tag = if font.passed { "PASS" } else { "FAIL" };
            lines.push(format!(
                "  [{tag}] {} (sfnt={}, glyphs={}, upem={})",
                font.path, font.sfnt_flavor, font.num_glyphs, font.units_per_em
            ));
            for issue in &font.issues {
                let sev = match issue.severity {
                    ImageAuditSeverity::Error => "ERR",
                    ImageAuditSeverity::Warning => "WARN",
                };
                lines.push(format!("    [{sev}] {}: {}", issue.code, issue.message));
            }
        }
        lines.join("\n")
    };

    Ok(CliRenderedOutput {
        exit_ok: report.passed,
        text,
    })
}

fn run_audit_asset_pack(args: &AuditAssetPackArgs, json_mode: bool) -> AfResult<CliRenderedOutput> {
    let opts = AssetPackAuditOptions {
        kind: args.kind.into(),
        max_bones: args.max_bones,
    };
    let report = audit_asset_pack_pipeline(&args.input, &opts)?;
    let report_json = serde_json::to_string_pretty(&report)?;

    if let Some(ref out_path) = args.out_json {
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        fs::write(out_path, &report_json)?;
    }

    let text = if json_mode {
        report_json
    } else {
        let mut lines = vec![format!(
            "audit-asset-pack [OK] {} (files={}, assets={}: READY={}, PARTIAL_REPAIRABLE={}, INCOMPLETE_BLOCKED={})",
            report.root_dir,
            report.scanned_files,
            report.total_assets,
            report.ready_count,
            report.partial_repairable_count,
            report.incomplete_blocked_count
        )];
        for asset in &report.assets {
            let tag = match asset.status {
                ReadinessStatus::Ready => "READY",
                ReadinessStatus::PartialRepairable => "PARTIAL_REPAIRABLE",
                ReadinessStatus::IncompleteBlocked => "INCOMPLETE_BLOCKED",
            };
            lines.push(format!(
                "  [{tag}] {} ({}, meshes={}, anims={}, textures={}, max_bones={})",
                asset.name,
                asset.kind,
                asset.mesh_count,
                asset.anim_count,
                asset.texture_count,
                asset.max_bone_count
            ));
            for act in &asset.auto_repair_actions {
                lines.push(format!("    repair: {act}"));
            }
            for reason in &asset.blocking_reasons {
                lines.push(format!("    blocked: {reason}"));
            }
        }
        if let Some(ref out_path) = args.out_json {
            lines.push(format!("  wrote json: {}", out_path.display()));
        }
        lines.join("\n")
    };

    Ok(CliRenderedOutput {
        exit_ok: true,
        text,
    })
}

fn execute_cli(cli: Cli) -> AfResult<CliRenderedOutput> {
    let (cfg, cfg_path) = load_config(cli.config.as_deref())?;
    if let Some(threads) = cli.threads.or(cfg.threads) {
        let _ = configure_thread_pool(Some(threads));
    }

    match cli.command {
        Commands::Doctor(ref args) => run_doctor(args, &cfg, cfg_path, cli.json),
        Commands::Inspect(ref args) => run_inspect(args, &cfg, cli.json),
        Commands::PortModel(ref args) => run_port_model(args, &cfg, cli.json),
        Commands::PortAnim(ref args) => run_port_anim(args, cli.json),
        Commands::BakeMaterial(ref args) => run_bake_material(args, cli.json),
        Commands::ConvertIwi(ref args) => run_convert_iwi(args, cli.json),
        Commands::PortWeapon(ref args) => run_port_weapon(args, &cfg, cli.json),
        Commands::PortEnemy(ref args) => run_port_enemy(args, &cfg, cli.json),
        Commands::PortAudio(ref args) => run_port_audio(args, &cfg, cli.json),
        Commands::BuildPack(ref args) => run_build_pack(args, &cfg, cli.json),
        Commands::VerifyPack(ref args) => run_verify_pack(args, &cfg, cli.json),
        Commands::AuditBudget(ref args) => run_audit_budget(args, &cfg, cli.json),
        Commands::Bench(ref args) => run_bench(args, cli.json),
        Commands::BuildLoose(ref args) => run_build_loose(args, &cfg, cli.json),
        Commands::BuildMusicStems(ref args) => run_build_music_stems(args, &cfg, cli.json),
        Commands::VideoToFlipbook(ref args) => run_video_to_flipbook(args, &cfg, cli.json),
        Commands::AuditImages(ref args) => run_audit_images(args, cli.json),
        Commands::AuditAssetPack(ref args) => run_audit_asset_pack(args, cli.json),
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let json_mode = cli.json;
    match execute_cli(cli) {
        Ok(out) => {
            println!("{}", out.text);
            if out.exit_ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(err) => {
            if json_mode {
                let payload = serde_json::json!({
                    "ok": false,
                    "error": err.to_string(),
                });
                if let Ok(s) = serde_json::to_string_pretty(&payload) {
                    println!("{s}");
                } else {
                    eprintln!("error: {err}");
                }
            } else {
                eprintln!("error: {err}");
            }
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_packer::{IwdFileSpec, LmseManifest, StageSpec, XModelStageEntry};
    use tempfile::tempdir;

    fn fixtures_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("tests")
            .join("fixtures")
    }

    #[test]
    fn test_all_13_subcommands_parse() {
        let cases: &[&[&str]] = &[
            &["assetforge", "inspect", "--input", "a.glb"],
            &["assetforge", "inspect", "a.glb", "--json"],
            &[
                "assetforge",
                "port-model",
                "--input",
                "a.glb",
                "--output",
                "out",
                "--target",
                "t5",
            ],
            &[
                "assetforge",
                "port-anim",
                "--input",
                "a.seanim",
                "--output",
                "out.xanim",
                "--viewmodel-ik",
            ],
            &[
                "assetforge",
                "bake-material",
                "--input",
                "mat.json",
                "--output",
                "out",
                "--atlas",
            ],
            &[
                "assetforge",
                "convert-iwi",
                "--input",
                "a.png",
                "--output",
                "a.iwi",
                "--target",
                "t4",
                "--format",
                "dxt1",
            ],
            &[
                "assetforge",
                "port-weapon",
                "--input",
                "wpn",
                "--output",
                "out",
                "--name",
                "af_m4_zm",
                "--pap",
            ],
            &[
                "assetforge",
                "port-enemy",
                "--input",
                "enemy",
                "--output",
                "out",
                "--name",
                "af_zombie",
            ],
            &[
                "assetforge",
                "port-audio",
                "--input",
                "sfx",
                "--output",
                "out",
                "--format",
                "wav",
            ],
            &[
                "assetforge",
                "build-pack",
                "--spec",
                "spec.json",
                "--out-dir",
                "out",
                "--skip-link",
            ],
            &["assetforge", "verify-pack", "--ff", "mod.ff"],
            &[
                "assetforge",
                "audit-budget",
                "--target",
                "t5",
                "--profile",
                "t5-linker-mod-se",
            ],
            &[
                "assetforge",
                "bench",
                "--suite",
                "lz4",
                "--iterations",
                "1",
            ],
            &["assetforge", "--json", "doctor"],
        ];

        for argv in cases {
            let parsed = Cli::try_parse_from(*argv);
            assert!(
                parsed.is_ok(),
                "failed parsing {:?}: {:?}",
                argv,
                parsed.err()
            );
        }
    }

    #[test]
    fn test_doctor_json_execution() {
        let cli = Cli::try_parse_from(["assetforge", "--json", "doctor"]).expect("parse");
        let out = execute_cli(cli).expect("doctor");
        assert!(out.exit_ok);
        let parsed: serde_json::Value = serde_json::from_str(&out.text).expect("valid json");
        assert!(parsed.get("tools").is_some());
        assert!(parsed.get("ready_for_oat_pack").is_some());
    }

    #[test]
    fn test_cli_inspect_fixtures() {
        let wpn = fixtures_dir().join("models").join("synth_weapon.xmodel_export");
        let cli = Cli::try_parse_from(["assetforge", "inspect", wpn.to_str().unwrap(), "--json"])
            .expect("parse");
        let out = execute_cli(cli).expect("inspect model");
        assert!(out.exit_ok);
        let v: serde_json::Value = serde_json::from_str(&out.text).expect("json");
        assert_eq!(v["kind"], "xmodel");
        assert_eq!(v["bone_count"], 8);

        let anim = fixtures_dir()
            .join("anims")
            .join("synth_weapon_reload.xanim_export");
        let cli_a = Cli::try_parse_from([
            "assetforge",
            "--json",
            "inspect",
            "--input",
            anim.to_str().unwrap(),
        ])
        .expect("parse");
        let out_a = execute_cli(cli_a).expect("inspect anim");
        let va: serde_json::Value = serde_json::from_str(&out_a.text).expect("json");
        assert_eq!(va["kind"], "xanim");
        assert_eq!(va["frame_count"], 16);

        let gdt = fixtures_dir().join("gdt").join("synth_weapon.gdt");
        let cli_g = Cli::try_parse_from(["assetforge", "inspect", gdt.to_str().unwrap(), "--json"])
            .expect("parse");
        let out_g = execute_cli(cli_g).expect("inspect gdt");
        let vg: serde_json::Value = serde_json::from_str(&out_g.text).expect("json");
        assert_eq!(vg["kind"], "gdt");
        assert_eq!(vg["weapon_count"], 1);

        let wav = fixtures_dir().join("audio").join("synth_fire.wav");
        let cli_w = Cli::try_parse_from(["assetforge", "inspect", wav.to_str().unwrap(), "--json"])
            .expect("parse");
        let out_w = execute_cli(cli_w).expect("inspect wav");
        let vw: serde_json::Value = serde_json::from_str(&out_w.text).expect("json");
        assert_eq!(vw["kind"], "audio");
        assert!(vw["sample_rate"].as_u64().unwrap_or(0) >= 8_000);
    }

    #[test]
    fn test_cli_port_model_anim_material_iwi_weapon_enemy_audio() {
        let dir = tempdir().expect("tempdir");

        // 1. port-model (160-bone humanoid -> <=128-bone T5 GLB)
        let hum = fixtures_dir()
            .join("models")
            .join("synth_humanoid_160bones.xmodel_export");
        let out_glb = dir.path().join("enemy_t5.glb");
        let cli_m = Cli::try_parse_from([
            "assetforge",
            "--json",
            "port-model",
            "--input",
            hum.to_str().unwrap(),
            "--output",
            out_glb.to_str().unwrap(),
            "--target",
            "t5",
            "--rig-profile",
            "humanoid",
            "--oat-json",
        ])
        .expect("parse port-model");
        let out_m = execute_cli(cli_m).expect("run port-model");
        assert!(out_m.exit_ok);
        let vm: serde_json::Value = serde_json::from_str(&out_m.text).expect("json");
        assert_eq!(vm["original_bones"], 160);
        assert!(vm["final_bones"].as_u64().unwrap() <= 128);
        assert!(out_glb.is_file());

        // 2. port-anim (viewhands pose JSON -> compiled T5 v19 XAnim)
        let pose = fixtures_dir()
            .join("anims")
            .join("synth_viewhands_pose.json");
        let out_anim = dir.path().join("vm_synth_idle");
        let cli_a = Cli::try_parse_from([
            "assetforge",
            "--json",
            "port-anim",
            "--input",
            pose.to_str().unwrap(),
            "--output",
            out_anim.to_str().unwrap(),
            "--target",
            "t5",
            "--viewmodel-ik",
        ])
        .expect("parse port-anim");
        let out_a = execute_cli(cli_a).expect("run port-anim");
        assert!(out_a.exit_ok);
        let va: serde_json::Value = serde_json::from_str(&out_a.text).expect("json");
        assert_eq!(va["compiled_version"], 19);
        assert_eq!(va["viewmodel_ik_applied"], true);
        assert!(out_anim.is_file());

        // 3. bake-material (GDT -> IWI v13 + OAT material JSON + QA contact sheet)
        let gdt = fixtures_dir().join("gdt").join("synth_weapon.gdt");
        let mat_dir = dir.path().join("baked_material");
        let cli_b = Cli::try_parse_from([
            "assetforge",
            "--json",
            "bake-material",
            "--input",
            gdt.to_str().unwrap(),
            "--output",
            mat_dir.to_str().unwrap(),
            "--target",
            "t5",
            "--class",
            "weapon_hero",
        ])
        .expect("parse bake-material");
        let out_b = execute_cli(cli_b).expect("run bake-material");
        assert!(out_b.exit_ok);
        let vb: serde_json::Value = serde_json::from_str(&out_b.text).expect("json");
        assert_eq!(vb["ok"], true);
        assert!(vb["images"].as_array().unwrap().len() >= 3);

        // 4. convert-iwi (PNG -> T4 IWI v6 -> PNG)
        let tex = fixtures_dir().join("textures").join("synth_albedo.png");
        let iwi_out = dir.path().join("synth_t4.iwi");
        let cli_i1 = Cli::try_parse_from([
            "assetforge",
            "--json",
            "convert-iwi",
            "--input",
            tex.to_str().unwrap(),
            "--output",
            iwi_out.to_str().unwrap(),
            "--target",
            "t4",
            "--format",
            "dxt5",
        ])
        .expect("parse convert-iwi");
        let out_i1 = execute_cli(cli_i1).expect("run convert-iwi");
        assert!(out_i1.exit_ok);
        let vi1: serde_json::Value = serde_json::from_str(&out_i1.text).expect("json");
        assert_eq!(vi1["iwi_version"], 6);
        assert!(vi1["psnr_db"].as_f64().unwrap() > 28.0);

        let png_back = dir.path().join("synth_t4_decoded.png");
        let cli_i2 = Cli::try_parse_from([
            "assetforge",
            "--json",
            "convert-iwi",
            "--input",
            iwi_out.to_str().unwrap(),
            "--output",
            png_back.to_str().unwrap(),
        ])
        .expect("parse convert-iwi decode");
        let out_i2 = execute_cli(cli_i2).expect("run convert-iwi decode");
        assert!(out_i2.exit_ok);
        assert!(png_back.is_file());

        // 5. port-weapon (single weapon model -> staged package + WeaponDef + PaP)
        let wpn_model = fixtures_dir().join("models").join("synth_weapon.xmodel_export");
        let wpn_out = dir.path().join("wpn_pkg");
        let cli_w = Cli::try_parse_from([
            "assetforge",
            "--json",
            "port-weapon",
            "--input",
            wpn_model.to_str().unwrap(),
            "--output",
            wpn_out.to_str().unwrap(),
            "--target",
            "t5",
            "--name",
            "af_synth_rifle_zm",
            "--pap",
        ])
        .expect("parse port-weapon");
        let out_w = execute_cli(cli_w).expect("run port-weapon");
        assert!(out_w.exit_ok);
        let vw: serde_json::Value = serde_json::from_str(&out_w.text).expect("json");
        assert_eq!(vw["weapondef_paths"].as_array().unwrap().len(), 2);

        // 6. port-enemy (160-bone enemy -> staged enemy package)
        let enemy_out = dir.path().join("enemy_pkg");
        let cli_e = Cli::try_parse_from([
            "assetforge",
            "--json",
            "port-enemy",
            "--input",
            hum.to_str().unwrap(),
            "--output",
            enemy_out.to_str().unwrap(),
            "--target",
            "t5",
            "--name",
            "af_synth_zombie",
        ])
        .expect("parse port-enemy");
        let out_e = execute_cli(cli_e).expect("run port-enemy");
        assert!(out_e.exit_ok);

        // 7. port-audio (synth_fire.wav -> WAV + SoundAlias CSV)
        let wav = fixtures_dir().join("audio").join("synth_fire.wav");
        let audio_out = dir.path().join("audio_pkg");
        let cli_au = Cli::try_parse_from([
            "assetforge",
            "--json",
            "port-audio",
            "--input",
            wav.to_str().unwrap(),
            "--output",
            audio_out.to_str().unwrap(),
            "--target",
            "t5",
            "--format",
            "wav",
        ])
        .expect("parse port-audio");
        let out_au = execute_cli(cli_au).expect("run port-audio");
        assert!(out_au.exit_ok);
        let vau: serde_json::Value = serde_json::from_str(&out_au.text).expect("json");
        assert_eq!(vau["alias_count"], 1);
    }

    #[test]
    fn test_cli_audit_budget_and_bench() {
        // Passing audit
        let cli_ok = Cli::try_parse_from([
            "assetforge",
            "--json",
            "audit-budget",
            "--profile",
            "t5-linker-mod-se",
            "--stock-map",
            "zombie_cosmodrome",
            "--weapons",
            "20",
            "--materials",
            "300",
            "--max-bones",
            "96",
        ])
        .expect("parse audit");
        let out_ok = execute_cli(cli_ok).expect("audit ok");
        assert!(out_ok.exit_ok);
        let v_ok: serde_json::Value = serde_json::from_str(&out_ok.text).expect("json");
        assert_eq!(v_ok["passed"], true);

        // Failing audit (>254 weapons)
        let cli_fail = Cli::try_parse_from([
            "assetforge",
            "--json",
            "audit-budget",
            "--profile",
            "t5-linker-mod-se",
            "--weapons",
            "200",
        ])
        .expect("parse audit fail");
        let out_fail = execute_cli(cli_fail).expect("audit fail");
        assert!(!out_fail.exit_ok);
        let v_fail: serde_json::Value = serde_json::from_str(&out_fail.text).expect("json");
        assert_eq!(v_fail["passed"], false);

        // Bench all suites (1 iteration)
        let cli_bench = Cli::try_parse_from([
            "assetforge",
            "--json",
            "bench",
            "--suite",
            "all",
            "--iterations",
            "1",
        ])
        .expect("parse bench");
        let out_bench = execute_cli(cli_bench).expect("run bench");
        assert!(out_bench.exit_ok);
        let vb: serde_json::Value = serde_json::from_str(&out_bench.text).expect("json");
        assert_eq!(vb["ok"], true);
        assert_eq!(vb["results"].as_array().unwrap().len(), 6);
    }

    #[test]
    fn test_build_pack_skip_link_and_verify_pack() {
        let dir = tempdir().expect("tempdir");
        let tex_file = dir.path().join("crate_c.iwi");
        fs::write(&tex_file, b"IWi\x0dTEST_PAYLOAD").expect("write iwi");

        let spec = PackBuildSpec {
            stage: StageSpec {
                zone_name: "af_cli_test".into(),
                target: TargetGame::T5,
                materials: vec!["mc/af_crate".into()],
                xmodels: vec![XModelStageEntry::rigid(
                    "af_crate",
                    "model_export/af_crate_lod0.glb",
                    4000.0,
                )],
                ..Default::default()
            },
            image_patches: Vec::new(),
            iwd_entries: vec![IwdFileSpec {
                archive_path: "images/crate_c.iwi".into(),
                source_path: tex_file,
            }],
            iwd_compress: true,
            iwd_filename: Some("iw_af_cli_test.iwd".into()),
            lmse: Some(LmseManifest {
                name: "af_cli_test".into(),
                version: "1.0.0".into(),
                min_lmse_version: "2.0.0".into(),
                autoload_scripts: vec!["scripts/test.gsc".into()],
                ..Default::default()
            }),
            budget_profile: Some(BudgetProfile::T5LinkerModSe),
            stock_map: None,
            max_model_bones: Some(1),
            allow_budget_overflow: false,
        };

        let spec_path = dir.path().join("pack_spec.json");
        fs::write(
            &spec_path,
            serde_json::to_string_pretty(&spec).expect("json"),
        )
        .expect("write spec");

        let out_dir = dir.path().join("job_out");
        let cli = Cli::try_parse_from([
            "assetforge",
            "--json",
            "build-pack",
            "--spec",
            spec_path.to_str().unwrap(),
            "--out-dir",
            out_dir.to_str().unwrap(),
            "--skip-link",
        ])
        .expect("parse build-pack");

        let out = execute_cli(cli).expect("execute build-pack");
        assert!(out.exit_ok);
        let rep: serde_json::Value = serde_json::from_str(&out.text).expect("json");
        assert_eq!(rep["ok"], true);
        assert!(out_dir.join("zone_source/af_cli_test.zone").is_file());
        assert!(out_dir.join("iw_af_cli_test.iwd").is_file());
        assert!(out_dir.join("lmse.json").is_file());

        // Also test verify-pack against a synthetic T5 FastFile + the generated IWD.
        let mut hdr = [0u8; 12];
        hdr[0..8].copy_from_slice(FASTFILE_MAGIC);
        hdr[8..12].copy_from_slice(&T5_FASTFILE_VERSION.to_le_bytes());
        let ff_bytes = compress_fastfile(&hdr, &[0u8; XFILE_HEADER_SIZE]).expect("compress");
        let ff_path = dir.path().join("af_cli_test.ff");
        fs::write(&ff_path, &ff_bytes).expect("write ff");

        let iwd_path = out_dir.join("iw_af_cli_test.iwd");
        let scratch = dir.path().join("verify_scratch");
        let vcli = Cli::try_parse_from([
            "assetforge",
            "--json",
            "verify-pack",
            "--ff",
            ff_path.to_str().unwrap(),
            "--iwd",
            iwd_path.to_str().unwrap(),
            "--scratch-dir",
            scratch.to_str().unwrap(),
            "--skip-unlinker",
            "--skip-zone-verify",
        ])
        .expect("parse verify-pack");

        let vout = execute_cli(vcli).expect("execute verify-pack");
        assert!(vout.exit_ok);
        let vrep: serde_json::Value = serde_json::from_str(&vout.text).expect("json");
        assert_eq!(vrep["target"], "t5");
        assert_eq!(vrep["ff_version"], T5_FASTFILE_VERSION);
        assert_eq!(vrep["iwd_entry_count"], 1);
    }

    #[test]
    fn test_all_18_subcommands_parse() {
        let cases: &[&[&str]] = &[
            &["assetforge", "inspect", "--input", "a.glb"],
            &["assetforge", "inspect", "a.glb", "--json"],
            &[
                "assetforge",
                "port-model",
                "--input",
                "a.glb",
                "--output",
                "out",
                "--target",
                "t5",
            ],
            &[
                "assetforge",
                "port-anim",
                "--input",
                "a.seanim",
                "--output",
                "out.xanim",
                "--viewmodel-ik",
            ],
            &[
                "assetforge",
                "bake-material",
                "--input",
                "mat.json",
                "--output",
                "out",
                "--atlas",
            ],
            &[
                "assetforge",
                "convert-iwi",
                "--input",
                "a.png",
                "--output",
                "a.iwi",
                "--target",
                "t4",
                "--format",
                "dxt1",
            ],
            &[
                "assetforge",
                "port-weapon",
                "--input",
                "wpn",
                "--output",
                "out",
                "--name",
                "af_m4_zm",
                "--pap",
            ],
            &[
                "assetforge",
                "port-enemy",
                "--input",
                "enemy",
                "--output",
                "out",
                "--name",
                "af_zombie",
            ],
            &[
                "assetforge",
                "port-audio",
                "--input",
                "sfx",
                "--output",
                "out",
                "--format",
                "wav",
            ],
            &[
                "assetforge",
                "build-pack",
                "--spec",
                "spec.json",
                "--out-dir",
                "out",
                "--skip-link",
            ],
            &["assetforge", "verify-pack", "--ff", "mod.ff"],
            &[
                "assetforge",
                "audit-budget",
                "--target",
                "t5",
                "--profile",
                "t5-linker-mod-se",
            ],
            &[
                "assetforge",
                "bench",
                "--suite",
                "lz4",
                "--iterations",
                "1",
            ],
            &["assetforge", "--json", "doctor"],
            &[
                "assetforge",
                "--json",
                "build-loose",
                "--spec",
                "loose_spec.json",
                "--out-dir",
                "loose_out",
            ],
            &[
                "assetforge",
                "--json",
                "build-music-stems",
                "--group-id",
                "zm_ost",
                "--stem",
                "ambient=ambient.wav",
                "--stem",
                "combat=combat.wav:-1.5",
                "--out-dir",
                "music_out",
                "--rel-prefix",
                "audio/music",
                "--sample-rate",
                "48000",
                "--loop-fade-ms",
                "30",
                "--lufs",
                "-16.0",
                "--true-peak",
                "-1.0",
                "--align",
                "pad",
                "--quality",
                "6.0",
            ],
            &[
                "assetforge",
                "build-music-stems",
                "--group-id",
                "zm_ost_trim",
                "--stem",
                "a=a.wav",
                "--stem",
                "b=b.wav",
                "--out-dir",
                "music_out",
                "--no-lufs",
                "--align",
                "trim_to_shortest",
                "--no-loop",
            ],
            &[
                "assetforge",
                "--json",
                "video-to-flipbook",
                "--input",
                "clip.mp4",
                "--out",
                "sheet.png",
                "--meta-json",
                "sheet.json",
                "--cols",
                "4",
                "--rows",
                "4",
                "--fps",
                "15.0",
                "--tile-size",
                "128",
                "--loop-mode",
                "pingpong",
                "--blend-frames",
                "4",
                "--max-sheet-dim",
                "2048",
                "--target-image",
                "af_screen",
                "--overlay-id",
                "af_hud",
                "--rel-path",
                "textures/sheet.png",
            ],
            &[
                "assetforge",
                "--json",
                "audit-images",
                "--input",
                "tex.png",
                "--mode",
                "icon",
                "--expect-alpha",
                "--no-check-seamless",
                "--max-seam-rms",
                "0.12",
                "--min-pixel-std",
                "1.5",
                "--expected-width",
                "128",
                "--expected-height",
                "128",
                "--expected-aspect",
                "1.0",
                "--require-pow2",
            ],
            &[
                "assetforge",
                "--json",
                "audit-asset-pack",
                "--input",
                "pack_dir",
                "--kind",
                "weapon",
                "--max-bones",
                "128",
                "--out-json",
                "report.json",
            ],
        ];

        for argv in cases {
            let parsed = Cli::try_parse_from(*argv);
            assert!(
                parsed.is_ok(),
                "failed parsing {:?}: {:?}",
                argv,
                parsed.err()
            );
        }

        // Verify negative stem gain and Windows-style drive paths parse cleanly.
        let s1 = parse_music_stem_arg("ambient=C:\\audio\\ambient.wav").expect("win path");
        assert_eq!(s1.name, "ambient");
        assert_eq!(s1.input_path, PathBuf::from("C:\\audio\\ambient.wav"));
        assert!((s1.gain_db - 0.0).abs() < 1e-6);

        let s2 = parse_music_stem_arg("boss=C:\\audio\\boss.wav:-2.5").expect("win path gain");
        assert_eq!(s2.name, "boss");
        assert_eq!(s2.input_path, PathBuf::from("C:\\audio\\boss.wav"));
        assert!((s2.gain_db - (-2.5)).abs() < 1e-6);
    }

    #[test]
    fn test_cli_v1_1_audit_images_asset_pack_and_flipbook() {
        let dir = tempdir().expect("tempdir");

        // 1. audit-images on a valid textured PNG vs a blank solid PNG.
        let good_png = fixtures_dir().join("textures").join("synth_albedo.png");
        let cli_good = Cli::try_parse_from([
            "assetforge",
            "--json",
            "audit-images",
            "--input",
            good_png.to_str().unwrap(),
            "--mode",
            "texture",
        ])
        .expect("parse audit-images good");
        let out_good = execute_cli(cli_good).expect("run audit-images good");
        assert!(out_good.exit_ok);
        let vg: serde_json::Value = serde_json::from_str(&out_good.text).expect("json");
        assert_eq!(vg["passed"], true);
        assert_eq!(vg["total_files"], 1);

        let blank_png = dir.path().join("blank_solid.png");
        let blank = RgbaImageBuf::filled(64, 64, [128, 128, 128, 255]).expect("blank");
        blank.save_png(&blank_png).expect("save blank");
        let cli_bad = Cli::try_parse_from([
            "assetforge",
            "--json",
            "audit-images",
            "--input",
            blank_png.to_str().unwrap(),
            "--mode",
            "texture",
        ])
        .expect("parse audit-images bad");
        let out_bad = execute_cli(cli_bad).expect("run audit-images bad");
        assert!(!out_bad.exit_ok);
        let vb: serde_json::Value = serde_json::from_str(&out_bad.text).expect("json");
        assert_eq!(vb["passed"], false);
        assert_eq!(vb["failed_count"], 1);

        // 2. video-to-flipbook from a directory of 4 synthetic PNG frames (no ffmpeg needed).
        let frames_dir = dir.path().join("frames");
        fs::create_dir_all(&frames_dir).expect("mkdir frames");
        for i in 0..4u32 {
            let img = make_bench_texture(32, 32, i + 1);
            img.save_png(frames_dir.join(format!("frame_{i:02}.png")))
                .expect("save frame");
        }
        let sheet_out = dir.path().join("flipbook_out").join("test_sheet.png");
        let cli_fb = Cli::try_parse_from([
            "assetforge",
            "--json",
            "video-to-flipbook",
            "--input",
            frames_dir.to_str().unwrap(),
            "--out",
            sheet_out.to_str().unwrap(),
            "--cols",
            "2",
            "--rows",
            "2",
            "--tile-size",
            "32",
            "--fps",
            "12",
            "--loop-mode",
            "pingpong",
            "--target-image",
            "af_test_screen",
            "--overlay-id",
            "af_test_overlay",
        ])
        .expect("parse video-to-flipbook");
        let out_fb = execute_cli(cli_fb).expect("run video-to-flipbook");
        assert!(out_fb.exit_ok);
        let vfb: serde_json::Value = serde_json::from_str(&out_fb.text).expect("json");
        assert_eq!(vfb["cols"], 2);
        assert_eq!(vfb["rows"], 2);
        assert_eq!(vfb["frameCount"], 4);
        assert_eq!(vfb["sheetWidth"], 64);
        assert_eq!(vfb["sheetHeight"], 64);
        assert!(sheet_out.is_file());
        assert!(sheet_out.with_file_name("test_sheet.flipbook.json").is_file());

        // 3. audit-asset-pack on a small synthetic pack directory with --out-json.
        let pack_dir = dir.path().join("asset_pack");
        let prop_dir = pack_dir.join("ready_prop");
        fs::create_dir_all(&prop_dir).expect("mkdir prop");
        fs::copy(
            fixtures_dir().join("models").join("synth_weapon.xmodel_export"),
            prop_dir.join("prop.xmodel_export"),
        )
        .expect("copy model");
        fs::copy(
            fixtures_dir().join("textures").join("synth_albedo.png"),
            prop_dir.join("prop_c.png"),
        )
        .expect("copy diffuse");
        fs::copy(
            fixtures_dir().join("textures").join("synth_normal_dx.png"),
            prop_dir.join("prop_n.png"),
        )
        .expect("copy normal");
        fs::copy(
            fixtures_dir().join("textures").join("synth_roughness.png"),
            prop_dir.join("prop_s.png"),
        )
        .expect("copy spec");
        let report_out = dir.path().join("readiness_report.json");
        let cli_ap = Cli::try_parse_from([
            "assetforge",
            "--json",
            "audit-asset-pack",
            "--input",
            pack_dir.to_str().unwrap(),
            "--kind",
            "prop",
            "--max-bones",
            "128",
            "--out-json",
            report_out.to_str().unwrap(),
        ])
        .expect("parse audit-asset-pack");
        let out_ap = execute_cli(cli_ap).expect("run audit-asset-pack");
        assert!(out_ap.exit_ok);
        let vap: serde_json::Value = serde_json::from_str(&out_ap.text).expect("json");
        assert_eq!(vap["totalAssets"], 1);
        assert_eq!(vap["readyCount"], 1);
        assert!(report_out.is_file());
    }
}
