//! LinkerMod-SE v2.1.1 loose asset pack pipeline (zero FastFile / zero OAT build required).
//!
//! Converts textures (PNG/DDS + optional derived normal/spec/roughness maps), video/frame
//! flipbooks, weapon profile overrides, 48 kHz Ogg Vorbis sound overrides, zero-drift
//! multi-stem music groups, and validated SFNT fonts into a ready-to-drop loose mod folder
//! with `lmse.json`, `se_*.json` manifests, and GSC/GSC++ bootstrap scripts.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use af_audio_weapons::{
    build_music_stems, build_sound_overrides, build_weapon_profiles, MusicGroupReceipt,
    MusicStemInput, MusicStemsOptions, SoundOverrideSpec, SoundOverridesReceipt, StemAlignMode,
    WeaponAttachModel, WeaponProfileInput, WeaponProfilesReceipt,
};
use af_core::{AfError, AfPixelFormat, AfResult, TargetGame, ToolRegistry};
use af_materials::{
    audit_font_file, audit_image_file, build_video_flipbook, decode_dds_mip0_to_rgba,
    decode_iwi_mip0_to_rgba, derive_normal_from_diffuse,
    derive_specular_and_roughness_from_diffuse, write_dds_file, FlipbookLoopMode, FlipbookReceipt,
    FontFileAudit, ImageAuditMode, ImageAuditOptions, ImageFileAudit, NormalDeriveKernel,
    PbrDeriveOptions, RgbaImageBuf, VideoToFlipbookOptions, MAX_IMAGE_DIM,
};
use serde::{Deserialize, Deserializer, Serialize};

use crate::lmse::validate_lmse_relative_path;
use crate::pipeline::sanitize_asset_id;

const MAX_CALLS_PER_GSC_HELPER: usize = 48;

fn default_author() -> String {
    "Unknown".to_string()
}

fn default_version() -> String {
    "1.0.0".to_string()
}

fn default_lmse_min_version() -> String {
    "2.1.1".to_string()
}

fn default_true() -> bool {
    true
}

fn default_normal_strength() -> f32 {
    2.0
}

fn default_texture_output_format() -> String {
    "png".to_string()
}

fn default_dds_format() -> String {
    "dxt5".to_string()
}

fn default_flipbook_cols() -> u32 {
    4
}

fn default_flipbook_rows() -> u32 {
    4
}

fn default_flipbook_fps() -> f32 {
    12.0
}

fn default_flipbook_tile_size() -> u32 {
    256
}

fn default_flipbook_loop_mode() -> String {
    "trim".to_string()
}

fn default_music_sample_rate() -> u32 {
    48_000
}

fn default_music_target_lufs() -> Option<f32> {
    Some(-16.0)
}

fn default_music_true_peak_db() -> f32 {
    -1.0
}

fn default_music_loop_fade_ms() -> u32 {
    30
}

fn default_music_align_mode() -> StemAlignMode {
    StemAlignMode::PadToLongest
}

fn default_music_ogg_quality() -> f32 {
    6.0
}

fn default_font_pixel_size() -> u32 {
    32
}

fn default_font_glyph_preset() -> String {
    "latin_extended".to_string()
}

/// Texture entry inside a `LoosePackSpec`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LooseTextureSpec {
    #[serde(alias = "name")]
    pub id: String,
    #[serde(default, alias = "targetGfxImage")]
    pub target_gfx_image: Option<String>,
    #[serde(default, alias = "weaponCamoTarget")]
    pub weapon_camo_target: Option<String>,
    #[serde(alias = "source", alias = "sourceDiffuse")]
    pub source_diffuse: PathBuf,
    #[serde(default, alias = "sourceNormal")]
    pub source_normal: Option<PathBuf>,
    #[serde(default, alias = "sourceSpecular")]
    pub source_specular: Option<PathBuf>,
    #[serde(default, alias = "sourceRoughness")]
    pub source_roughness: Option<PathBuf>,
    #[serde(default, alias = "deriveNormal")]
    pub derive_normal: bool,
    #[serde(default, alias = "deriveSpecRoughness")]
    pub derive_spec_roughness: bool,
    #[serde(default = "default_normal_strength", alias = "normalStrength")]
    pub normal_strength: f32,
    #[serde(default, alias = "openglNormal")]
    pub opengl_normal: bool,
    #[serde(default = "default_texture_output_format", alias = "outputFormat")]
    pub output_format: String,
    #[serde(default = "default_dds_format", alias = "ddsFormat")]
    pub dds_format: String,
    #[serde(default, alias = "forcePow2")]
    pub force_pow2: bool,
    #[serde(default, alias = "checkSeamless")]
    pub check_seamless: bool,
    #[serde(default, alias = "isIcon")]
    pub is_icon: bool,
    #[serde(default, alias = "roughnessBias")]
    pub roughness_bias: Option<f32>,
    #[serde(default = "default_true")]
    pub srgb: bool,
}

impl Default for LooseTextureSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            target_gfx_image: None,
            weapon_camo_target: None,
            source_diffuse: PathBuf::new(),
            source_normal: None,
            source_specular: None,
            source_roughness: None,
            derive_normal: false,
            derive_spec_roughness: false,
            normal_strength: default_normal_strength(),
            opengl_normal: false,
            output_format: default_texture_output_format(),
            dds_format: default_dds_format(),
            force_pow2: false,
            check_seamless: false,
            is_icon: false,
            roughness_bias: None,
            srgb: true,
        }
    }
}

/// Animated image / flipbook entry inside a `LoosePackSpec`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LooseFlipbookSpec {
    #[serde(alias = "name")]
    pub id: String,
    #[serde(alias = "frames_dir", alias = "framesDir", alias = "source", alias = "video")]
    pub input: PathBuf,
    #[serde(default, alias = "targetGfxImage")]
    pub target_gfx_image: Option<String>,
    #[serde(default, alias = "overlayId")]
    pub overlay_id: Option<String>,
    #[serde(default = "default_flipbook_cols")]
    pub cols: u32,
    #[serde(default = "default_flipbook_rows")]
    pub rows: u32,
    #[serde(default = "default_flipbook_fps")]
    pub fps: f32,
    #[serde(default = "default_flipbook_tile_size", alias = "tileSize")]
    pub tile_size: u32,
    #[serde(default = "default_flipbook_loop_mode", alias = "loopMode")]
    pub loop_mode: String,
    #[serde(default, alias = "blendFrames")]
    pub blend_frames: u32,
}

impl Default for LooseFlipbookSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            input: PathBuf::new(),
            target_gfx_image: None,
            overlay_id: None,
            cols: default_flipbook_cols(),
            rows: default_flipbook_rows(),
            fps: default_flipbook_fps(),
            tile_size: default_flipbook_tile_size(),
            loop_mode: default_flipbook_loop_mode(),
            blend_frames: 0,
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawMusicStemInput {
    #[serde(alias = "id")]
    name: String,
    #[serde(alias = "inputPath", alias = "source", alias = "path", alias = "input")]
    input_path: PathBuf,
    #[serde(default, alias = "gainDb")]
    gain_db: f32,
}

fn deserialize_music_stems<'de, D>(deserializer: D) -> Result<Vec<MusicStemInput>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw: Vec<RawMusicStemInput> = Vec::deserialize(deserializer)?;
    Ok(raw
        .into_iter()
        .map(|item| MusicStemInput {
            name: item.name,
            input_path: item.input_path,
            gain_db: item.gain_db,
        })
        .collect())
}

/// Multi-stem music group entry inside a `LoosePackSpec`, mapping into `MusicStemsOptions`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LooseMusicGroupSpec {
    #[serde(alias = "group", alias = "groupId", alias = "id")]
    pub group_id: String,
    #[serde(default, deserialize_with = "deserialize_music_stems")]
    pub stems: Vec<MusicStemInput>,
    /// Shorthand list of audio track paths (used when `stems` is omitted).
    #[serde(default)]
    pub tracks: Vec<PathBuf>,
    #[serde(default = "default_music_sample_rate", alias = "sampleRate")]
    pub sample_rate: u32,
    #[serde(default = "default_music_target_lufs", alias = "targetLufs")]
    pub target_lufs: Option<f32>,
    #[serde(default = "default_music_true_peak_db", alias = "truePeakDb")]
    pub true_peak_db: f32,
    #[serde(default = "default_music_loop_fade_ms", alias = "loopFadeMs")]
    pub loop_fade_ms: u32,
    #[serde(default = "default_music_align_mode", alias = "alignMode")]
    pub align_mode: StemAlignMode,
    #[serde(default = "default_music_ogg_quality", alias = "oggQuality")]
    pub ogg_quality: f32,
    #[serde(default = "default_true", alias = "loopEnabled", alias = "looping")]
    pub loop_enabled: bool,
    #[serde(default)]
    pub shuffle: bool,
    #[serde(default)]
    pub volume: Option<f32>,
}

impl Default for LooseMusicGroupSpec {
    fn default() -> Self {
        Self {
            group_id: String::new(),
            stems: Vec::new(),
            tracks: Vec::new(),
            sample_rate: default_music_sample_rate(),
            target_lufs: default_music_target_lufs(),
            true_peak_db: default_music_true_peak_db(),
            loop_fade_ms: default_music_loop_fade_ms(),
            align_mode: default_music_align_mode(),
            ogg_quality: default_music_ogg_quality(),
            loop_enabled: true,
            shuffle: false,
            volume: None,
        }
    }
}

