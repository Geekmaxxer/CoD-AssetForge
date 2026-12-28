use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use af_core::{AfDiagnostic, AfError, AfResult, AfWeaponDef, Severity, TargetGame};

/// Hard `hideTags` array limit in Call of Duty: World at War (T4).
pub const T4_MAX_HIDE_TAGS: usize = 8;
/// Hard `hideTags` array limit in Call of Duty: Black Ops 1 (T5).
pub const T5_MAX_HIDE_TAGS: usize = 32;

/// All 65 unique T5 `WFT_ANIM_NAME` keys covering `szXAnims[1..65]` in OAT `T5/WeaponFields.h`.
/// Retail `BlackOps.exe` (`CG_RegisterWeapon`) dereferences `szXAnims[i][0]` without a null check,
/// so every unused slot must be emitted as `""` (empty non-null string).
pub const T5_ALL_ANIM_SLOTS: [&str; 65] = [
    "idleAnim",
    "idleAnimLeft",
    "emptyIdleAnim",
    "emptyIdleAnimLeft",
    "fireAnim",
    "fireAnimLeft",
    "holdFireAnim",
    "lastShotAnim",
    "lastShotAnimLeft",
    "detonateAnim",
    "rechamberAnim",
    "meleeAnim",
    "meleeChargeAnim",
    "reloadAnim",
    "reloadAnimRight",
    "reloadAnimLeft",
    "reloadEmptyAnim",
    "reloadEmptyAnimLeft",
    "reloadStartAnim",
    "reloadEndAnim",
    "reloadQuickAnim",
    "reloadQuickEmptyAnim",
    "raiseAnim",
    "dropAnim",
    "firstRaiseAnim",
    "altRaiseAnim",
    "altDropAnim",
    "quickRaiseAnim",
    "quickDropAnim",
    "emptyRaiseAnim",
    "emptyDropAnim",
    "sprintInAnim",
    "sprintLoopAnim",
    "sprintOutAnim",
    "sprintInEmptyAnim",
    "sprintLoopEmptyAnim",
    "sprintOutEmptyAnim",
    "lowReadyInAnim",
    "lowReadyLoopAnim",
    "lowReadyOutAnim",
    "contFireInAnim",
    "contFireLoopAnim",
    "contFireOutAnim",
    "deployAnim",
    "breakdownAnim",
    "nightVisionWearAnim",
    "nightVisionRemoveAnim",
    "adsFireAnim",
    "adsLastShotAnim",
    "adsRechamberAnim",
    "adsUpAnim",
    "adsDownAnim",
    "dtp_in",
    "dtp_loop",
    "dtp_out",
    "dtp_empty_in",
    "dtp_empty_loop",
    "dtp_empty_out",
    "slide_in",
    "mantleAnim",
    "sprintCameraAnim",
    "dtpInCameraAnim",
    "dtpLoopCameraAnim",
    "dtpOutCameraAnim",
    "mantleCameraAnim",
];

/// All 34 T4 `WFT_ANIM_NAME` keys covering `szXAnims[1..34]` in OAT `T4/WeaponFields.h`.
pub const T4_ALL_ANIM_SLOTS: [&str; 34] = [
    "idleAnim",
    "emptyIdleAnim",
    "fireAnim",
    "holdFireAnim",
    "lastShotAnim",
    "detonateAnim",
    "rechamberAnim",
    "meleeAnim",
    "meleeChargeAnim",
    "reloadAnim",
    "reloadEmptyAnim",
    "reloadStartAnim",
    "reloadEndAnim",
    "raiseAnim",
    "dropAnim",
    "firstRaiseAnim",
    "altRaiseAnim",
    "altDropAnim",
    "quickRaiseAnim",
    "quickDropAnim",
    "emptyRaiseAnim",
    "emptyDropAnim",
    "sprintInAnim",
    "sprintLoopAnim",
    "sprintOutAnim",
    "deployAnim",
    "breakdownAnim",
    "nightVisionWearAnim",
    "nightVisionRemoveAnim",
    "adsFireAnim",
    "adsLastShotAnim",
    "adsRechamberAnim",
    "adsUpAnim",
    "adsDownAnim",
];

const T4_TEMPLATES_JSON: &str = include_str!("../../../presets/weapons/t4_weapon_templates.json");
const T5_TEMPLATES_JSON: &str = include_str!("../../../presets/weapons/t5_weapon_templates.json");

/// Pack-a-Punch tier-1 upgrade modifiers loaded from weapon template presets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PapUpgradeModifiers {
    #[serde(default)]
    pub description: String,
    pub suffix: String,
    pub damage_multiplier: f64,
    pub min_damage_multiplier: f64,
    pub clip_size_multiplier: f64,
    pub max_ammo_multiplier: f64,
    pub fire_time_multiplier: f64,
    pub reload_time_multiplier: f64,
    #[serde(default)]
    pub overrides: BTreeMap<String, String>,
}

