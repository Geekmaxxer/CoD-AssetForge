use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use af_core::{AfError, AfResult, TargetGame};

use crate::weapondef::parse_weaponfile;

const MAX_ID_LEN: usize = 128;
const MAX_HIDE_TAGS: usize = 32;
const MAX_ATTACH_MODELS: usize = 16;
const MAX_REL_PATH_LEN: usize = 240;

/// Single `{ "tag": "...", "model": "..." }` attachment entry in LinkerMod-SE v2.1.1 weapon overrides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeaponAttachModel {
    pub tag: String,
    pub model: String,
}

/// Exact LinkerMod-SE v2.1.1 `se_weapon_profiles.cpp` (`ParseWeaponOverrideJson`) JSON schema.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeaponOverrideJson {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage_scale: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_damage: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fire_rate_scale: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fire_time_ms: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reload_scale: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reload_time_ms: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ads_time_ms: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip_size_scale: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip_size: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_ammo_scale: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_ammo: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spread_scale: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recoil_scale: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub move_speed_scale: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camo_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fire_sound_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reload_sound_path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hide_tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attach_models: Vec<WeaponAttachModel>,
}

/// Authoring input for building a LinkerMod-SE v2.1.1 weapon profile override.
/// Accepts either direct override fields, a source T4/T5 `WEAPONFILE\` path, or both
/// (explicit fields take precedence over parsed `WEAPONFILE\` defaults).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WeaponProfileInput {
    #[serde(alias = "profileId")]
    pub profile_id: String,
    #[serde(default, alias = "baseWeapon")]
    pub base_weapon: Option<String>,
    #[serde(default, alias = "weaponfilePath")]
    pub weaponfile_path: Option<PathBuf>,
    #[serde(default, alias = "weaponfileTarget")]
    pub weaponfile_target: Option<TargetGame>,
    #[serde(default, alias = "displayName")]
    pub display_name: Option<String>,
    #[serde(default, alias = "damageScale")]
    pub damage_scale: Option<f32>,
    #[serde(default, alias = "damageFlat")]
    pub damage: Option<i32>,
    #[serde(default, alias = "minDamage")]
    pub min_damage: Option<i32>,
    #[serde(default, alias = "fireRateScale")]
    pub fire_rate_scale: Option<f32>,
    #[serde(default, alias = "fireTimeMs")]
    pub fire_time_ms: Option<i32>,
    #[serde(default, alias = "reloadScale")]
    pub reload_scale: Option<f32>,
    #[serde(default, alias = "reloadTimeMs")]
    pub reload_time_ms: Option<i32>,
    #[serde(default, alias = "adsTimeMs")]
    pub ads_time_ms: Option<i32>,
    #[serde(default, alias = "clipSizeScale")]
    pub clip_size_scale: Option<f32>,
    #[serde(default, alias = "clipSize")]
    pub clip_size: Option<i32>,
    #[serde(default, alias = "maxAmmoScale")]
    pub max_ammo_scale: Option<f32>,
    #[serde(default, alias = "maxAmmo")]
    pub max_ammo: Option<i32>,
    #[serde(default, alias = "spreadScale")]
    pub spread_scale: Option<f32>,
    #[serde(default, alias = "recoilScale")]
    pub recoil_scale: Option<f32>,
    #[serde(default, alias = "moveSpeedScale")]
    pub move_speed_scale: Option<f32>,
    #[serde(default, alias = "camoPath")]
    pub camo_path: Option<String>,
    #[serde(default, alias = "fireSoundPath")]
    pub fire_sound_path: Option<String>,
    #[serde(default, alias = "reloadSoundPath")]
    pub reload_sound_path: Option<String>,
    #[serde(default, alias = "fireSoundAlias")]
    pub fire_sound_alias: Option<String>,
    #[serde(default, alias = "reloadSoundAlias")]
    pub reload_sound_alias: Option<String>,
    #[serde(default, alias = "hideTags")]
    pub hide_tags: Vec<String>,
    #[serde(default, alias = "attachModels")]
    pub attach_models: Vec<WeaponAttachModel>,
    #[serde(default, alias = "recoilSpray")]
    pub recoil_spray: Vec<[f32; 2]>,
}

/// Output entry for a single generated LinkerMod-SE v2.1.1 weapon profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeaponProfileReceiptEntry {
    pub profile_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_weapon: Option<String>,
    pub override_rel_path: String,
    pub override_file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fire_sound_alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reload_sound_alias: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recoil_spray: Vec<[f32; 2]>,
    pub override_spec: WeaponOverrideJson,
}