/// Custom TTF/OTF font entry inside a `LoosePackSpec`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LooseFontSpec {
    #[serde(alias = "fontId", alias = "name", alias = "id")]
    pub font_id: String,
    #[serde(alias = "sourceFont", alias = "source", alias = "path")]
    pub source_font: PathBuf,
    #[serde(
        default = "default_font_pixel_size",
        alias = "pixelSize",
        alias = "pixel_height",
        alias = "pixelHeight"
    )]
    pub pixel_size: u32,
    #[serde(default = "default_font_glyph_preset", alias = "glyphPreset")]
    pub glyph_preset: String,
}

impl Default for LooseFontSpec {
    fn default() -> Self {
        Self {
            font_id: String::new(),
            source_font: PathBuf::new(),
            pixel_size: default_font_pixel_size(),
            glyph_preset: default_font_glyph_preset(),
        }
    }
}

/// Flexible deserializer helper allowing both canonical `WeaponProfileInput` fields
/// and shorthand `sample_loose_spec.json` keys (`weapon`, `fire_time`, `reload_time`, `camo_texture`).
#[derive(Debug, Deserialize)]
struct RawWeaponProfileSpec {
    #[serde(default, alias = "profileId", alias = "id", alias = "name")]
    profile_id: Option<String>,
    #[serde(default, alias = "baseWeapon", alias = "weapon")]
    base_weapon: Option<String>,
    #[serde(default, alias = "weaponfilePath")]
    weaponfile_path: Option<PathBuf>,
    #[serde(default, alias = "weaponfileTarget")]
    weaponfile_target: Option<TargetGame>,
    #[serde(default, alias = "displayName")]
    display_name: Option<String>,
    #[serde(default, alias = "damageScale")]
    damage_scale: Option<f32>,
    #[serde(default, alias = "damageFlat")]
    damage: Option<i32>,
    #[serde(default, alias = "minDamage")]
    min_damage: Option<i32>,
    #[serde(default, alias = "fireRateScale")]
    fire_rate_scale: Option<f32>,
    #[serde(default, alias = "fireTimeMs")]
    fire_time_ms: Option<i32>,
    #[serde(default, alias = "fireTime")]
    fire_time: Option<f32>,
    #[serde(default, alias = "reloadScale")]
    reload_scale: Option<f32>,
    #[serde(default, alias = "reloadTimeMs")]
    reload_time_ms: Option<i32>,
    #[serde(default, alias = "reloadTime")]
    reload_time: Option<f32>,
    #[serde(default, alias = "adsTimeMs")]
    ads_time_ms: Option<i32>,
    #[serde(default, alias = "clipSizeScale")]
    clip_size_scale: Option<f32>,
    #[serde(default, alias = "clipSize")]
    clip_size: Option<i32>,
    #[serde(default, alias = "maxAmmoScale")]
    max_ammo_scale: Option<f32>,
    #[serde(default, alias = "maxAmmo")]
    max_ammo: Option<i32>,
    #[serde(default, alias = "spreadScale")]
    spread_scale: Option<f32>,
    #[serde(default, alias = "recoilScale")]
    recoil_scale: Option<f32>,
    #[serde(default, alias = "moveSpeedScale")]
    move_speed_scale: Option<f32>,
    #[serde(default, alias = "camoPath")]
    camo_path: Option<String>,
    #[serde(default, alias = "camoTexture")]
    camo_texture: Option<String>,
    #[serde(default, alias = "fireSoundPath")]
    fire_sound_path: Option<String>,
    #[serde(default, alias = "reloadSoundPath")]
    reload_sound_path: Option<String>,
    #[serde(default, alias = "fireSoundAlias")]
    fire_sound_alias: Option<String>,
    #[serde(default, alias = "reloadSoundAlias")]
    reload_sound_alias: Option<String>,
    #[serde(default, alias = "hideTags")]
    hide_tags: Vec<String>,
    #[serde(default, alias = "attachModels")]
    attach_models: Vec<WeaponAttachModel>,
    #[serde(default, alias = "recoilSpray")]
    recoil_spray: Vec<[f32; 2]>,
}

fn secs_to_ms_opt(secs: Option<f32>) -> Option<i32> {
    let s = secs?;
    if !s.is_finite() || s <= 0.0 {
        return None;
    }
    Some((s * 1000.0).round() as i32)
}

fn deserialize_weapon_profiles<'de, D>(deserializer: D) -> Result<Vec<WeaponProfileInput>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw_list: Vec<RawWeaponProfileSpec> = Vec::deserialize(deserializer)?;
    let mut out = Vec::with_capacity(raw_list.len());
    for raw in raw_list {
        let profile_id = raw
            .profile_id
            .filter(|s| !s.trim().is_empty())
            .or_else(|| raw.base_weapon.clone().filter(|s| !s.trim().is_empty()))
            .ok_or_else(|| {
                serde::de::Error::missing_field("profile_id (or weapon / base_weapon)")
            })?;

        let fire_time_ms = raw.fire_time_ms.or_else(|| secs_to_ms_opt(raw.fire_time));
        let reload_time_ms = raw
            .reload_time_ms
            .or_else(|| secs_to_ms_opt(raw.reload_time));
        let camo_path = raw.camo_path.or(raw.camo_texture);

        out.push(WeaponProfileInput {
            profile_id,
            base_weapon: raw.base_weapon,
            weaponfile_path: raw.weaponfile_path,
            weaponfile_target: raw.weaponfile_target,
            display_name: raw.display_name,
            damage_scale: raw.damage_scale,
            damage: raw.damage,
            min_damage: raw.min_damage,
            fire_rate_scale: raw.fire_rate_scale,
            fire_time_ms,
            reload_scale: raw.reload_scale,
            reload_time_ms,
            ads_time_ms: raw.ads_time_ms,
            clip_size_scale: raw.clip_size_scale,
            clip_size: raw.clip_size,
            max_ammo_scale: raw.max_ammo_scale,
            max_ammo: raw.max_ammo,
            spread_scale: raw.spread_scale,
            recoil_scale: raw.recoil_scale,
            move_speed_scale: raw.move_speed_scale,
            camo_path,
            fire_sound_path: raw.fire_sound_path,
            reload_sound_path: raw.reload_sound_path,
            fire_sound_alias: raw.fire_sound_alias,
            reload_sound_alias: raw.reload_sound_alias,
            hide_tags: raw.hide_tags,
            attach_models: raw.attach_models,
            recoil_spray: raw.recoil_spray,
        });
    }
    Ok(out)
}

fn default_one_f32() -> f32 {
    1.0
}

fn default_min_dist() -> f32 {
    100.0
}

fn default_max_dist() -> f32 {
    2400.0
}

fn default_sfx_lufs() -> Option<f32> {
    Some(-14.0)
}

#[derive(Debug, Deserialize)]
struct RawSoundOverrideSpec {
    alias: String,
    #[serde(alias = "sourceAudio", alias = "source", alias = "path")]
    source_audio: PathBuf,
    #[serde(default, alias = "outputRelPath")]
    output_rel_path: Option<String>,
    #[serde(default = "default_one_f32")]
    volume: f32,
    #[serde(default = "default_one_f32", alias = "pitchMin")]
    pitch_min: f32,
    #[serde(default = "default_one_f32", alias = "pitchMax")]
    pitch_max: f32,
    #[serde(default = "default_true", alias = "is3d")]
    is_3d: bool,
    #[serde(default = "default_min_dist", alias = "minDist")]
    min_dist: f32,
    #[serde(default = "default_max_dist", alias = "maxDist")]
    max_dist: f32,
    #[serde(default = "default_sfx_lufs", alias = "targetLufs")]
    target_lufs: Option<f32>,
    #[serde(default = "default_music_true_peak_db", alias = "truePeakDb")]
    true_peak_db: f32,
    #[serde(default = "default_music_ogg_quality", alias = "oggQuality")]
    ogg_quality: f32,
}

fn deserialize_sound_overrides<'de, D>(deserializer: D) -> Result<Vec<SoundOverrideSpec>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw_list: Vec<RawSoundOverrideSpec> = Vec::deserialize(deserializer)?;
    Ok(raw_list
        .into_iter()
        .map(|raw| SoundOverrideSpec {
            alias: raw.alias,
            source_audio: raw.source_audio,
            output_rel_path: raw.output_rel_path,
            volume: raw.volume,
            pitch_min: raw.pitch_min,
            pitch_max: raw.pitch_max,
            is_3d: raw.is_3d,
            min_dist: raw.min_dist,
            max_dist: raw.max_dist,
            target_lufs: raw.target_lufs,
            true_peak_db: raw.true_peak_db,
            ogg_quality: raw.ogg_quality,
        })
        .collect())
}

/// Top-level LinkerMod-SE v2.1.1 loose mod pack specification (zero FastFile build).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoosePackSpec {
    #[serde(alias = "modName", alias = "name")]
    pub mod_name: String,
    #[serde(default = "default_author")]
    pub author: String,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(
        default = "default_lmse_min_version",
        alias = "lmseMinVersion",
        alias = "min_lmse_version",
        alias = "minLmseVersion"
    )]
    pub lmse_min_version: String,
    #[serde(default)]
    pub textures: Vec<LooseTextureSpec>,
    #[serde(default, alias = "animatedImages")]
    pub animated_images: Vec<LooseFlipbookSpec>,
    #[serde(
        default,
        alias = "weaponProfiles",
        deserialize_with = "deserialize_weapon_profiles"
    )]
    pub weapon_profiles: Vec<WeaponProfileInput>,
    #[serde(
        default,
        alias = "soundOverrides",
        deserialize_with = "deserialize_sound_overrides"
    )]
    pub sound_overrides: Vec<SoundOverrideSpec>,
    #[serde(default, alias = "musicGroups")]
    pub music_groups: Vec<LooseMusicGroupSpec>,
    #[serde(default)]
    pub fonts: Vec<LooseFontSpec>,
    #[serde(default = "default_true", alias = "generateGscBootstrap")]
    pub generate_gsc_bootstrap: bool,
    #[serde(default = "default_true", alias = "generateGscppBootstrap")]
    pub generate_gscpp_bootstrap: bool,
}