impl Default for PapUpgradeModifiers {
    fn default() -> Self {
        let mut overrides = BTreeMap::new();
        overrides.insert("fireSoundPlayer".into(), "wpn_pap_fire_plr".into());
        overrides.insert("fireSound".into(), "wpn_pap_fire_npc".into());
        overrides.insert(
            "viewFlashEffect".into(),
            "weapon/muzzleflashes/fx_pap_flash_view".into(),
        );
        overrides.insert(
            "worldFlashEffect".into(),
            "weapon/muzzleflashes/fx_pap_flash_world".into(),
        );
        Self {
            description: String::new(),
            suffix: "_upgraded".into(),
            damage_multiplier: 2.0,
            min_damage_multiplier: 2.0,
            clip_size_multiplier: 1.5,
            max_ammo_multiplier: 1.5,
            fire_time_multiplier: 0.85,
            reload_time_multiplier: 0.85,
            overrides,
        }
    }
}

/// Template library deserialized from `presets/weapons/{t4,t5}_weapon_templates.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeaponTemplateLibrary {
    pub schema_version: u32,
    pub game: String,
    pub header: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub max_hide_tags: Option<usize>,
    #[serde(default)]
    pub xanim_slots: Vec<String>,
    #[serde(default)]
    pub common_defaults: BTreeMap<String, String>,
    pub templates: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    pub pap_upgrade_modifiers: Option<PapUpgradeModifiers>,
}

impl WeaponTemplateLibrary {
    /// Load the embedded built-in template library for T4 or T5.
    pub fn load_default(target: TargetGame) -> AfResult<Self> {
        let raw = match target {
            TargetGame::T4 => T4_TEMPLATES_JSON,
            TargetGame::T5 => T5_TEMPLATES_JSON,
        };
        Self::from_json_str(raw)
    }

    /// Load a template library from a JSON file on disk.
    pub fn load_from_file(path: &Path) -> AfResult<Self> {
        let raw = fs::read_to_string(path)?;
        Self::from_json_str(&raw)
    }

    /// Parse a template library from JSON text.
    pub fn from_json_str(raw: &str) -> AfResult<Self> {
        let lib: Self = serde_json::from_str(raw)?;
        Ok(lib)
    }

    /// Resolve target game enum from the library's `game` field.
    pub fn target_game(&self) -> AfResult<TargetGame> {
        match self.game.trim().to_ascii_uppercase().as_str() {
            "T4" => Ok(TargetGame::T4),
            "T5" => Ok(TargetGame::T5),
            other => Err(AfError::parse(format!(
                "unsupported game '{other}' in weapon template library"
            ))),
        }
    }
}

/// Return the maximum number of `hideTags` supported by the target game.
pub const fn max_hide_tags(target: TargetGame) -> usize {
    match target {
        TargetGame::T4 => T4_MAX_HIDE_TAGS,
        TargetGame::T5 => T5_MAX_HIDE_TAGS,
    }
}

/// Compute T5 `ammoCountClipRelative` magazine count: `max(1, round(reserve / clip_size))`.
pub fn t5_magazine_count(reserve_rounds: u32, clip_size: u32) -> u32 {
    if clip_size == 0 {
        return 1;
    }
    let mags = (reserve_rounds as f64 / clip_size as f64).round() as u32;
    mags.max(1)
}

/// Convert T5 magazine count to T4 total reserve rounds (`max(1, mags) * max(1, clip_size)`).
pub fn t4_reserve_rounds(magazine_count: u32, clip_size: u32) -> u32 {
    magazine_count.max(1).saturating_mul(clip_size.max(1))
}

/// Deduplicate and truncate `hideTags` to the target engine cap, returning diagnostics if truncated.
pub fn sanitize_hide_tags(
    tags: &[String],
    target: TargetGame,
) -> (Vec<String>, Vec<AfDiagnostic>) {
    let cap = max_hide_tags(target);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut diags = Vec::new();

    for raw in tags {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if seen.insert(lower) {
            out.push(trimmed.to_string());
        }
    }

    if out.len() > cap {
        let original_len = out.len();
        out.truncate(cap);
        diags.push(AfDiagnostic::new(
            Severity::Warning,
            "WPN_HIDE_TAGS_TRUNCATED",
            format!(
                "truncated hideTags from {original_len} to {} engine ceiling ({cap})",
                target.as_str()
            ),
        ));
    }

    (out, diags)
}