/// Complete receipt and manifest emitted by `build_weapon_profiles`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeaponProfilesReceipt {
    pub out_root: String,
    pub manifest_path: String,
    pub count: usize,
    pub profiles: Vec<WeaponProfileReceiptEntry>,
    pub gsc_snippet: String,
    pub gscpp_snippet: String,
}

fn validate_profile_id(raw: &str) -> AfResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_ID_LEN {
        return Err(AfError::validation(format!(
            "profile_id must be 1..={MAX_ID_LEN} characters (got '{}')",
            raw
        )));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(AfError::validation(format!(
            "profile_id '{}' contains invalid characters (allowed: ASCII letters, digits, '_', '-')",
            trimmed
        )));
    }
    Ok(trimmed.to_ascii_lowercase())
}

fn validate_id_string(label: &str, raw: &str) -> AfResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_ID_LEN {
        return Err(AfError::validation(format!(
            "{label} must be 1..={MAX_ID_LEN} characters (got '{}')",
            raw
        )));
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7F || b == b'"') {
        return Err(AfError::validation(format!(
            "{label} '{}' contains control characters or quotes",
            trimmed
        )));
    }
    Ok(trimmed.to_ascii_lowercase())
}

fn validate_display_name(raw: &str) -> AfResult<String> {
    let trimmed = raw.trim();
    if trimmed.len() > MAX_ID_LEN {
        return Err(AfError::validation(format!(
            "displayName exceeds {MAX_ID_LEN} characters"
        )));
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return Err(AfError::validation(
            "displayName contains control characters",
        ));
    }
    Ok(trimmed.to_string())
}

/// Validate a LinkerMod-SE v2.1.1 sandbox-safe relative asset path.
pub fn validate_safe_rel_asset_path(field: &str, raw: &str) -> AfResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_REL_PATH_LEN {
        return Err(AfError::validation(format!(
            "{field} path '{}' must be 1..={MAX_REL_PATH_LEN} characters",
            raw
        )));
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err(AfError::validation(format!(
            "{field} path '{}' rejected: leading slash or UNC path",
            raw
        )));
    }
    if trimmed.ends_with('/') || trimmed.ends_with('\\') {
        return Err(AfError::validation(format!(
            "{field} path '{}' rejected: trailing path separator",
            raw
        )));
    }
    for b in trimmed.bytes() {
        if b < 0x20 || b == 0x7F {
            return Err(AfError::validation(format!(
                "{field} path '{}' rejected: control character",
                raw
            )));
        }
        if matches!(b, b':' | b'*' | b'?' | b'"' | b'<' | b'>' | b'|') {
            return Err(AfError::validation(format!(
                "{field} path '{}' rejected: forbidden character",
                raw
            )));
        }
    }

    let mut segments = Vec::new();
    for seg in trimmed.split(['/', '\\']) {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(AfError::validation(format!(
                "{field} path '{}' rejected: path traversal or empty segment",
                raw
            )));
        }
        if seg.ends_with(' ') || seg.ends_with('.') {
            return Err(AfError::validation(format!(
                "{field} path '{}' rejected: trailing space or dot in segment '{}'",
                raw, seg
            )));
        }
        segments.push(seg);
    }

    Ok(segments.join("/"))
}

fn validate_scale(field: &str, val: Option<f32>, lo: f32, hi: f32) -> AfResult<Option<f32>> {
    match val {
        None => Ok(None),
        Some(v) => {
            if !v.is_finite() || v < lo || v > hi {
                return Err(AfError::validation(format!(
                    "{field} value {v} out of LinkerMod-SE v2.1.1 range ({lo}..={hi})"
                )));
            }
            Ok(Some(v))
        }
    }
}

fn validate_int(field: &str, val: Option<i32>, lo: i32, hi: i32) -> AfResult<Option<i32>> {
    match val {
        None => Ok(None),
        Some(v) => {
            if v < lo || v > hi {
                return Err(AfError::validation(format!(
                    "{field} value {v} out of LinkerMod-SE v2.1.1 range ({lo}..={hi})"
                )));
            }
            Ok(Some(v))
        }
    }
}