impl Default for LoosePackSpec {
    fn default() -> Self {
        Self {
            mod_name: "af_loose_mod".to_string(),
            author: default_author(),
            version: default_version(),
            description: String::new(),
            lmse_min_version: default_lmse_min_version(),
            textures: Vec::new(),
            animated_images: Vec::new(),
            weapon_profiles: Vec::new(),
            sound_overrides: Vec::new(),
            music_groups: Vec::new(),
            fonts: Vec::new(),
            generate_gsc_bootstrap: true,
            generate_gscpp_bootstrap: true,
        }
    }
}

/// Output entry written into `se_textures.json` for a static texture set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LooseTextureManifestEntry {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_gfx_image: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon_camo_target: Option<String>,
    pub diffuse_rel_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal_rel_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub specular_rel_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roughness_rel_path: Option<String>,
    pub width: u32,
    pub height: u32,
    pub output_format: String,
    pub gsc_calls: Vec<String>,
}

/// Output entry written into `se_textures.json` for an animated flipbook texture.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LooseAnimatedImageEntry {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_gfx_image: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay_id: Option<String>,
    pub rel_sheet_path: String,
    pub meta_rel_path: String,
    pub cols: u32,
    pub rows: u32,
    pub fps: f32,
    pub frame_count: u32,
    pub sheet_width: u32,
    pub sheet_height: u32,
    pub gsc_call: String,
}

/// Complete `se_textures.json` manifest written for loose packs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LooseTexturesManifest {
    pub textures: Vec<LooseTextureManifestEntry>,
    pub animated_images: Vec<LooseAnimatedImageEntry>,
}

/// Output entry written into `se_fonts.json` for a validated SFNT font.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LooseFontManifestEntry {
    pub font_id: String,
    pub rel_path: String,
    pub pixel_size: u32,
    pub glyph_preset: String,
    pub audit: FontFileAudit,
    pub gsc_call: String,
}

/// Complete `se_fonts.json` manifest written for loose packs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LooseFontsManifest {
    pub count: usize,
    pub fonts: Vec<LooseFontManifestEntry>,
}

/// LinkerMod-SE v2.1.1 loose mod `lmse.json` schema (`format_version: 2`, `zones: []`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LooseLmseManifest {
    pub format_version: u32,
    pub name: String,
    pub author: String,
    pub version: String,
    pub description: String,
    pub min_lmse_version: String,
    pub zones: Vec<String>,
    pub pool_requests: BTreeMap<String, u32>,
    pub autoload_scripts: Vec<String>,
    pub plugins: Vec<String>,
}

/// Complete build receipt written to `<out_dir>/loose_build_receipt.json` and returned by
/// `build_loose_pack_pipeline`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoosePackReceipt {
    pub ok: bool,
    pub out_dir: String,
    pub mod_name: String,
    pub lmse_manifest_path: String,
    pub textures_count: usize,
    pub weapon_profiles_count: usize,
    pub sound_overrides_count: usize,
    pub flipbooks_count: usize,
    pub music_groups_count: usize,
    pub fonts_count: usize,
    pub fast_files_created: usize,
    pub generated_files: Vec<String>,
    pub gsc_bootstrap_snippet: String,
    pub gscpp_bootstrap_snippet: String,
    pub image_audits: Vec<ImageFileAudit>,
    pub warnings: Vec<String>,
}

fn normalize_path_str(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn resolve_input_path(path: &Path, spec_base_dir: Option<&Path>) -> PathBuf {
    if path.is_absolute() || path.exists() {
        return path.to_path_buf();
    }
    if let Some(base) = spec_base_dir {
        return base.join(path);
    }
    path.to_path_buf()
}

fn validate_safe_ident(label: &str, raw: &str) -> AfResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(AfError::validation(format!(
            "{label} must be 1..=128 characters (got '{raw}')"
        )));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(AfError::validation(format!(
            "{label} '{trimmed}' contains invalid characters (allowed: ASCII letters, digits, '_', '-')"
        )));
    }
    Ok(trimmed.to_string())
}

fn parse_dds_pixel_format(raw: &str) -> AfResult<AfPixelFormat> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "dxt1" | "bc1" => Ok(AfPixelFormat::Dxt1),
        "dxt3" | "bc2" => Ok(AfPixelFormat::Dxt3),
        "dxt5" | "bc3" | "" => Ok(AfPixelFormat::Dxt5),
        "bc5" | "dxn" | "ati2" => Ok(AfPixelFormat::Bc5),
        "bgra8" | "rgba8" | "argb8" | "uncompressed" => Ok(AfPixelFormat::Bgra8),
        other => Err(AfError::validation(format!(
            "unsupported dds_format '{other}' (expected dxt1, dxt3, dxt5, bc5, or bgra8)"
        ))),
    }
}

fn load_loose_image(path: &Path) -> AfResult<RgbaImageBuf> {
    if !path.is_file() {
        return Err(AfError::invalid_input(format!(
            "texture source file does not exist: '{}'",
            path.display()
        )));
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "dds" => {
            let bytes = fs::read(path)?;
            let (rgba, _has_alpha) = decode_dds_mip0_to_rgba(&bytes)?;
            Ok(rgba)
        }
        "iwi" => {
            let bytes = fs::read(path)?;
            let (rgba, _ver, _fmt) = decode_iwi_mip0_to_rgba(&bytes)?;
            Ok(rgba)
        }
        _ => RgbaImageBuf::from_file(path),
    }
}

fn write_loose_image(
    out_path: &Path,
    img: &RgbaImageBuf,
    output_format: &str,
    dds_format: AfPixelFormat,
    is_normal: bool,
) -> AfResult<()> {
    match output_format {
        "png" => img.save_png(out_path),
        "dds" => {
            let fmt = if is_normal && dds_format == AfPixelFormat::Dxt1 {
                AfPixelFormat::Dxt5
            } else {
                dds_format
            };
            write_dds_file(out_path, img, fmt, true, is_normal)?;
            Ok(())
        }
        other => Err(AfError::validation(format!(
            "unsupported texture output_format '{other}' (expected 'png' or 'dds')"
        ))),
    }
}

fn escape_gsc_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn parse_flipbook_loop_mode(mode: &str, blend_frames: u32) -> AfResult<FlipbookLoopMode> {
    match mode.trim().to_ascii_lowercase().replace('-', "_").as_str() {
        "trim" | "" => Ok(FlipbookLoopMode::Trim),
        "ping_pong" | "pingpong" => Ok(FlipbookLoopMode::PingPong),
        "crossfade" => Ok(FlipbookLoopMode::Crossfade {
            blend_frames: blend_frames.max(1),
        }),
        other => Err(AfError::validation(format!(
            "unsupported flipbook loop_mode '{other}' (expected 'trim', 'ping_pong', or 'crossfade')"
        ))),
    }
}

struct BootstrapInputs<'a> {
    mod_name: &'a str,
    version: &'a str,
    textures: &'a [LooseTextureManifestEntry],
    animated_images: &'a [LooseAnimatedImageEntry],
    weapon_profiles: Option<&'a WeaponProfilesReceipt>,
    sound_overrides: Option<&'a SoundOverridesReceipt>,
    music_groups: &'a [MusicGroupReceipt],
    fonts: &'a [LooseFontManifestEntry],
}

fn push_chunked_gsc_helpers(
    lines: &mut Vec<String>,
    base_fn_name: &str,
    calls: &[String],
) -> Vec<String> {
    if calls.is_empty() {
        return Vec::new();
    }
    let mut fn_names = Vec::new();
    for (chunk_idx, chunk) in calls.chunks(MAX_CALLS_PER_GSC_HELPER).enumerate() {
        let fn_name = if calls.len() <= MAX_CALLS_PER_GSC_HELPER {
            base_fn_name.to_string()
        } else {
            format!("{base_fn_name}_{chunk_idx}")
        };
        lines.push(format!("{fn_name}()"));
        lines.push("{".to_string());
        for call in chunk {
            lines.push(format!("\t{call}"));
        }
        lines.push("}".to_string());
        lines.push(String::new());
        fn_names.push(fn_name);
    }
    fn_names
}