/// Parse a CoD `WEAPONFILE\` InfoString into an `AfWeaponDef`.
pub fn parse_weaponfile(text: &str, target: TargetGame) -> AfResult<AfWeaponDef> {
    let trimmed = text.strip_prefix('\u{FEFF}').unwrap_or(text).trim();
    if trimmed.is_empty() {
        return Err(AfError::parse("WEAPONFILE input is empty"));
    }

    let body = trimmed
        .strip_prefix("WEAPONFILE\\")
        .ok_or_else(|| AfError::parse("WEAPONFILE input must begin with 'WEAPONFILE\\'"))?;

    let mut tokens: Vec<&str> = body.split('\\').collect();
    if tokens.len() % 2 == 1 {
        if tokens.last().is_some_and(|t| t.is_empty()) {
            tokens.pop();
        } else {
            return Err(AfError::parse(format!(
                "WEAPONFILE has odd number of key/value tokens ({})",
                tokens.len()
            )));
        }
    }

    let mut kv = BTreeMap::new();
    let (pairs, _) = tokens.as_chunks::<2>();
    for [raw_key, val] in pairs {
        let key = raw_key.trim();
        if key.is_empty() {
            return Err(AfError::parse("WEAPONFILE contains an empty key"));
        }
        kv.insert(key.to_string(), (*val).to_string());
    }

    weapondef_from_kv_map("", kv, target)
}

/// Parse a `WEAPONFILE\` InfoString and attach its asset name.
pub fn parse_weaponfile_named(
    name: &str,
    text: &str,
    target: TargetGame,
) -> AfResult<AfWeaponDef> {
    let mut def = parse_weaponfile(text, target)?;
    def.name = name.to_string();
    Ok(def)
}

fn weapondef_from_kv_map(
    name: &str,
    kv: BTreeMap<String, String>,
    target: TargetGame,
) -> AfResult<AfWeaponDef> {
    let mut def = AfWeaponDef {
        name: name.to_string(),
        target,
        ..Default::default()
    };

    for (key, val) in kv {
        match key.as_str() {
            "displayName" => def.display_name = val,
            "weaponClass" => def.weapon_class = val,
            "inventoryType" => def.inventory_type = val,
            "fireType" => def.fire_type = val,
            "gunModel" => def.view_model = val,
            "worldModel" => def.world_model = val,
            "dualWieldViewModel" | "gunModel2" => {
                if !val.trim().is_empty() {
                    def.dual_wield_view_model = Some(val);
                }
            }
            "dualWieldWorldModel" | "worldModel2" => {
                if !val.trim().is_empty() {
                    def.dual_wield_world_model = Some(val);
                }
            }
            "dualWield" => {
                def.is_dual_wield = val.trim() == "1" || val.eq_ignore_ascii_case("true");
                def.extra_fields.insert(key, val);
            }
            "hideTags" => {
                def.hide_tags = val
                    .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect();
            }
            "damage" => def.damage = parse_u32_field(&key, &val)?,
            "minDamage" => def.min_damage = parse_u32_field(&key, &val)?,
            "maxDamageRange" => def.max_damage_range = parse_f32_field(&key, &val)?,
            "minDamageRange" => def.min_damage_range = parse_f32_field(&key, &val)?,
            "fireTime" => {
                let secs = parse_f32_field(&key, &val)?;
                if secs < 0.0 {
                    return Err(AfError::parse(format!("negative fireTime '{val}'")));
                }
                def.fire_time_ms = (secs * 1000.0).round() as u32;
            }
            "clipSize" => def.clip_size = parse_u32_field(&key, &val)?,
            "maxAmmo" => def.max_ammo = parse_u32_field(&key, &val)?,
            "startAmmo" => def.start_ammo = parse_u32_field(&key, &val)?,
            "adsZoomFov" | "adsZoomFov1" => {
                def.ads_zoom_fov = parse_f32_field(&key, &val)?;
            }
            k if is_anim_slot_key(k) => {
                if !val.is_empty() {
                    def.anims.insert(key, val);
                }
            }
            k if is_sound_slot_key(k) => {
                def.sounds.insert(key, val);
            }
            _ => {
                def.extra_fields.insert(key, val);
            }
        }
    }

    Ok(def)
}

fn parse_u32_field(key: &str, raw: &str) -> AfResult<u32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    if let Ok(v) = trimmed.parse::<u32>() {
        return Ok(v);
    }
    if let Ok(f) = trimmed.parse::<f64>() {
        if f.is_finite() && f >= 0.0 && f <= u32::MAX as f64 {
            return Ok(f.round() as u32);
        }
    }
    Err(AfError::parse(format!(
        "invalid unsigned integer '{raw}' for WEAPONFILE key '{key}'"
    )))
}

fn parse_f32_field(key: &str, raw: &str) -> AfResult<f32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(0.0);
    }
    let v = trimmed.parse::<f32>().map_err(|_| {
        AfError::parse(format!(
            "invalid float '{raw}' for WEAPONFILE key '{key}'"
        ))
    })?;
    if !v.is_finite() {
        return Err(AfError::parse(format!(
            "non-finite float '{raw}' for WEAPONFILE key '{key}'"
        )));
    }
    Ok(v)
}