fn parse_optional_secs_to_ms(raw: Option<&String>) -> Option<i32> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    let secs = s.parse::<f64>().ok()?;
    if !secs.is_finite() || secs <= 0.0 {
        return None;
    }
    let ms = (secs * 1000.0).round() as i64;
    i32::try_from(ms).ok().filter(|&v| v > 0)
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

struct ResolvedProfile {
    profile_id: String,
    base_weapon: Option<String>,
    fire_sound_alias: Option<String>,
    reload_sound_alias: Option<String>,
    recoil_spray: Vec<[f32; 2]>,
    override_spec: WeaponOverrideJson,
}

fn resolve_profile_input(input: &WeaponProfileInput) -> AfResult<ResolvedProfile> {
    let profile_id = validate_profile_id(&input.profile_id)?;

    let base_weapon = match &input.base_weapon {
        Some(w) if !w.trim().is_empty() => Some(validate_id_string("base_weapon", w)?),
        _ => None,
    };

    let mut override_spec = WeaponOverrideJson::default();
    let mut fire_sound_alias = input
        .fire_sound_alias
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let mut reload_sound_alias = input
        .reload_sound_alias
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    // Optional WEAPONFILE\ import populates defaults before explicit overrides are applied.
    if let Some(ref wf_path) = input.weaponfile_path {
        if !wf_path.is_file() {
            return Err(AfError::invalid_input(format!(
                "weaponfile_path for profile '{}' does not exist: {}",
                profile_id,
                wf_path.display()
            )));
        }
        let raw_text = fs::read_to_string(wf_path)?;
        let target = input.weaponfile_target.unwrap_or(TargetGame::T5);
        let parsed = parse_weaponfile(&raw_text, target)?;

        if !parsed.display_name.trim().is_empty() {
            override_spec.display_name = Some(parsed.display_name);
        }
        if parsed.damage > 0 {
            override_spec.damage = Some(parsed.damage as i32);
        }
        if parsed.min_damage > 0 {
            override_spec.min_damage = Some(parsed.min_damage as i32);
        }
        if parsed.fire_time_ms > 0 {
            override_spec.fire_time_ms = Some(parsed.fire_time_ms as i32);
        }
        if let Some(reload_ms) = parse_optional_secs_to_ms(parsed.extra_fields.get("reloadTime")) {
            override_spec.reload_time_ms = Some(reload_ms);
        }
        if let Some(ads_ms) =
            parse_optional_secs_to_ms(parsed.extra_fields.get("adsTransInTime"))
        {
            override_spec.ads_time_ms = Some(ads_ms);
        }
        if parsed.clip_size > 0 {
            override_spec.clip_size = Some(parsed.clip_size as i32);
        }
        if parsed.max_ammo > 0 {
            override_spec.max_ammo = Some(parsed.max_ammo as i32);
        }
        if !parsed.hide_tags.is_empty() {
            override_spec.hide_tags = parsed.hide_tags;
        }
        if fire_sound_alias.is_none() {
            fire_sound_alias = parsed
                .sounds
                .get("fireSoundPlayer")
                .or_else(|| parsed.sounds.get("fireSound"))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
        if reload_sound_alias.is_none() {
            reload_sound_alias = parsed
                .sounds
                .get("reloadSoundPlayer")
                .or_else(|| parsed.sounds.get("reloadSound"))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
    }

    // Apply explicit overrides on top of any parsed WEAPONFILE defaults.
    if let Some(ref dn) = input.display_name {
        override_spec.display_name = Some(dn.clone());
    }
    if input.damage_scale.is_some() {
        override_spec.damage_scale = input.damage_scale;
    }
    if input.damage.is_some() {
        override_spec.damage = input.damage;
    }
    if input.min_damage.is_some() {
        override_spec.min_damage = input.min_damage;
    }
    if input.fire_rate_scale.is_some() {
        override_spec.fire_rate_scale = input.fire_rate_scale;
    }
    if input.fire_time_ms.is_some() {
        override_spec.fire_time_ms = input.fire_time_ms;
    }
    if input.reload_scale.is_some() {
        override_spec.reload_scale = input.reload_scale;
    }
    if input.reload_time_ms.is_some() {
        override_spec.reload_time_ms = input.reload_time_ms;
    }
    if input.ads_time_ms.is_some() {
        override_spec.ads_time_ms = input.ads_time_ms;
    }
    if input.clip_size_scale.is_some() {
        override_spec.clip_size_scale = input.clip_size_scale;
    }
    if input.clip_size.is_some() {
        override_spec.clip_size = input.clip_size;
    }
    if input.max_ammo_scale.is_some() {
        override_spec.max_ammo_scale = input.max_ammo_scale;
    }
    if input.max_ammo.is_some() {
        override_spec.max_ammo = input.max_ammo;
    }
    if input.spread_scale.is_some() {
        override_spec.spread_scale = input.spread_scale;
    }
    if input.recoil_scale.is_some() {
        override_spec.recoil_scale = input.recoil_scale;
    }
    if input.move_speed_scale.is_some() {
        override_spec.move_speed_scale = input.move_speed_scale;
    }
    if let Some(ref camo) = input.camo_path {
        override_spec.camo_path = Some(camo.clone());
    }
    if let Some(ref fs_path) = input.fire_sound_path {
        override_spec.fire_sound_path = Some(fs_path.clone());
    }
    if let Some(ref rs_path) = input.reload_sound_path {
        override_spec.reload_sound_path = Some(rs_path.clone());
    }
    if !input.hide_tags.is_empty() {
        override_spec.hide_tags = input.hide_tags.clone();
    }
    if !input.attach_models.is_empty() {
        override_spec.attach_models = input.attach_models.clone();
    }

    // Validate and sanitize every field against LinkerMod-SE v2.1.1 constraints.
    override_spec.display_name = match override_spec.display_name {
        Some(ref dn) => {
            let cleaned = validate_display_name(dn)?;
            if cleaned.is_empty() {
                None
            } else {
                Some(cleaned)
            }
        }
        None => None,
    };

    override_spec.damage_scale =
        validate_scale("damageScale", override_spec.damage_scale, 0.05, 100.0)?;
    override_spec.damage = validate_int("damage", override_spec.damage, 0, 100_000)?;
    override_spec.min_damage = validate_int("minDamage", override_spec.min_damage, 0, 100_000)?;
    override_spec.fire_rate_scale =
        validate_scale("fireRateScale", override_spec.fire_rate_scale, 0.05, 20.0)?;
    override_spec.fire_time_ms = validate_int("fireTimeMs", override_spec.fire_time_ms, 1, 30_000)?;
    override_spec.reload_scale =
        validate_scale("reloadScale", override_spec.reload_scale, 0.05, 20.0)?;
    override_spec.reload_time_ms =
        validate_int("reloadTimeMs", override_spec.reload_time_ms, 1, 30_000)?;
    override_spec.ads_time_ms = validate_int("adsTimeMs", override_spec.ads_time_ms, 1, 10_000)?;
    override_spec.clip_size_scale =
        validate_scale("clipSizeScale", override_spec.clip_size_scale, 0.05, 20.0)?;
    override_spec.clip_size = validate_int("clipSize", override_spec.clip_size, 1, 9_999)?;
    override_spec.max_ammo_scale =
        validate_scale("maxAmmoScale", override_spec.max_ammo_scale, 0.05, 20.0)?;
    override_spec.max_ammo = validate_int("maxAmmo", override_spec.max_ammo, 1, 99_999)?;
    override_spec.spread_scale =
        validate_scale("spreadScale", override_spec.spread_scale, 0.0, 10.0)?;
    override_spec.recoil_scale =
        validate_scale("recoilScale", override_spec.recoil_scale, 0.0, 10.0)?;
    override_spec.move_speed_scale =
        validate_scale("moveSpeedScale", override_spec.move_speed_scale, 0.1, 5.0)?;

    if let Some(ref camo) = override_spec.camo_path {
        override_spec.camo_path = Some(validate_safe_rel_asset_path("camoPath", camo)?);
    }
    if let Some(ref fs_path) = override_spec.fire_sound_path {
        override_spec.fire_sound_path =
            Some(validate_safe_rel_asset_path("fireSoundPath", fs_path)?);
    }
    if let Some(ref rs_path) = override_spec.reload_sound_path {
        override_spec.reload_sound_path =
            Some(validate_safe_rel_asset_path("reloadSoundPath", rs_path)?);
    }

    if override_spec.hide_tags.len() > MAX_HIDE_TAGS {
        return Err(AfError::validation(format!(
            "profile '{}' hideTags count {} exceeds LinkerMod-SE limit ({MAX_HIDE_TAGS})",
            profile_id,
            override_spec.hide_tags.len()
        )));
    }
    let mut clean_tags = Vec::with_capacity(override_spec.hide_tags.len());
    for tag in &override_spec.hide_tags {
        clean_tags.push(validate_id_string("hideTag", tag)?);
    }
    override_spec.hide_tags = clean_tags;

    if override_spec.attach_models.len() > MAX_ATTACH_MODELS {
        return Err(AfError::validation(format!(
            "profile '{}' attachModels count {} exceeds LinkerMod-SE limit ({MAX_ATTACH_MODELS})",
            profile_id,
            override_spec.attach_models.len()
        )));
    }
    let mut clean_attachments = Vec::with_capacity(override_spec.attach_models.len());
    for att in &override_spec.attach_models {
        let tag = validate_id_string("attachModels.tag", &att.tag)?;
        let model = att.model.trim();
        if model.is_empty() || model.len() > MAX_ID_LEN {
            return Err(AfError::validation(format!(
                "attachModels.model must be 1..={MAX_ID_LEN} characters"
            )));
        }
        if model.bytes().any(|b| b < 0x20 || b == 0x7F || b == b'"') {
            return Err(AfError::validation(format!(
                "attachModels.model '{}' contains control characters or quotes",
                model
            )));
        }
        clean_attachments.push(WeaponAttachModel {
            tag,
            model: model.to_string(),
        });
    }
    override_spec.attach_models = clean_attachments;

    for (idx, &[yaw, pitch]) in input.recoil_spray.iter().enumerate() {
        if !yaw.is_finite()
            || !pitch.is_finite()
            || !(-45.0..=45.0).contains(&yaw)
            || !(-45.0..=45.0).contains(&pitch)
        {
            return Err(AfError::validation(format!(
                "profile '{}' recoil_spray[{idx}] = [{yaw}, {pitch}] out of range (-45.0..=45.0)",
                profile_id
            )));
        }
    }

    Ok(ResolvedProfile {
        profile_id,
        base_weapon,
        fire_sound_alias,
        reload_sound_alias,
        recoil_spray: input.recoil_spray.clone(),
        override_spec,
    })
}

fn generate_weapon_profile_snippets(entries: &[WeaponProfileReceiptEntry]) -> (String, String) {
    let mut gsc = Vec::new();
    let mut gscpp = Vec::new();

    gsc.push("init_se_weapon_profiles()".to_string());
    gsc.push("{".to_string());
    for entry in entries {
        let compact = serde_json::to_string(&entry.override_spec).unwrap_or_else(|_| "{}".into());
        let escaped = escape_gsc_string(&compact);
        gsc.push(format!(
            "\tSE_CreateWeaponProfile(\"{}\", \"{}\");",
            entry.profile_id, escaped
        ));
        if let Some(ref base_weapon) = entry.base_weapon {
            gsc.push(format!(
                "\t// Or load directly from disk: SE_LoadWeaponOverride(\"{}\", \"{}\");",
                base_weapon, entry.override_rel_path
            ));
        }
    }
    gsc.push("}".to_string());
    gsc.push(String::new());
    gsc.push("apply_se_weapon_profiles(player)".to_string());
    gsc.push("{".to_string());
    for entry in entries {
        let target_weapon = entry
            .base_weapon
            .as_deref()
            .unwrap_or(entry.profile_id.as_str());
        gsc.push(format!(
            "\tplayer SE_ApplyWeaponProfile(\"{}\", \"{}\");",
            target_weapon, entry.profile_id
        ));
    }
    gsc.push("}".to_string());

    let spray_entries: Vec<&WeaponProfileReceiptEntry> = entries
        .iter()
        .filter(|e| !e.recoil_spray.is_empty())
        .collect();
    if !spray_entries.is_empty() {
        gsc.push(String::new());
        gsc.push("get_se_weapon_recoil_spray(profile_id)".to_string());
        gsc.push("{".to_string());
        gsc.push("\tpattern = [];".to_string());
        for entry in &spray_entries {
            gsc.push(format!("\tif (profile_id == \"{}\")", entry.profile_id));
            gsc.push("\t{".to_string());
            for (idx, &[yaw, pitch]) in entry.recoil_spray.iter().enumerate() {
                gsc.push(format!(
                    "\t\tpattern[{idx}] = ({pitch:.4}, {yaw:.4}, 0);"
                ));
            }
            gsc.push("\t\treturn pattern;".to_string());
            gsc.push("\t}".to_string());
        }
        gsc.push("\treturn pattern;".to_string());
        gsc.push("}".to_string());
    }

    gscpp.push("namespace af_weapon_profiles {".to_string());
    gscpp.push("\tvoid register_all() {".to_string());
    for entry in entries {
        let compact = serde_json::to_string(&entry.override_spec).unwrap_or_else(|_| "{}".into());
        let escaped = escape_gsc_string(&compact);
        gscpp.push(format!(
            "\t\tSE_CreateWeaponProfile(\"{}\", \"{}\");",
            entry.profile_id, escaped
        ));
    }
    gscpp.push("\t}".to_string());
    gscpp.push(String::new());
    gscpp.push("\tvoid apply_all(entity player) {".to_string());
    for entry in entries {
        let target_weapon = entry
            .base_weapon
            .as_deref()
            .unwrap_or(entry.profile_id.as_str());
        gscpp.push(format!(
            "\t\tplayer SE_ApplyWeaponProfile(\"{}\", \"{}\");",
            target_weapon, entry.profile_id
        ));
    }
    gscpp.push("\t}".to_string());

    if !spray_entries.is_empty() {
        gscpp.push(String::new());
        gscpp.push("\tarray get_recoil_spray(string profile_id) {".to_string());
        gscpp.push("\t\tarray pattern = [];".to_string());
        for entry in &spray_entries {
            gscpp.push(format!("\t\tif (profile_id == \"{}\") {{", entry.profile_id));
            for (idx, &[yaw, pitch]) in entry.recoil_spray.iter().enumerate() {
                gscpp.push(format!(
                    "\t\t\tpattern[{idx}] = ({pitch:.4}, {yaw:.4}, 0);"
                ));
            }
            gscpp.push("\t\t\treturn pattern;".to_string());
            gscpp.push("\t\t}".to_string());
        }
        gscpp.push("\t\treturn pattern;".to_string());
        gscpp.push("\t}".to_string());
    }
    gscpp.push("}".to_string());

    (gsc.join("\n"), gscpp.join("\n"))
}

/// Build LinkerMod-SE v2.1.1 weapon override JSON files (`weapons/<profile_id>.json`),
/// `<out_root>/se_weapon_profiles.json`, and ready-to-call `.gsc` / `.gscpp` registration snippets.
pub fn build_weapon_profiles(
    out_root: &Path,
    inputs: &[WeaponProfileInput],
) -> AfResult<WeaponProfilesReceipt> {
    if inputs.is_empty() {
        return Err(AfError::validation(
            "build_weapon_profiles requires at least one WeaponProfileInput",
        ));
    }

    let weapons_dir = out_root.join("weapons");
    fs::create_dir_all(&weapons_dir)?;

    let mut seen_ids = HashSet::new();
    let mut entries = Vec::with_capacity(inputs.len());

    for input in inputs {
        let resolved = resolve_profile_input(input)?;

        if !seen_ids.insert(resolved.profile_id.clone()) {
            return Err(AfError::validation(format!(
                "duplicate weapon profile_id '{}'",
                resolved.profile_id
            )));
        }

        let override_rel_path = format!("weapons/{}.json", resolved.profile_id);
        let override_file_path = weapons_dir.join(format!("{}.json", resolved.profile_id));
        let override_json = serde_json::to_string_pretty(&resolved.override_spec)?;
        fs::write(&override_file_path, override_json)?;

        entries.push(WeaponProfileReceiptEntry {
            profile_id: resolved.profile_id,
            base_weapon: resolved.base_weapon,
            override_rel_path,
            override_file: override_file_path.to_string_lossy().replace('\\', "/"),
            fire_sound_alias: resolved.fire_sound_alias,
            reload_sound_alias: resolved.reload_sound_alias,
            recoil_spray: resolved.recoil_spray,
            override_spec: resolved.override_spec,
        });
    }

    let (gsc_snippet, gscpp_snippet) = generate_weapon_profile_snippets(&entries);
    let manifest_path = out_root.join("se_weapon_profiles.json");
    let receipt = WeaponProfilesReceipt {
        out_root: out_root.to_string_lossy().replace('\\', "/"),
        manifest_path: manifest_path.to_string_lossy().replace('\\', "/"),
        count: entries.len(),
        profiles: entries,
        gsc_snippet,
        gscpp_snippet,
    };

    let manifest_json = serde_json::to_string_pretty(&receipt)?;
    fs::write(&manifest_path, manifest_json)?;

    Ok(receipt)
}