fn generate_gsc_bootstrap(inputs: &BootstrapInputs<'_>) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "// Auto-generated by CoD-AssetForge for loose mod '{}' v{} (LinkerMod-SE v2.1.1)",
        inputs.mod_name, inputs.version
    ));
    lines.push("// Zero FastFile build required; every function stays strictly <= 96 locals.".to_string());
    lines.push(String::new());

    let mut texture_calls = Vec::new();
    for tex in inputs.textures {
        texture_calls.extend(tex.gsc_calls.iter().cloned());
    }
    for anim in inputs.animated_images {
        texture_calls.push(anim.gsc_call.clone());
    }

    let mut weapon_register_calls = Vec::new();
    let mut weapon_apply_calls = Vec::new();
    if let Some(wp) = inputs.weapon_profiles {
        for entry in &wp.profiles {
            let compact =
                serde_json::to_string(&entry.override_spec).unwrap_or_else(|_| "{}".into());
            let escaped = escape_gsc_string(&compact);
            weapon_register_calls.push(format!(
                "SE_CreateWeaponProfile(\"{}\", \"{}\");",
                entry.profile_id, escaped
            ));
            if let Some(ref base) = entry.base_weapon {
                weapon_register_calls.push(format!(
                    "// Disk override alternative: SE_LoadWeaponOverride(\"{}\", \"{}\");",
                    base, entry.override_rel_path
                ));
            }
            let target_weapon = entry
                .base_weapon
                .as_deref()
                .unwrap_or(entry.profile_id.as_str());
            weapon_apply_calls.push(format!(
                "player SE_ApplyWeaponProfile(\"{target_weapon}\", \"{}\");",
                entry.profile_id
            ));
        }
    }

    let mut sound_calls = Vec::new();
    if let Some(so) = inputs.sound_overrides {
        for entry in &so.entries {
            sound_calls.push(entry.gsc_call.clone());
        }
    }

    let mut music_calls = Vec::new();
    for grp in inputs.music_groups {
        music_calls.push(grp.snippets.gsc_create_group.clone());
    }

    let mut font_calls = Vec::new();
    for font in inputs.fonts {
        font_calls.push(font.gsc_call.clone());
    }

    let mut helper_body = Vec::new();
    let mut init_invocations = Vec::new();

    for fn_name in push_chunked_gsc_helpers(&mut helper_body, "af_loose_register_textures", &texture_calls) {
        init_invocations.push(format!("{fn_name}();"));
    }
    for fn_name in push_chunked_gsc_helpers(&mut helper_body, "af_loose_register_weapons", &weapon_register_calls) {
        init_invocations.push(format!("{fn_name}();"));
    }
    for fn_name in push_chunked_gsc_helpers(&mut helper_body, "af_loose_register_sounds", &sound_calls) {
        init_invocations.push(format!("{fn_name}();"));
    }
    for fn_name in push_chunked_gsc_helpers(&mut helper_body, "af_loose_register_music", &music_calls) {
        init_invocations.push(format!("{fn_name}();"));
    }
    for fn_name in push_chunked_gsc_helpers(&mut helper_body, "af_loose_register_fonts", &font_calls) {
        init_invocations.push(format!("{fn_name}();"));
    }

    lines.push("af_loose_init()".to_string());
    lines.push("{".to_string());
    if init_invocations.is_empty() {
        lines.push("\t// No loose assets configured in this specification.".to_string());
    } else {
        for inv in &init_invocations {
            lines.push(format!("\t{inv}"));
        }
    }
    lines.push("}".to_string());
    lines.push(String::new());

    if !weapon_apply_calls.is_empty() {
        lines.push("af_loose_apply_weapon_profiles(player)".to_string());
        lines.push("{".to_string());
        for call in &weapon_apply_calls {
            lines.push(format!("\t{call}"));
        }
        lines.push("}".to_string());
        lines.push(String::new());
    }

    lines.extend(helper_body);
    lines.join("\n")
}

fn generate_gscpp_bootstrap(inputs: &BootstrapInputs<'_>) -> String {
    let ns_name = sanitize_asset_id(inputs.mod_name);
    let mut lines = Vec::new();
    lines.push(format!(
        "// Auto-generated by CoD-AssetForge for loose mod '{}' v{} (LinkerMod-SE v2.1.1)",
        inputs.mod_name, inputs.version
    ));
    lines.push("// Zero FastFile build required; every function stays strictly <= 96 locals.".to_string());
    lines.push(format!("namespace af_loose_{ns_name} {{"));

    let mut init_calls = Vec::new();

    if !inputs.textures.is_empty() || !inputs.animated_images.is_empty() {
        init_calls.push("register_textures();");
        lines.push("\tvoid register_textures() {".to_string());
        for tex in inputs.textures {
            for call in &tex.gsc_calls {
                lines.push(format!("\t\t{call}"));
            }
        }
        for anim in inputs.animated_images {
            lines.push(format!("\t\t{}", anim.gsc_call));
        }
        lines.push("\t}".to_string());
        lines.push(String::new());
    }

    if let Some(wp) = inputs.weapon_profiles {
        if !wp.profiles.is_empty() {
            init_calls.push("register_weapons();");
            lines.push("\tvoid register_weapons() {".to_string());
            for entry in &wp.profiles {
                let compact =
                    serde_json::to_string(&entry.override_spec).unwrap_or_else(|_| "{}".into());
                let escaped = escape_gsc_string(&compact);
                lines.push(format!(
                    "\t\tSE_CreateWeaponProfile(\"{}\", \"{}\");",
                    entry.profile_id, escaped
                ));
                if let Some(ref base) = entry.base_weapon {
                    lines.push(format!(
                        "\t\t// Disk override alternative: SE_LoadWeaponOverride(\"{}\", \"{}\");",
                        base, entry.override_rel_path
                    ));
                }
            }
            lines.push("\t}".to_string());
            lines.push(String::new());

            lines.push("\tvoid apply_weapon_profiles(entity player) {".to_string());
            for entry in &wp.profiles {
                let target_weapon = entry
                    .base_weapon
                    .as_deref()
                    .unwrap_or(entry.profile_id.as_str());
                lines.push(format!(
                    "\t\tplayer SE_ApplyWeaponProfile(\"{target_weapon}\", \"{}\");",
                    entry.profile_id
                ));
            }
            lines.push("\t}".to_string());
            lines.push(String::new());
        }
    }

    if let Some(so) = inputs.sound_overrides {
        if !so.entries.is_empty() {
            init_calls.push("register_sounds();");
            lines.push("\tvoid register_sounds() {".to_string());
            for entry in &so.entries {
                lines.push(format!("\t\t{}", entry.gsc_call));
            }
            lines.push("\t}".to_string());
            lines.push(String::new());
        }
    }

    if !inputs.music_groups.is_empty() {
        init_calls.push("register_music();");
        lines.push("\tvoid register_music() {".to_string());
        for grp in inputs.music_groups {
            lines.push(format!("\t\t{}", grp.snippets.gsc_create_group));
        }
        lines.push("\t}".to_string());
        lines.push(String::new());
    }

    if !inputs.fonts.is_empty() {
        init_calls.push("register_fonts();");
        lines.push("\tvoid register_fonts() {".to_string());
        for font in inputs.fonts {
            lines.push(format!("\t\t{}", font.gsc_call));
        }
        lines.push("\t}".to_string());
        lines.push(String::new());
    }

    lines.push("\tvoid init() {".to_string());
    if init_calls.is_empty() {
        lines.push("\t\t// No loose assets configured in this specification.".to_string());
    } else {
        for call in init_calls {
            lines.push(format!("\t\t{call}"));
        }
    }
    lines.push("\t}".to_string());
    lines.push("}".to_string());
    lines.push(String::new());
    lines.join("\n")
}