fn is_anim_slot_key(key: &str) -> bool {
    matches!(
        key,
        "root"
            | "dtp_in"
            | "dtp_loop"
            | "dtp_out"
            | "dtp_empty_in"
            | "dtp_empty_loop"
            | "dtp_empty_out"
            | "slide_in"
    ) || key.ends_with("Anim")
        || key.ends_with("AnimLeft")
        || key.ends_with("AnimRight")
}

fn is_sound_slot_key(key: &str) -> bool {
    key == "notetrackSoundMap"
        || key.ends_with("Sound")
        || key.ends_with("SoundPlayer")
        || key.ends_with("SoundLoop")
        || key.ends_with("SoundLoopPlayer")
        || key.ends_with("SoundFast")
        || key.ends_with("SoundFastPlayer")
}

/// Serialize an `AfWeaponDef` into a valid CoD `WEAPONFILE\` InfoString.
pub fn serialize_weaponfile(def: &AfWeaponDef) -> AfResult<String> {
    if !def.max_damage_range.is_finite()
        || !def.min_damage_range.is_finite()
        || !def.ads_zoom_fov.is_finite()
    {
        return Err(AfError::validation(
            "weapon definition contains non-finite numeric fields",
        ));
    }

    let mut kv: BTreeMap<String, String> = def.extra_fields.clone();

    kv.insert("displayName".into(), def.display_name.clone());
    kv.insert("weaponClass".into(), def.weapon_class.clone());
    kv.insert("inventoryType".into(), def.inventory_type.clone());
    kv.insert("fireType".into(), def.fire_type.clone());
    kv.insert("gunModel".into(), def.view_model.clone());
    kv.insert("worldModel".into(), def.world_model.clone());

    if let Some(ref vm2) = def.dual_wield_view_model {
        kv.insert("dualWieldViewModel".into(), vm2.clone());
    }
    if let Some(ref wm2) = def.dual_wield_world_model {
        kv.insert("dualWieldWorldModel".into(), wm2.clone());
    }
    if def.target == TargetGame::T5 {
        kv.insert(
            "dualWield".into(),
            if def.is_dual_wield { "1" } else { "0" }.into(),
        );
        // Retail BlackOps.exe dereferences several WeaponVariantDef/WeaponDef string pointers
        // without null checks (e.g. *szAltWeaponName, *standMountedWeapdef, *szSharedAmmoCapName).
        // Emit empty strings when omitted so OAT populates valid non-null "" pointers.
        for required_non_null in [
            "altWeapon",
            "DualWieldWeapon",
            "standMountedWeapdef",
            "crouchMountedWeapdef",
            "proneMountedWeapdef",
            "ammoName",
            "clipName",
            "sharedAmmoCapName",
            "grenadeWeapon",
            "parentWeaponName",
            "AIOverlayDescription",
            "modeName",
            "script",
            "useHintString",
            "dropHintString",
            "aiVsAiAccuracyGraph",
            "aiVsPlayerAccuracyGraph",
            "fireRumble",
            "meleeImpactRumble",
            "reloadRumble",
            "flameTableFirstPerson",
            "flameTableThirdPerson",
        ] {
            kv.entry(required_non_null.to_string()).or_default();
        }
    }

    let (sanitized_tags, _) = sanitize_hide_tags(&def.hide_tags, def.target);
    kv.insert("hideTags".into(), sanitized_tags.join("\n"));

    kv.insert("damage".into(), def.damage.to_string());
    kv.insert("minDamage".into(), def.min_damage.to_string());
    kv.insert("maxDamageRange".into(), fmt_weapon_f32(def.max_damage_range));
    kv.insert("minDamageRange".into(), fmt_weapon_f32(def.min_damage_range));
    kv.insert(
        "fireTime".into(),
        format!("{:.3}", def.fire_time_ms as f64 / 1000.0),
    );
    kv.insert("clipSize".into(), def.clip_size.to_string());
    kv.insert("maxAmmo".into(), def.max_ammo.to_string());
    kv.insert("startAmmo".into(), def.start_ammo.to_string());

    let fov_str = fmt_weapon_f32(def.ads_zoom_fov);
    match def.target {
        TargetGame::T5 => {
            kv.insert("adsZoomFov1".into(), fov_str.clone());
            kv.entry("adsZoomFov2".into()).or_insert_with(|| fov_str.clone());
            kv.entry("adsZoomFov3".into()).or_insert(fov_str);
            kv.remove("adsZoomFov");
        }
        TargetGame::T4 => {
            kv.insert("adsZoomFov".into(), fov_str);
            kv.remove("adsZoomFov1");
            kv.remove("adsZoomFov2");
            kv.remove("adsZoomFov3");
        }
    }

    // Ensure every engine WFT_ANIM_NAME slot is emitted (defaulting to "") so OAT
    // writes non-null string pointers (retail BlackOps.exe dereferences szXAnims[1..65][0]).
    match def.target {
        TargetGame::T5 => {
            for slot in T5_ALL_ANIM_SLOTS {
                kv.entry(slot.to_string()).or_default();
            }
        }
        TargetGame::T4 => {
            for slot in T4_ALL_ANIM_SLOTS {
                kv.entry(slot.to_string()).or_default();
            }
        }
    }

    for (k, v) in &def.anims {
        kv.insert(k.clone(), v.clone());
    }
    for (k, v) in &def.sounds {
        kv.insert(k.clone(), v.clone());
    }

    let mut out = String::from("WEAPONFILE");
    for (k, v) in &kv {
        if k.contains('\\') || v.contains('\\') {
            return Err(AfError::validation(format!(
                "WEAPONFILE key '{k}' or its value contains reserved backslash delimiter"
            )));
        }
        out.push('\\');
        out.push_str(k);
        out.push('\\');
        out.push_str(v);
    }

    Ok(out)
}

fn fmt_weapon_f32(v: f32) -> String {
    if v.fract().abs() < 1e-6 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Fluent builder for constructing T4 and T5 `AfWeaponDef` assets from preset templates.
#[derive(Debug, Clone)]
pub struct WeaponBuilder {
    def: AfWeaponDef,
}

impl WeaponBuilder {
    /// Start a builder from a named template in the built-in T4 or T5 template library.
    pub fn from_template(target: TargetGame, template_name: &str) -> AfResult<Self> {
        let lib = WeaponTemplateLibrary::load_default(target)?;
        Self::from_template_with_lib(&lib, template_name)
    }

    /// Start a builder from a named template in a caller-provided template library.
    pub fn from_template_with_lib(
        lib: &WeaponTemplateLibrary,
        template_name: &str,
    ) -> AfResult<Self> {
        let target = lib.target_game()?;
        let template = lib.templates.get(template_name).ok_or_else(|| {
            AfError::invalid_input(format!(
                "unknown {} weapon template '{}'",
                target.as_str(),
                template_name
            ))
        })?;

        let mut merged = lib.common_defaults.clone();
        for (k, v) in template {
            merged.insert(k.clone(), v.clone());
        }
        if target == TargetGame::T5 {
            merged
                .entry("ammoCountClipRelative".into())
                .or_insert_with(|| "1".into());
        }

        let def = weapondef_from_kv_map("", merged, target)?;
        Ok(Self { def })
    }

    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.def.name = name.into();
        self
    }

    pub fn display_name(mut self, display_name: impl Into<String>) -> Self {
        self.def.display_name = display_name.into();
        self
    }

    pub fn view_model(mut self, view_model: impl Into<String>) -> Self {
        self.def.view_model = view_model.into();
        self
    }

    pub fn world_model(mut self, world_model: impl Into<String>) -> Self {
        self.def.world_model = world_model.into();
        self
    }

    pub fn hand_model(mut self, hand_model: impl Into<String>) -> Self {
        self.def
            .extra_fields
            .insert("handModel".into(), hand_model.into());
        self
    }

    pub fn damage(mut self, damage: u32, min_damage: u32) -> Self {
        self.def.damage = damage;
        self.def.min_damage = min_damage;
        if self.def.target == TargetGame::T4 {
            self.def
                .extra_fields
                .insert("playerDamage".into(), damage.to_string());
            self.def
                .extra_fields
                .insert("minPlayerDamage".into(), min_damage.to_string());
        }
        self
    }

    pub fn clip_size(mut self, clip_size: u32) -> Self {
        self.def.clip_size = clip_size.max(1);
        self
    }

    /// Set reserve ammo in raw bullet counts.
    /// For T5, automatically converts to `ammoCountClipRelative` magazine counts via `max(1, round(reserve / clip_size))`.
    pub fn reserve_ammo(mut self, max_reserve_rounds: u32, start_reserve_rounds: u32) -> Self {
        match self.def.target {
            TargetGame::T5 => {
                let clip = self.def.clip_size.max(1);
                self.def.max_ammo = t5_magazine_count(max_reserve_rounds, clip);
                self.def.start_ammo = t5_magazine_count(start_reserve_rounds, clip);
                self.def
                    .extra_fields
                    .insert("ammoCountClipRelative".into(), "1".into());
            }
            TargetGame::T4 => {
                self.def.max_ammo = max_reserve_rounds;
                self.def.start_ammo = start_reserve_rounds;
            }
        }
        self
    }

    pub fn fire_time_ms(mut self, ms: u32) -> Self {
        self.def.fire_time_ms = ms.max(10);
        self
    }

    pub fn hide_tags<I, S>(mut self, tags: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.def.hide_tags = tags.into_iter().map(Into::into).collect();
        self
    }

    pub fn anim(mut self, slot: impl Into<String>, anim_name: impl Into<String>) -> Self {
        self.def.anims.insert(slot.into(), anim_name.into());
        self
    }

    pub fn sound(mut self, slot: impl Into<String>, alias_name: impl Into<String>) -> Self {
        self.def.sounds.insert(slot.into(), alias_name.into());
        self
    }

    pub fn extra(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.def.extra_fields.insert(key.into(), value.into());
        self
    }

    /// Configure a melee weapon for right-hand `tag_weapon` holdability
    /// (`weaponType=bullet`, `aimDownSight=0`, `unlimitedAmmo=1`).
    pub fn as_melee_right_hand(mut self) -> Self {
        self.def
            .extra_fields
            .insert("weaponType".into(), "bullet".into());
        self.def
            .extra_fields
            .insert("aimDownSight".into(), "0".into());
        self.def
            .extra_fields
            .insert("unlimitedAmmo".into(), "1".into());
        self.def
            .extra_fields
            .insert("ammoCounterClip".into(), "None".into());
        self.def.fire_type = "Single Shot".into();
        self.def.clip_size = 1;
        self.def.max_ammo = 1;
        self.def.start_ammo = 1;
        self.def.sounds.insert("fireSound".into(), String::new());
        self.def
            .sounds
            .insert("fireSoundPlayer".into(), String::new());
        self
    }

    /// Finalize the weapon definition, sanitizing hide tags, populating safe retail
    /// fallback animation slots, and validating invariants.
    pub fn build(mut self) -> AfResult<(AfWeaponDef, Vec<AfDiagnostic>)> {
        let (tags, diags) = sanitize_hide_tags(&self.def.hide_tags, self.def.target);
        self.def.hide_tags = tags;

        // Retail T5 BlackOps.exe expects core transition slots (raise/drop/emptyIdle/lastShot/adsFire/reloadEmpty)
        // when a weapon supplies idle/fire/reload animations; populate safe fallbacks if omitted.
        if self.def.target == TargetGame::T5 {
            if let Some(idle) = self
                .def
                .anims
                .get("idleAnim")
                .filter(|s| !s.trim().is_empty())
                .cloned()
            {
                for slot in [
                    "emptyIdleAnim",
                    "raiseAnim",
                    "firstRaiseAnim",
                    "altRaiseAnim",
                    "quickRaiseAnim",
                    "emptyRaiseAnim",
                    "dropAnim",
                    "altDropAnim",
                    "quickDropAnim",
                    "emptyDropAnim",
                    "sprintInAnim",
                    "sprintLoopAnim",
                    "sprintOutAnim",
                ] {
                    self.def
                        .anims
                        .entry(slot.to_string())
                        .or_insert_with(|| idle.clone());
                }
            }
            if let Some(fire) = self
                .def
                .anims
                .get("fireAnim")
                .filter(|s| !s.trim().is_empty())
                .cloned()
            {
                for slot in ["lastShotAnim", "adsFireAnim", "adsLastShotAnim"] {
                    self.def
                        .anims
                        .entry(slot.to_string())
                        .or_insert_with(|| fire.clone());
                }
            }
            if let Some(reload) = self
                .def
                .anims
                .get("reloadAnim")
                .filter(|s| !s.trim().is_empty())
                .cloned()
            {
                self.def
                    .anims
                    .entry("reloadEmptyAnim".to_string())
                    .or_insert(reload);
            }
        }

        Ok((self.def, diags))
    }
}