/// Build a complete LinkerMod-SE v2.1.1 loose asset mod package with ZERO OAT `.ff` compilation.
pub fn build_loose_pack_pipeline(
    spec: &LoosePackSpec,
    spec_base_dir: Option<&Path>,
    out_dir: &Path,
    registry: &ToolRegistry,
) -> AfResult<LoosePackReceipt> {
    let mod_name = spec.mod_name.trim();
    if mod_name.is_empty() {
        return Err(AfError::validation(
            "LoosePackSpec.mod_name must not be empty",
        ));
    }
    let version = if spec.version.trim().is_empty() {
        default_version()
    } else {
        spec.version.trim().to_string()
    };
    let min_lmse_version = if spec.lmse_min_version.trim().is_empty() {
        default_lmse_min_version()
    } else {
        spec.lmse_min_version.trim().to_string()
    };

    fs::create_dir_all(out_dir)?;

    let mut generated_files: Vec<String> = Vec::new();
    let mut image_audits: Vec<ImageFileAudit> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    // 1. Textures (PNG/DDS + optional derived normal & spec/roughness maps)
    let mut texture_entries: Vec<LooseTextureManifestEntry> = Vec::new();
    let mut texture_rel_by_id: HashMap<String, String> = HashMap::new();
    let mut seen_tex_ids: HashSet<String> = HashSet::new();

    if !spec.textures.is_empty() {
        let textures_dir = out_dir.join("textures");
        fs::create_dir_all(&textures_dir)?;

        for tex in &spec.textures {
            let id = validate_safe_ident("texture id", &tex.id)?;
            if !seen_tex_ids.insert(id.to_ascii_lowercase()) {
                return Err(AfError::validation(format!(
                    "duplicate loose texture id '{id}'"
                )));
            }

            let out_fmt = tex.output_format.trim().to_ascii_lowercase();
            let out_ext = match out_fmt.as_str() {
                "png" | "" => "png",
                "dds" => "dds",
                other => {
                    return Err(AfError::validation(format!(
                        "texture '{id}' has unsupported output_format '{other}' (expected 'png' or 'dds')"
                    )));
                }
            };
            let dds_fmt = parse_dds_pixel_format(&tex.dds_format)?;

            let diffuse_src = resolve_input_path(&tex.source_diffuse, spec_base_dir);
            let mut diffuse = load_loose_image(&diffuse_src)?;

            // Audit source diffuse via af_materials::audit_image_file.
            let audit_opts = ImageAuditOptions {
                mode: if tex.is_icon {
                    ImageAuditMode::Icon
                } else if tex.check_seamless {
                    ImageAuditMode::Tileable
                } else {
                    ImageAuditMode::Texture
                },
                expect_alpha: Some(tex.is_icon),
                check_seamless: Some(tex.check_seamless),
                ..Default::default()
            };
            let audit = audit_image_file(&diffuse_src, &audit_opts)?;
            for issue in &audit.issues {
                warnings.push(format!(
                    "texture '{id}' audit [{}]: {}",
                    issue.code, issue.message
                ));
            }
            image_audits.push(audit);

            if tex.force_pow2 {
                diffuse = diffuse.resize_to_pow2(MAX_IMAGE_DIM, false)?;
            }

            let diffuse_rel = format!("textures/{id}.{out_ext}");
            let diffuse_out = out_dir.join(&diffuse_rel);
            write_loose_image(&diffuse_out, &diffuse, out_ext, dds_fmt, false)?;
            generated_files.push(diffuse_rel.clone());
            texture_rel_by_id.insert(id.to_ascii_lowercase(), diffuse_rel.clone());

            let base_roughness = (0.55 + tex.roughness_bias.unwrap_or(0.0)).clamp(0.04, 0.98);
            let derive_opts = PbrDeriveOptions {
                normal_strength: tex.normal_strength,
                opengl_y: tex.opengl_normal,
                tileable: tex.check_seamless || !tex.is_icon,
                base_roughness,
                kernel: NormalDeriveKernel::Scharr,
            };

            // Normal map (provided or derived)
            let normal_rel = if let Some(ref src_n) = tex.source_normal {
                let resolved_n = resolve_input_path(src_n, spec_base_dir);
                let mut normal_img = load_loose_image(&resolved_n)?;
                if tex.force_pow2 {
                    normal_img = normal_img.resize_to_pow2(MAX_IMAGE_DIM, true)?;
                }
                let rel = format!("textures/{id}_n.{out_ext}");
                write_loose_image(&out_dir.join(&rel), &normal_img, out_ext, dds_fmt, true)?;
                generated_files.push(rel.clone());
                Some(rel)
            } else if tex.derive_normal {
                let derived_n = derive_normal_from_diffuse(&diffuse, &derive_opts);
                let rel = format!("textures/{id}_n.{out_ext}");
                write_loose_image(&out_dir.join(&rel), &derived_n, out_ext, dds_fmt, true)?;
                generated_files.push(rel.clone());
                Some(rel)
            } else {
                None
            };

            // Specular & roughness maps (provided or derived)
            let derived_sr = if tex.derive_spec_roughness
                && (tex.source_specular.is_none() || tex.source_roughness.is_none())
            {
                Some(derive_specular_and_roughness_from_diffuse(
                    &diffuse,
                    &derive_opts,
                ))
            } else {
                None
            };

            let specular_rel = if let Some(ref src_s) = tex.source_specular {
                let resolved_s = resolve_input_path(src_s, spec_base_dir);
                let mut spec_img = load_loose_image(&resolved_s)?;
                if tex.force_pow2 {
                    spec_img = spec_img.resize_to_pow2(MAX_IMAGE_DIM, false)?;
                }
                let rel = format!("textures/{id}_s.{out_ext}");
                write_loose_image(&out_dir.join(&rel), &spec_img, out_ext, dds_fmt, false)?;
                generated_files.push(rel.clone());
                Some(rel)
            } else if let Some((ref derived_s, _)) = derived_sr {
                let rel = format!("textures/{id}_s.{out_ext}");
                write_loose_image(&out_dir.join(&rel), derived_s, out_ext, dds_fmt, false)?;
                generated_files.push(rel.clone());
                Some(rel)
            } else {
                None
            };

            let roughness_rel = if let Some(ref src_r) = tex.source_roughness {
                let resolved_r = resolve_input_path(src_r, spec_base_dir);
                let mut rough_img = load_loose_image(&resolved_r)?;
                if tex.force_pow2 {
                    rough_img = rough_img.resize_to_pow2(MAX_IMAGE_DIM, false)?;
                }
                let rel = format!("textures/{id}_r.{out_ext}");
                write_loose_image(&out_dir.join(&rel), &rough_img, out_ext, dds_fmt, false)?;
                generated_files.push(rel.clone());
                Some(rel)
            } else if let Some((_, ref derived_r)) = derived_sr {
                let rel = format!("textures/{id}_r.{out_ext}");
                write_loose_image(&out_dir.join(&rel), derived_r, out_ext, dds_fmt, false)?;
                generated_files.push(rel.clone());
                Some(rel)
            } else {
                None
            };

            let mut gsc_calls = Vec::new();
            if let Some(ref target_img) = tex.target_gfx_image {
                let t = target_img.trim();
                if !t.is_empty() {
                    gsc_calls.push(format!("SE_LoadImage(\"{t}\", \"{diffuse_rel}\");"));
                }
            }
            if let Some(ref camo_target) = tex.weapon_camo_target {
                let c = camo_target.trim();
                if !c.is_empty() {
                    gsc_calls.push(format!("SE_SetWeaponCamo(\"{c}\", \"{diffuse_rel}\");"));
                }
            }
            if gsc_calls.is_empty() {
                gsc_calls.push(format!("SE_LoadImage(\"{id}\", \"{diffuse_rel}\");"));
            }

            texture_entries.push(LooseTextureManifestEntry {
                id,
                target_gfx_image: tex.target_gfx_image.clone(),
                weapon_camo_target: tex.weapon_camo_target.clone(),
                diffuse_rel_path: diffuse_rel,
                normal_rel_path: normal_rel,
                specular_rel_path: specular_rel,
                roughness_rel_path: roughness_rel,
                width: diffuse.width,
                height: diffuse.height,
                output_format: out_ext.to_string(),
                gsc_calls,
            });
        }
    }

    // 2. Animated Images / Flipbooks
    let mut animated_entries: Vec<LooseAnimatedImageEntry> = Vec::new();
    let mut seen_flipbook_ids: HashSet<String> = HashSet::new();

    if !spec.animated_images.is_empty() {
        let flipbooks_dir = out_dir.join("textures").join("flipbooks");
        fs::create_dir_all(&flipbooks_dir)?;

        for fb in &spec.animated_images {
            let id = validate_safe_ident("animated image id", &fb.id)?;
            if !seen_flipbook_ids.insert(id.to_ascii_lowercase()) {
                return Err(AfError::validation(format!(
                    "duplicate animated image id '{id}'"
                )));
            }

            let resolved_input = resolve_input_path(&fb.input, spec_base_dir);
            let ffmpeg_exe = if resolved_input.is_dir() {
                registry
                    .ffmpeg
                    .path
                    .as_deref()
                    .unwrap_or_else(|| Path::new(""))
            } else {
                registry.require_ffmpeg()?
            };

            let rel_sheet_path = format!("textures/flipbooks/{id}.png");
            let meta_rel_path = format!("textures/flipbooks/{id}.flipbook.json");
            let loop_mode = parse_flipbook_loop_mode(&fb.loop_mode, fb.blend_frames)?;

            let fb_opts = VideoToFlipbookOptions {
                input: resolved_input,
                output_sheet: out_dir.join(&rel_sheet_path),
                output_meta_json: Some(out_dir.join(&meta_rel_path)),
                target_gfx_image: fb
                    .target_gfx_image
                    .clone()
                    .or_else(|| Some(id.clone())),
                overlay_id: fb.overlay_id.clone(),
                rel_sheet_path: Some(rel_sheet_path.clone()),
                cols: fb.cols,
                rows: fb.rows,
                fps: fb.fps,
                tile_size: fb.tile_size,
                loop_mode,
                max_sheet_dim: 4096,
            };

            let fb_receipt: FlipbookReceipt = build_video_flipbook(ffmpeg_exe, &fb_opts)?;
            generated_files.push(rel_sheet_path.clone());
            generated_files.push(meta_rel_path.clone());

            animated_entries.push(LooseAnimatedImageEntry {
                id,
                target_gfx_image: fb.target_gfx_image.clone(),
                overlay_id: fb.overlay_id.clone(),
                rel_sheet_path,
                meta_rel_path,
                cols: fb_receipt.cols,
                rows: fb_receipt.rows,
                fps: fb_receipt.fps,
                frame_count: fb_receipt.frame_count,
                sheet_width: fb_receipt.sheet_width,
                sheet_height: fb_receipt.sheet_height,
                gsc_call: fb_receipt.snippets.gsc_animated_image,
            });
        }
    }

    if !texture_entries.is_empty() || !animated_entries.is_empty() {
        let tex_manifest = LooseTexturesManifest {
            textures: texture_entries.clone(),
            animated_images: animated_entries.clone(),
        };
        let tex_manifest_path = out_dir.join("se_textures.json");
        fs::write(
            &tex_manifest_path,
            serde_json::to_string_pretty(&tex_manifest)? + "\n",
        )?;
        generated_files.push("se_textures.json".to_string());
    }

    // 3. Weapon Profiles
    let weapon_receipt: Option<WeaponProfilesReceipt> = if !spec.weapon_profiles.is_empty() {
        let mut resolved_profiles = Vec::with_capacity(spec.weapon_profiles.len());
        for wp in &spec.weapon_profiles {
            let mut cloned = wp.clone();
            if let Some(ref wf_path) = cloned.weaponfile_path {
                cloned.weaponfile_path = Some(resolve_input_path(wf_path, spec_base_dir));
            }
            if let Some(ref camo) = cloned.camo_path {
                if let Some(resolved_rel) = texture_rel_by_id.get(&camo.trim().to_ascii_lowercase())
                {
                    cloned.camo_path = Some(resolved_rel.clone());
                }
            }
            resolved_profiles.push(cloned);
        }

        let receipt = build_weapon_profiles(out_dir, &resolved_profiles)?;
        for entry in &receipt.profiles {
            generated_files.push(entry.override_rel_path.clone());
        }
        generated_files.push("se_weapon_profiles.json".to_string());
        Some(receipt)
    } else {
        None
    };

    // 4. Sound Overrides
    let sound_receipt: Option<SoundOverridesReceipt> = if !spec.sound_overrides.is_empty() {
        let ffmpeg = registry.require_ffmpeg()?;
        let ffprobe = registry
            .ffprobe
            .path
            .as_deref()
            .unwrap_or_else(|| Path::new(""));
        let mut resolved_overrides = Vec::with_capacity(spec.sound_overrides.len());
        for so in &spec.sound_overrides {
            let mut cloned = so.clone();
            cloned.source_audio = resolve_input_path(&so.source_audio, spec_base_dir);
            resolved_overrides.push(cloned);
        }

        let receipt = build_sound_overrides(ffmpeg, ffprobe, out_dir, &resolved_overrides)?;
        for entry in &receipt.entries {
            generated_files.push(entry.rel_path.clone());
        }
        generated_files.push("se_sound_overrides.json".to_string());
        Some(receipt)
    } else {
        None
    };

    // 5. Music Groups
    let mut music_receipts: Vec<MusicGroupReceipt> = Vec::new();
    if !spec.music_groups.is_empty() {
        let ffmpeg = registry.require_ffmpeg()?;
        let ffprobe = registry
            .ffprobe
            .path
            .as_deref()
            .unwrap_or_else(|| Path::new(""));
        let mut seen_groups: HashSet<String> = HashSet::new();

        for grp in &spec.music_groups {
            let group_id = validate_safe_ident("music group_id", &grp.group_id)?;
            if !seen_groups.insert(group_id.to_ascii_lowercase()) {
                return Err(AfError::validation(format!(
                    "duplicate music group_id '{group_id}'"
                )));
            }

            let stems: Vec<MusicStemInput> = if !grp.stems.is_empty() {
                grp.stems
                    .iter()
                    .map(|s| MusicStemInput {
                        name: s.name.clone(),
                        input_path: resolve_input_path(&s.input_path, spec_base_dir),
                        gain_db: s.gain_db,
                    })
                    .collect()
            } else {
                let default_gain_db = grp
                    .volume
                    .filter(|&v| v.is_finite() && v > 0.0)
                    .map(|v| (20.0 * v.log10()).clamp(-60.0, 24.0))
                    .unwrap_or(0.0);
                let mut used_stem_names: HashSet<String> = HashSet::new();
                grp.tracks
                    .iter()
                    .enumerate()
                    .map(|(idx, track_path)| {
                        let resolved = resolve_input_path(track_path, spec_base_dir);
                        let raw_stem = resolved
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .map(sanitize_asset_id)
                            .unwrap_or_else(|| format!("track_{idx}"));
                        let mut stem_name = raw_stem;
                        if !used_stem_names.insert(stem_name.to_ascii_lowercase()) {
                            stem_name = format!("{stem_name}_{idx}");
                            used_stem_names.insert(stem_name.to_ascii_lowercase());
                        }
                        MusicStemInput {
                            name: stem_name,
                            input_path: resolved,
                            gain_db: default_gain_db,
                        }
                    })
                    .collect()
            };

            let rel_prefix = format!("audio/music/{group_id}");
            let group_out_dir = out_dir.join("audio").join("music").join(&group_id);
            let opts = MusicStemsOptions {
                group_id: group_id.clone(),
                stems,
                out_dir: group_out_dir,
                rel_audio_prefix: rel_prefix,
                sample_rate: grp.sample_rate,
                target_lufs: grp.target_lufs,
                true_peak_db: grp.true_peak_db,
                loop_fade_ms: grp.loop_fade_ms,
                align_mode: grp.align_mode,
                ogg_quality: grp.ogg_quality,
                loop_enabled: grp.loop_enabled,
            };

            let receipt = build_music_stems(ffmpeg, ffprobe, &opts)?;
            for stem in &receipt.stems {
                generated_files.push(stem.rel_path.clone());
            }
            generated_files.push(format!("audio/music/{group_id}/music_group.json"));
            music_receipts.push(receipt);
        }
    }

    // 6. Fonts (strict SFNT validation via audit_font_file)
    let mut font_entries: Vec<LooseFontManifestEntry> = Vec::new();
    if !spec.fonts.is_empty() {
        let fonts_dir = out_dir.join("fonts");
        fs::create_dir_all(&fonts_dir)?;
        let mut seen_font_ids: HashSet<String> = HashSet::new();

        for font in &spec.fonts {
            let font_id = validate_safe_ident("font_id", &font.font_id)?;
            if !seen_font_ids.insert(font_id.to_ascii_lowercase()) {
                return Err(AfError::validation(format!(
                    "duplicate font_id '{font_id}'"
                )));
            }
            let src_font = resolve_input_path(&font.source_font, spec_base_dir);
            if !src_font.is_file() {
                return Err(AfError::invalid_input(format!(
                    "font '{font_id}' source file does not exist: '{}'",
                    src_font.display()
                )));
            }

            let audit = audit_font_file(&src_font)?;
            if !audit.passed {
                let summary = audit
                    .issues
                    .iter()
                    .map(|i| format!("[{}] {}", i.code, i.message))
                    .collect::<Vec<_>>()
                    .join("; ");
                return Err(AfError::validation(format!(
                    "font '{font_id}' failed SFNT validation ('{}'): {summary}",
                    src_font.display()
                )));
            }

            let ext = src_font
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .filter(|e| matches!(e.as_str(), "ttf" | "otf"))
                .unwrap_or_else(|| "ttf".to_string());
            let rel_path = format!("fonts/{font_id}.{ext}");
            let dst_font = out_dir.join(&rel_path);
            fs::copy(&src_font, &dst_font)?;
            generated_files.push(rel_path.clone());

            let pixel_size = font.pixel_size.clamp(8, 256);
            let glyph_preset = if font.glyph_preset.trim().is_empty() {
                default_font_glyph_preset()
            } else {
                font.glyph_preset.trim().to_string()
            };
            let gsc_call = format!("SE_LoadFont(\"{font_id}\", \"{rel_path}\", {pixel_size});");

            font_entries.push(LooseFontManifestEntry {
                font_id,
                rel_path,
                pixel_size,
                glyph_preset,
                audit,
                gsc_call,
            });
        }

        let fonts_manifest = LooseFontsManifest {
            count: font_entries.len(),
            fonts: font_entries.clone(),
        };
        let fonts_manifest_path = out_dir.join("se_fonts.json");
        fs::write(
            &fonts_manifest_path,
            serde_json::to_string_pretty(&fonts_manifest)? + "\n",
        )?;
        generated_files.push("se_fonts.json".to_string());
    }

    // 7. GSC & GSC++ Bootstrap Scripts
    let bootstrap_inputs = BootstrapInputs {
        mod_name,
        version: &version,
        textures: &texture_entries,
        animated_images: &animated_entries,
        weapon_profiles: weapon_receipt.as_ref(),
        sound_overrides: sound_receipt.as_ref(),
        music_groups: &music_receipts,
        fonts: &font_entries,
    };

    let gsc_bootstrap_snippet = if spec.generate_gsc_bootstrap {
        let script = generate_gsc_bootstrap(&bootstrap_inputs);
        let rel = "scripts/af_loose_bootstrap.gsc";
        let path = out_dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, &script)?;
        generated_files.push(rel.to_string());
        script
    } else {
        String::new()
    };

    let gscpp_bootstrap_snippet = if spec.generate_gscpp_bootstrap {
        let script = generate_gscpp_bootstrap(&bootstrap_inputs);
        let rel = "scripts/af_loose_bootstrap.gscpp";
        let path = out_dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, &script)?;
        generated_files.push(rel.to_string());
        script
    } else {
        String::new()
    };

    // 8. LinkerMod-SE v2.1.1 Manifest (lmse.json with format_version: 2, zones: [])
    let mut autoload_scripts = Vec::new();
    if spec.generate_gsc_bootstrap {
        let rel = "scripts/af_loose_bootstrap.gsc";
        validate_lmse_relative_path(rel, "autoload_scripts")?;
        autoload_scripts.push(rel.to_string());
    }

    let lmse_manifest = LooseLmseManifest {
        format_version: 2,
        name: mod_name.to_string(),
        author: spec.author.trim().to_string(),
        version,
        description: spec.description.trim().to_string(),
        min_lmse_version,
        zones: Vec::new(),
        pool_requests: BTreeMap::new(),
        autoload_scripts,
        plugins: Vec::new(),
    };
    let lmse_manifest_path = out_dir.join("lmse.json");
    fs::write(
        &lmse_manifest_path,
        serde_json::to_string_pretty(&lmse_manifest)? + "\n",
    )?;
    generated_files.push("lmse.json".to_string());
    generated_files.push("loose_build_receipt.json".to_string());

    let receipt = LoosePackReceipt {
        ok: true,
        out_dir: normalize_path_str(out_dir),
        mod_name: mod_name.to_string(),
        lmse_manifest_path: normalize_path_str(&lmse_manifest_path),
        textures_count: texture_entries.len(),
        weapon_profiles_count: weapon_receipt.as_ref().map_or(0, |r| r.count),
        sound_overrides_count: sound_receipt.as_ref().map_or(0, |r| r.count),
        flipbooks_count: animated_entries.len(),
        music_groups_count: music_receipts.len(),
        fonts_count: font_entries.len(),
        fast_files_created: 0,
        generated_files,
        gsc_bootstrap_snippet,
        gscpp_bootstrap_snippet,
        image_audits,
        warnings,
    };

    let receipt_path = out_dir.join("loose_build_receipt.json");
    fs::write(
        &receipt_path,
        serde_json::to_string_pretty(&receipt)? + "\n",
    )?;

    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lmse::LmseManifest;
    use af_core::AssetForgeConfig;
    use tempfile::tempdir;
    use walkdir::WalkDir;

    fn workspace_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
    }

    fn make_test_rgba(w: u32, h: u32) -> RgbaImageBuf {
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let r = ((x * 7 + y * 3) % 256) as u8;
                let g = ((x * 5 + y * 11) % 256) as u8;
                let b = ((x * 13 + y * 2) % 256) as u8;
                data.extend_from_slice(&[r, g, b, 255]);
            }
        }
        RgbaImageBuf::new(w, h, data).expect("rgba")
    }

    fn build_minimal_valid_ttf_bytes() -> Vec<u8> {
        let mut head = vec![0u8; 54];
        head[18..20].copy_from_slice(&1000u16.to_be_bytes()); // unitsPerEm = 1000

        let hhea = vec![0u8; 36];

        let mut maxp = vec![0u8; 6];
        maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        maxp[4..6].copy_from_slice(&64u16.to_be_bytes()); // numGlyphs = 64

        // cmap with 1 Windows Unicode BMP subtable (platform=3, encoding=1, offset=12)
        let mut cmap = Vec::new();
        cmap.extend_from_slice(&0u16.to_be_bytes()); // version
        cmap.extend_from_slice(&1u16.to_be_bytes()); // numTables
        cmap.extend_from_slice(&3u16.to_be_bytes()); // platformID = Windows
        cmap.extend_from_slice(&1u16.to_be_bytes()); // encodingID = Unicode BMP
        cmap.extend_from_slice(&12u32.to_be_bytes()); // subtable offset
        cmap.extend_from_slice(&[0u8; 4]); // minimal subtable bytes

        let glyf = vec![0u8; 8];
        let loca = vec![0u8; 8];

        let tables: [(&[u8; 4], &[u8]); 6] = [
            (b"cmap", &cmap),
            (b"glyf", &glyf),
            (b"head", &head),
            (b"hhea", &hhea),
            (b"loca", &loca),
            (b"maxp", &maxp),
        ];

        let num_tables = tables.len() as u16;
        let dir_size = 12 + tables.len() * 16;
        let mut out = Vec::new();
        // SFNT offset table (TrueType)
        out.extend_from_slice(&[0x00, 0x01, 0x00, 0x00]);
        out.extend_from_slice(&num_tables.to_be_bytes());
        out.extend_from_slice(&64u16.to_be_bytes()); // searchRange
        out.extend_from_slice(&2u16.to_be_bytes()); // entrySelector
        out.extend_from_slice(&32u16.to_be_bytes()); // rangeShift

        let mut cur_offset = dir_size as u32;
        for (tag, payload) in &tables {
            out.extend_from_slice(*tag);
            out.extend_from_slice(&0u32.to_be_bytes()); // checksum
            out.extend_from_slice(&cur_offset.to_be_bytes());
            out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            let padded = (payload.len() + 3) & !3;
            cur_offset += padded as u32;
        }
        for (_, payload) in &tables {
            out.extend_from_slice(payload);
            while out.len() % 4 != 0 {
                out.push(0);
            }
        }
        out
    }

    fn write_synth_wav(path: &Path, sample_rate: u32, duration_sec: f64, freq_hz: f64) {
        let frames = (sample_rate as f64 * duration_sec).round() as usize;
        let data_bytes = (frames * 2) as u32;
        let riff_size = data_bytes + 36;
        let mut buf = Vec::with_capacity(44 + data_bytes as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&riff_size.to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&1u16.to_le_bytes()); // mono
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        buf.extend_from_slice(&2u16.to_le_bytes());
        buf.extend_from_slice(&16u16.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..frames {
            let t = i as f64 / sample_rate as f64;
            let s = (2.0 * std::f64::consts::PI * freq_hz * t).sin() * 0.5;
            let q = (s * i16::MAX as f64).round() as i16;
            buf.extend_from_slice(&q.to_le_bytes());
        }
        fs::write(path, buf).expect("write wav");
    }

    #[test]
    fn test_deserialize_sample_loose_spec_verbatim() {
        let spec_path = workspace_root()
            .join("presets")
            .join("loose")
            .join("sample_loose_spec.json");
        let raw = fs::read_to_string(&spec_path).expect("read sample_loose_spec.json");
        let parsed: LoosePackSpec =
            serde_json::from_str(&raw).expect("LoosePackSpec must deserialize sample_loose_spec.json");

        assert_eq!(parsed.mod_name, "my_lmse_loose_mod");
        assert_eq!(parsed.author, "ModAuthor");
        assert_eq!(parsed.version, "1.0.0");
        assert_eq!(parsed.lmse_min_version, "2.1.1");
        assert_eq!(parsed.textures.len(), 1);
        assert_eq!(parsed.textures[0].id, "camo_custom_01");
        assert_eq!(
            parsed.textures[0].source_diffuse,
            PathBuf::from("textures/my_camo.png")
        );
        assert!(parsed.textures[0].derive_normal);
        assert!(parsed.textures[0].derive_spec_roughness);

        assert_eq!(parsed.weapon_profiles.len(), 1);
        assert_eq!(parsed.weapon_profiles[0].profile_id, "m1911_zm");
        assert_eq!(
            parsed.weapon_profiles[0].base_weapon.as_deref(),
            Some("m1911_zm")
        );
        assert_eq!(parsed.weapon_profiles[0].damage, Some(120));
        assert_eq!(parsed.weapon_profiles[0].fire_time_ms, Some(110));
        assert_eq!(parsed.weapon_profiles[0].reload_time_ms, Some(1450));

        assert_eq!(parsed.sound_overrides.len(), 1);
        assert_eq!(parsed.sound_overrides[0].alias, "wpn_m1911_fire_plr");
        assert_eq!(
            parsed.sound_overrides[0].source_audio,
            PathBuf::from("audio/my_fire.wav")
        );

        assert_eq!(parsed.animated_images.len(), 1);
        assert_eq!(parsed.animated_images[0].id, "camo_animated_pulse");
        assert_eq!(
            parsed.animated_images[0].input,
            PathBuf::from("textures/animated_pulse")
        );
        assert_eq!(parsed.animated_images[0].fps, 24.0);

        assert_eq!(parsed.music_groups.len(), 1);
        assert_eq!(parsed.music_groups[0].group_id, "round_start");
        assert_eq!(parsed.music_groups[0].tracks.len(), 2);

        assert_eq!(parsed.fonts.len(), 1);
        assert_eq!(parsed.fonts[0].font_id, "objectivefont");
        assert_eq!(parsed.fonts[0].pixel_size, 32);

        assert!(parsed.generate_gsc_bootstrap);
        assert!(parsed.generate_gscpp_bootstrap);
    }

    #[test]
    fn test_build_loose_pack_pipeline_end_to_end() {
        let dir = tempdir().expect("tempdir");
        let src_dir = dir.path().join("src_assets");
        let out_dir = dir.path().join("loose_out");
        fs::create_dir_all(src_dir.join("frames")).expect("mkdir frames");

        // 1. Synthetic diffuse PNG (non-pow2 to test force_pow2) + DDS test texture
        let diffuse_path = src_dir.join("camo_albedo.png");
        make_test_rgba(48, 48).save_png(&diffuse_path).expect("save diffuse");
        let dds_src_path = src_dir.join("metal_albedo.png");
        make_test_rgba(32, 32).save_png(&dds_src_path).expect("save metal");

        // 2. Synthetic flipbook frames directory (4 frames for 2x2 grid)
        for i in 0..4u32 {
            let f_path = src_dir.join("frames").join(format!("frame_{i:02}.png"));
            make_test_rgba(32, 32).save_png(&f_path).expect("save frame");
        }

        // 3. Synthetic WEAPONFILE
        let wf_path = src_dir.join("m1911_base.weapon");
        fs::write(
            &wf_path,
            "WEAPONFILE\\displayName\\M1911 Base\\damage\\80\\minDamage\\40\\clipSize\\8\\maxAmmo\\80\\fireTime\\0.13\\reloadTime\\1.6",
        )
        .expect("write weaponfile");

        // 4. Synthetic WAV for sound override + music stems
        let fire_wav = src_dir.join("fire.wav");
        write_synth_wav(&fire_wav, 44_100, 0.25, 440.0);
        let stem_a = src_dir.join("stem_a.wav");
        let stem_b = src_dir.join("stem_b.wav");
        write_synth_wav(&stem_a, 44_100, 0.30, 220.0);
        write_synth_wav(&stem_b, 48_000, 0.35, 330.0);

        // 5. Synthetic valid SFNT .ttf font
        let font_path = src_dir.join("hud_custom.ttf");
        fs::write(&font_path, build_minimal_valid_ttf_bytes()).expect("write ttf");

        let reg = ToolRegistry::discover(&AssetForgeConfig::default());
        let has_ffmpeg = reg.require_ffmpeg().is_ok();

        let spec = LoosePackSpec {
            mod_name: "test_loose_pack".to_string(),
            author: "UnitTester".to_string(),
            version: "1.1.0".to_string(),
            description: "Synthetic end-to-end loose pack test".to_string(),
            lmse_min_version: "2.1.1".to_string(),
            textures: vec![
                LooseTextureSpec {
                    id: "camo_neon".to_string(),
                    target_gfx_image: Some("camo_stock_01_c".to_string()),
                    weapon_camo_target: Some("m1911_zm".to_string()),
                    source_diffuse: PathBuf::from("camo_albedo.png"),
                    derive_normal: true,
                    derive_spec_roughness: true,
                    output_format: "png".to_string(),
                    force_pow2: true,
                    ..Default::default()
                },
                LooseTextureSpec {
                    id: "metal_dds".to_string(),
                    source_diffuse: PathBuf::from("metal_albedo.png"),
                    derive_normal: true,
                    output_format: "dds".to_string(),
                    dds_format: "dxt5".to_string(),
                    ..Default::default()
                },
            ],
            animated_images: vec![LooseFlipbookSpec {
                id: "pulse_anim".to_string(),
                input: PathBuf::from("frames"),
                target_gfx_image: Some("camo_pulse_c".to_string()),
                overlay_id: Some("pulse_hud".to_string()),
                cols: 2,
                rows: 2,
                fps: 12.0,
                tile_size: 32,
                loop_mode: "ping_pong".to_string(),
                blend_frames: 0,
            }],
            weapon_profiles: vec![WeaponProfileInput {
                profile_id: "m1911_custom".to_string(),
                base_weapon: Some("m1911_zm".to_string()),
                weaponfile_path: Some(PathBuf::from("m1911_base.weapon")),
                damage: Some(150),
                camo_path: Some("camo_neon".to_string()),
                ..Default::default()
            }],
            sound_overrides: if has_ffmpeg {
                vec![SoundOverrideSpec {
                    alias: "wpn_m1911_fire_plr".to_string(),
                    source_audio: PathBuf::from("fire.wav"),
                    volume: 0.95,
                    ..Default::default()
                }]
            } else {
                Vec::new()
            },
            music_groups: if has_ffmpeg {
                vec![LooseMusicGroupSpec {
                    group_id: "round_theme".to_string(),
                    tracks: vec![PathBuf::from("stem_a.wav"), PathBuf::from("stem_b.wav")],
                    ..Default::default()
                }]
            } else {
                Vec::new()
            },
            fonts: vec![LooseFontSpec {
                font_id: "objectivefont".to_string(),
                source_font: PathBuf::from("hud_custom.ttf"),
                pixel_size: 32,
                glyph_preset: "latin_extended".to_string(),
            }],
            generate_gsc_bootstrap: true,
            generate_gscpp_bootstrap: true,
        };

        let receipt =
            build_loose_pack_pipeline(&spec, Some(&src_dir), &out_dir, &reg).expect("build loose");
        assert!(receipt.ok);
        assert_eq!(receipt.fast_files_created, 0);
        assert_eq!(receipt.textures_count, 2);
        assert_eq!(receipt.flipbooks_count, 1);
        assert_eq!(receipt.weapon_profiles_count, 1);
        assert_eq!(receipt.fonts_count, 1);
        assert_eq!(receipt.image_audits.len(), 2);

        // Verify ZERO .ff files anywhere under out_dir.
        for entry in WalkDir::new(&out_dir).into_iter().filter_map(Result::ok) {
            if entry.file_type().is_file() {
                let ext = entry
                    .path()
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                assert_ne!(ext, "ff", "loose pack must never emit .ff files");
            }
        }

        // Verify lmse.json structure & compatibility with LmseManifest.
        let lmse_path = out_dir.join("lmse.json");
        assert!(lmse_path.is_file());
        let lmse_val: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&lmse_path).expect("read lmse"))
                .expect("parse lmse");
        assert_eq!(lmse_val["format_version"], 2);
        assert_eq!(lmse_val["min_lmse_version"], "2.1.1");
        assert_eq!(lmse_val["zones"].as_array().expect("zones").len(), 0);
        let parsed_lmse = LmseManifest::read_from_file(&lmse_path).expect("LmseManifest compat");
        assert_eq!(parsed_lmse.min_lmse_version, "2.1.1");

        // Verify textures, derived maps, DDS magic, and se_textures.json.
        assert!(out_dir.join("textures/camo_neon.png").is_file());
        assert!(out_dir.join("textures/camo_neon_n.png").is_file());
        assert!(out_dir.join("textures/camo_neon_s.png").is_file());
        assert!(out_dir.join("textures/camo_neon_r.png").is_file());
        let pow2_img = RgbaImageBuf::from_file(out_dir.join("textures/camo_neon.png")).expect("pow2");
        assert!(pow2_img.width.is_power_of_two() && pow2_img.height.is_power_of_two());

        let dds_bytes = fs::read(out_dir.join("textures/metal_dds.dds")).expect("read dds");
        assert_eq!(&dds_bytes[0..4], b"DDS ");
        assert!(out_dir.join("textures/metal_dds_n.dds").is_file());
        assert!(out_dir.join("textures/flipbooks/pulse_anim.png").is_file());
        assert!(out_dir
            .join("textures/flipbooks/pulse_anim.flipbook.json")
            .is_file());
        assert!(out_dir.join("se_textures.json").is_file());

        // Verify weapon profile + resolved camo path.
        assert!(out_dir.join("se_weapon_profiles.json").is_file());
        let wp_json: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(out_dir.join("weapons/m1911_custom.json")).expect("read wp"),
        )
        .expect("parse wp");
        assert_eq!(wp_json["damage"], 150);
        assert_eq!(wp_json["camoPath"], "textures/camo_neon.png");

        // Verify font + se_fonts.json.
        assert!(out_dir.join("fonts/objectivefont.ttf").is_file());
        assert!(out_dir.join("se_fonts.json").is_file());

        // Verify sound overrides & music groups when ffmpeg is available.
        if has_ffmpeg {
            assert_eq!(receipt.sound_overrides_count, 1);
            assert_eq!(receipt.music_groups_count, 1);
            assert!(out_dir.join("se_sound_overrides.json").is_file());
            assert!(out_dir.join("audio/wpn_m1911_fire_plr.ogg").is_file());
            assert!(out_dir.join("audio/music/round_theme/music_group.json").is_file());
        }

        // Verify GSC & GSC++ bootstrap scripts (and zero em dashes).
        let gsc = fs::read_to_string(out_dir.join("scripts/af_loose_bootstrap.gsc"))
            .expect("read gsc");
        let gscpp = fs::read_to_string(out_dir.join("scripts/af_loose_bootstrap.gscpp"))
            .expect("read gscpp");
        for script in [&gsc, &gscpp] {
            assert!(!script.contains('\u{2014}'), "em dash forbidden in scripts");
            assert!(script.contains("SE_LoadImage(\"camo_stock_01_c\""));
            assert!(script.contains("SE_SetWeaponCamo(\"m1911_zm\""));
            assert!(script.contains("SE_LoadAnimatedImage(\"camo_pulse_c\""));
            assert!(script.contains("SE_CreateWeaponProfile(\"m1911_custom\""));
            assert!(script.contains("SE_ApplyWeaponProfile(\"m1911_zm\", \"m1911_custom\")"));
            assert!(script.contains("SE_LoadFont(\"objectivefont\""));
            if has_ffmpeg {
                assert!(script.contains("SE_OverrideSoundAlias(\"wpn_m1911_fire_plr\""));
                assert!(script.contains("SE_AudioMusicCreateGroup(\"round_theme\""));
            }
        }

        // Verify receipt file written on disk matches camelCase JSON schema.
        let receipt_json: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(out_dir.join("loose_build_receipt.json")).expect("read receipt"),
        )
        .expect("parse receipt");
        assert_eq!(receipt_json["ok"], true);
        assert_eq!(receipt_json["fastFilesCreated"], 0);
        assert_eq!(receipt_json["texturesCount"], 2);
    }

    #[test]
    fn test_build_loose_pack_rejects_corrupt_sfnt_font() {
        let dir = tempdir().expect("tempdir");
        let bad_font = dir.path().join("corrupt.ttf");
        fs::write(&bad_font, b"NOT_A_VALID_SFNT_FONT_AT_ALL").expect("write bad font");

        let spec = LoosePackSpec {
            mod_name: "bad_font_mod".to_string(),
            fonts: vec![LooseFontSpec {
                font_id: "broken_hud".to_string(),
                source_font: bad_font,
                pixel_size: 32,
                glyph_preset: "latin_extended".to_string(),
            }],
            ..Default::default()
        };
        let reg = ToolRegistry::discover(&AssetForgeConfig::default());
        let err = build_loose_pack_pipeline(&spec, None, &dir.path().join("out"), &reg)
            .expect_err("corrupt SFNT font must fail cleanly");
        assert!(err.to_string().contains("SFNT"));
    }
}