/// Generate a linked dual-wield right-hand and left-hand weapon pair from a base weapon.
pub fn build_dual_wield_pair(
    base: &AfWeaponDef,
    lh_name: &str,
    lh_view_model: Option<&str>,
    lh_world_model: Option<&str>,
) -> AfResult<(AfWeaponDef, AfWeaponDef)> {
    if lh_name.trim().is_empty() {
        return Err(AfError::invalid_input(
            "dual-wield left-hand weapon name must not be empty",
        ));
    }

    let lh_vm = lh_view_model
        .map(ToOwned::to_owned)
        .or_else(|| base.dual_wield_view_model.clone())
        .unwrap_or_else(|| base.view_model.clone());
    let lh_wm = lh_world_model
        .map(ToOwned::to_owned)
        .or_else(|| base.dual_wield_world_model.clone())
        .unwrap_or_else(|| base.world_model.clone());

    let mut rh = base.clone();
    rh.is_dual_wield = true;
    rh.dual_wield_view_model = Some(lh_vm.clone());
    rh.dual_wield_world_model = Some(lh_wm.clone());
    rh.extra_fields.insert("dualWield".into(), "1".into());
    rh.extra_fields
        .insert("DualWieldWeapon".into(), lh_name.trim().to_string());
    rh.extra_fields.insert("aimDownSight".into(), "0".into());
    rh.extra_fields
        .insert("playerAnimType".into(), "dualwield".into());
    rh.extra_fields
        .insert("ammoCounterClip".into(), "ShortMagazine".into());

    let mut lh = base.clone();
    lh.name = lh_name.trim().to_string();
    lh.display_name = if base.display_name.is_empty() {
        format!("{} LH", lh_name.trim())
    } else {
        format!("{} LH", base.display_name)
    };
    lh.view_model = lh_vm;
    lh.world_model = lh_wm;
    lh.is_dual_wield = true;
    lh.dual_wield_view_model = None;
    lh.dual_wield_world_model = None;
    lh.extra_fields.insert("dualWield".into(), "1".into());
    lh.extra_fields
        .insert("DualWieldWeapon".into(), String::new());
    lh.extra_fields.insert("aimDownSight".into(), "0".into());
    lh.extra_fields
        .insert("playerAnimType".into(), "dualwield".into());
    lh.extra_fields
        .insert("ammoCounterClip".into(), "ShortMagazine".into());

    // LH partner clears primary RH animation slots per T5 dual-wield convention.
    for slot in [
        "idleAnim",
        "emptyIdleAnim",
        "fireAnim",
        "reloadAnim",
        "reloadEmptyAnim",
        "raiseAnim",
        "dropAnim",
        "sprintInAnim",
        "sprintLoopAnim",
        "sprintOutAnim",
    ] {
        lh.anims.insert(slot.into(), String::new());
    }

    Ok((rh, lh))
}

/// Generate a Pack-a-Punch upgraded variant from a base weapon definition.
pub fn build_pap_variant(
    base: &AfWeaponDef,
    upgraded_name: Option<&str>,
    upgraded_display_name: Option<&str>,
    modifiers: Option<&PapUpgradeModifiers>,
) -> AfResult<AfWeaponDef> {
    let default_mods = WeaponTemplateLibrary::load_default(TargetGame::T5)
        .ok()
        .and_then(|lib| lib.pap_upgrade_modifiers)
        .unwrap_or_default();
    let mods = modifiers.unwrap_or(&default_mods);

    let mut pap = base.clone();
    pap.name = match upgraded_name {
        Some(n) if !n.trim().is_empty() => n.trim().to_string(),
        _ => format!("{}{}", base.name, mods.suffix),
    };
    pap.display_name = match upgraded_display_name {
        Some(d) if !d.trim().is_empty() => d.trim().to_string(),
        _ => format!("{} (Upgraded)", base.display_name),
    };
    pap.is_pap_variant = true;
    pap.pap_weapon_name = None;

    pap.damage = ((base.damage as f64) * mods.damage_multiplier)
        .round()
        .max(1.0) as u32;
    pap.min_damage = ((base.min_damage as f64) * mods.min_damage_multiplier)
        .round()
        .max(1.0) as u32;
    pap.clip_size = ((base.clip_size as f64) * mods.clip_size_multiplier)
        .round()
        .max(1.0) as u32;
    pap.max_ammo = ((base.max_ammo as f64) * mods.max_ammo_multiplier)
        .round()
        .max(1.0) as u32;
    pap.start_ammo = ((base.start_ammo as f64) * mods.max_ammo_multiplier)
        .round()
        .max(1.0) as u32;
    pap.fire_time_ms = ((base.fire_time_ms as f64) * mods.fire_time_multiplier)
        .round()
        .max(15.0) as u32;

    if base.target == TargetGame::T4 {
        pap.extra_fields
            .insert("playerDamage".into(), pap.damage.to_string());
        pap.extra_fields
            .insert("minPlayerDamage".into(), pap.min_damage.to_string());
    }

    for time_key in ["reloadTime", "reloadEmptyTime"] {
        if let Some(raw) = pap.extra_fields.get(time_key).cloned() {
            if let Ok(secs) = raw.parse::<f64>() {
                if secs.is_finite() && secs > 0.0 {
                    let scaled = (secs * mods.reload_time_multiplier).max(0.1);
                    pap.extra_fields
                        .insert(time_key.into(), format!("{scaled:.2}"));
                }
            }
        }
    }

    for (k, v) in &mods.overrides {
        if is_sound_slot_key(k) {
            pap.sounds.insert(k.clone(), v.clone());
        } else {
            pap.extra_fields.insert(k.clone(), v.clone());
        }
    }

    Ok(pap)
}

/// Translate an `AfWeaponDef` between Call of Duty T4 (World at War) and T5 (Black Ops 1),
/// remapping XAnim slots, hide-tag limits, ammo count semantics, and game-specific fields.
pub fn translate_weapondef(
    def: &AfWeaponDef,
    dst_target: TargetGame,
) -> AfResult<(AfWeaponDef, Vec<AfDiagnostic>)> {
    let mut out = def.clone();
    let mut diags = Vec::new();

    if def.target == dst_target {
        let (tags, tag_diags) = sanitize_hide_tags(&out.hide_tags, dst_target);
        out.hide_tags = tags;
        diags.extend(tag_diags);
        return Ok((out, diags));
    }

    let dst_lib = WeaponTemplateLibrary::load_default(dst_target)?;
    let valid_slots: HashSet<&str> = dst_lib.xanim_slots.iter().map(String::as_str).collect();

    out.target = dst_target;

    match (def.target, dst_target) {
        (TargetGame::T5, TargetGame::T4) => {
            // T5 uses magazine counts by default unless ammoCountClipRelative == "0".
            let clip_relative = out
                .extra_fields
                .remove("ammoCountClipRelative")
                .map(|v| v.trim() != "0")
                .unwrap_or(true);
            if clip_relative {
                out.max_ammo = t4_reserve_rounds(def.max_ammo, def.clip_size);
                out.start_ammo = t4_reserve_rounds(def.start_ammo, def.clip_size);
                diags.push(AfDiagnostic::new(
                    Severity::Info,
                    "WPN_AMMO_CONVERTED_TO_T4",
                    format!(
                        "converted T5 magazine counts ({}/{}) to T4 round counts ({}/{})",
                        def.start_ammo, def.max_ammo, out.start_ammo, out.max_ammo
                    ),
                ));
            }

            // Remap ADS zoom FOV fields.
            out.extra_fields.remove("adsZoomFov1");
            out.extra_fields.remove("adsZoomFov2");
            out.extra_fields.remove("adsZoomFov3");

            // Populate T4 playerDamage fields.
            out.extra_fields
                .entry("playerDamage".into())
                .or_insert_with(|| out.damage.to_string());
            out.extra_fields
                .entry("minPlayerDamage".into())
                .or_insert_with(|| out.min_damage.to_string());

            // Remap stock BO1 viewhands to WaW stock marine arms.
            if out
                .extra_fields
                .get("handModel")
                .is_some_and(|h| h == "viewhands_usmc")
            {
                out.extra_fields
                    .insert("handModel".into(), "viewmodel_usa_marine_arms".into());
            }

            // Remove T5-only fields.
            out.extra_fields.remove("offhandSlot");
            out.extra_fields.remove("dualWield");
            out.extra_fields.remove("DualWieldWeapon");
            if out.is_dual_wield {
                out.is_dual_wield = false;
                out.dual_wield_view_model = None;
                out.dual_wield_world_model = None;
                diags.push(AfDiagnostic::new(
                    Severity::Warning,
                    "WPN_DUAL_WIELD_UNSUPPORTED_T4",
                    "T4 stock engine does not support T5 dual-wield links; cleared dualWield flags",
                ));
            }
        }
        (TargetGame::T4, TargetGame::T5) => {
            // Convert T4 round counts to T5 magazine counts.
            out.max_ammo = t5_magazine_count(def.max_ammo, def.clip_size);
            out.start_ammo = t5_magazine_count(def.start_ammo, def.clip_size);
            out.extra_fields
                .insert("ammoCountClipRelative".into(), "1".into());
            diags.push(AfDiagnostic::new(
                Severity::Info,
                "WPN_AMMO_CONVERTED_TO_T5",
                format!(
                    "converted T4 round counts ({}/{}) to T5 magazine counts ({}/{})",
                    def.start_ammo, def.max_ammo, out.start_ammo, out.max_ammo
                ),
            ));

            // Remap ADS zoom FOV and strip T4-only fields.
            out.extra_fields.remove("adsZoomFov");
            out.extra_fields.remove("playerDamage");
            out.extra_fields.remove("minPlayerDamage");
            out.extra_fields.remove("overheatWeapon");

            if out
                .extra_fields
                .get("handModel")
                .is_some_and(|h| h == "viewmodel_usa_marine_arms")
            {
                out.extra_fields
                    .insert("handModel".into(), "viewhands_usmc".into());
            }
            out.extra_fields
                .entry("aimDownSight".into())
                .or_insert_with(|| "1".into());
            out.extra_fields
                .entry("offhandSlot".into())
                .or_insert_with(|| "None".into());
        }
        _ => {}
    }

    // Filter XAnim slots to those supported by the destination game.
    let mut kept_anims = BTreeMap::new();
    for (slot, val) in &def.anims {
        if valid_slots.contains(slot.as_str()) {
            kept_anims.insert(slot.clone(), val.clone());
        } else if !val.trim().is_empty() {
            diags.push(AfDiagnostic::new(
                Severity::Warning,
                "WPN_ANIM_SLOT_DROPPED",
                format!(
                    "dropped XAnim slot '{slot}' ('{val}') which is not present in {} weapon slot table",
                    dst_target.as_str()
                ),
            ));
        }
    }
    out.anims = kept_anims;

    // Enforce destination hide-tag cap (<= 8 for T4, <= 32 for T5).
    let (tags, tag_diags) = sanitize_hide_tags(&out.hide_tags, dst_target);
    out.hide_tags = tags;
    diags.extend(tag_diags);

    Ok((out, diags))
}
