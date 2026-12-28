use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use af_core::{
    AfDiagnostic, AfError, AfResult, BudgetProfile, PoolCounts, Severity, TargetGame, MAX_COD_BONES,
};

const POOL_CEILINGS_JSON: &str = include_str!("../../../presets/budgets/pool_ceilings.json");

/// Hard weapon count ceiling for T4 stock (World at War).
pub const T4_HARD_WEAPON_CAP: u32 = 128;
/// Hard weapon index ceiling for T5 (Black Ops 1, including LinkerMod-SE).
pub const T5_HARD_WEAPON_CAP: u32 = 254;
/// Pool utilization percentage at or above which a `Warn` status is emitted.
pub const POOL_WARN_THRESHOLD_PCT: f64 = 85.0;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineHardLimits {
    pub max_bones_per_xmodel: usize,
    pub max_dobj_bones: usize,
    pub max_skin_weights_per_vertex: usize,
    pub t5_active_entities: u32,
    pub t5_configstrings: u32,
    pub t5_script_local_stack: u32,
    pub t5_font_pool_hard_cap: u32,
    pub t5_weapon_index_hard_cap: u32,
    pub t5_material_drawsurf_hard_cap: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolProfileSpec {
    pub game: String,
    pub label: String,
    #[serde(default)]
    pub asset_entry_pool: Option<u32>,
    #[serde(default)]
    pub max_mod_fastfiles: Option<u32>,
    pub pools: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockMapFootprint {
    pub display_name: String,
    #[serde(default)]
    pub material: u32,
    #[serde(default)]
    pub weapon: u32,
    #[serde(default)]
    pub xmodel: u32,
    #[serde(default)]
    pub image: u32,
    #[serde(default)]
    pub xanim: u32,
    #[serde(default)]
    pub fx: u32,
    #[serde(default)]
    pub rawfile: u32,
    #[serde(default)]
    pub sound: u32,
    #[serde(default)]
    pub notes: String,
}

impl StockMapFootprint {
    fn pool_used(&self, pool: &str) -> u32 {
        match pool {
            "weapon" => self.weapon,
            "material" => self.material,
            "image" => self.image,
            "xmodel" => self.xmodel,
            "xanim" => self.xanim,
            "fx" => self.fx,
            "rawfile" => self.rawfile,
            "sound" => self.sound,
            _ => 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorstCaseBaseline {
    pub map: String,
    pub used: u32,
}

/// Complete pool-ceiling configuration loaded from `presets/budgets/pool_ceilings.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolBudgetConfig {
    pub schema_version: u32,
    #[serde(default)]
    pub description: String,
    pub engine_hard_limits: EngineHardLimits,
    pub profiles: BTreeMap<String, PoolProfileSpec>,
    pub stock_map_footprints: BTreeMap<String, BTreeMap<String, StockMapFootprint>>,
    pub worst_case_headroom_baselines: BTreeMap<String, BTreeMap<String, WorstCaseBaseline>>,
}

impl PoolBudgetConfig {
    /// Load the embedded `presets/budgets/pool_ceilings.json` configuration.
    pub fn load_default() -> AfResult<Self> {
        Self::from_json_str(POOL_CEILINGS_JSON)
    }

    /// Load a pool-ceiling configuration file from disk.
    pub fn load_from_file(path: &Path) -> AfResult<Self> {
        let raw = fs::read_to_string(path)?;
        Self::from_json_str(&raw)
    }

    /// Parse a pool-ceiling configuration from JSON text.
    pub fn from_json_str(raw: &str) -> AfResult<Self> {
        let cfg: Self = serde_json::from_str(raw)?;
        Ok(cfg)
    }

    /// Resolve the profile spec matching a `BudgetProfile`.
    pub fn profile_spec(&self, profile: BudgetProfile) -> Option<&PoolProfileSpec> {
        let key = match profile {
            BudgetProfile::T4Stock => "t4_stock",
            BudgetProfile::T5Stock => "t5_stock",
            BudgetProfile::T5LinkerModSe => "t5_linkermod_se_default",
        };
        self.profiles.get(key)
    }
}

/// Request payload for auditing a mod pack's XAsset pool and bone budgets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetAuditRequest {
    pub profile: BudgetProfile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock_map: Option<String>,
    pub mod_counts: PoolCounts,
    pub max_model_bones: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_dobj_bones: Option<usize>,
}

/// Audit status for an individual pool meter or the overall report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BudgetStatus {
    Pass,
    Warn,
    Fail,
}

impl BudgetStatus {
    fn worst(self, other: Self) -> Self {
        match (self, other) {
            (Self::Fail, _) | (_, Self::Fail) => Self::Fail,
            (Self::Warn, _) | (_, Self::Warn) => Self::Warn,
            (Self::Pass, Self::Pass) => Self::Pass,
        }
    }
}

/// Per-pool utilization meter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PoolMeter {
    pub name: String,
    pub stock_used: u32,
    pub mod_added: u32,
    pub total: u32,
    pub ceiling: u32,
    pub headroom: i64,
    pub pct: f64,
    pub status: BudgetStatus,
}

/// Complete pool-budget and engine-limit audit report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BudgetAuditReport {
    pub profile: BudgetProfile,
    pub profile_label: String,
    pub game: TargetGame,
    pub baseline_map: String,
    pub overall_status: BudgetStatus,
    pub passed: bool,
    pub max_model_bones: usize,
    pub max_model_bones_limit: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_dobj_bones: Option<usize>,
    pub max_dobj_bones_limit: usize,
    pub meters: Vec<PoolMeter>,
    pub diagnostics: Vec<AfDiagnostic>,
}

impl BudgetAuditReport {
    /// Look up a specific pool meter by pool name (e.g., `"weapon"`, `"material"`).
    pub fn meter(&self, name: &str) -> Option<&PoolMeter> {
        self.meters
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(name))
    }

    /// Convert a failed audit report into a typed `AfError`, or return `Ok(self)` on Pass/Warn.
    pub fn into_result(self) -> AfResult<Self> {
        if self.passed {
            return Ok(self);
        }
        if self.max_model_bones > self.max_model_bones_limit {
            return Err(AfError::BoneLimitExceeded {
                asset: "pack_max_xmodel".to_string(),
                count: self.max_model_bones,
                limit: self.max_model_bones_limit,
            });
        }
        if let Some(failed) = self.meters.iter().find(|m| m.status == BudgetStatus::Fail) {
            return Err(AfError::BudgetExceeded {
                pool: failed.name.clone(),
                used: failed.total,
                limit: failed.ceiling,
                details: format!(
                    "stock({}) + mod({}) = {} exceeds {} ceiling ({})",
                    failed.stock_used,
                    failed.mod_added,
                    failed.total,
                    self.profile_label,
                    failed.ceiling
                ),
            });
        }
        Err(AfError::validation(
            "pool budget audit failed engine hard-limit checks",
        ))
    }
}

/// Audit a mod pack's asset counts and bone limits against a T4 or T5 budget profile.
pub fn audit_pool_budget(
    cfg: &PoolBudgetConfig,
    req: &BudgetAuditRequest,
) -> BudgetAuditReport {
    let game = match req.profile {
        BudgetProfile::T4Stock => TargetGame::T4,
        BudgetProfile::T5Stock | BudgetProfile::T5LinkerModSe => TargetGame::T5,
    };
    let game_key = match game {
        TargetGame::T4 => "T4",
        TargetGame::T5 => "T5",
    };

    let mut diagnostics = Vec::new();
    let profile_spec = cfg.profile_spec(req.profile);
    let profile_label = profile_spec
        .map(|s| s.label.clone())
        .unwrap_or_else(|| format!("{:?}", req.profile));

    // Resolve stock map footprint (exact key or display_name match) or fall back to worst-case baselines.
    let (resolved_map_name, selected_footprint) = match req.stock_map.as_deref() {
        Some(map_query) if !map_query.trim().is_empty() => {
            let needle = map_query.trim();
            let found = cfg
                .stock_map_footprints
                .get(game_key)
                .and_then(|maps| {
                    maps.iter().find(|(k, fp)| {
                        k.eq_ignore_ascii_case(needle)
                            || fp.display_name.eq_ignore_ascii_case(needle)
                    })
                });
            if let Some((k, fp)) = found {
                (k.clone(), Some(fp))
            } else {
                diagnostics.push(AfDiagnostic::new(
                    Severity::Warning,
                    "BUDGET_UNKNOWN_MAP",
                    format!(
                        "stock map '{needle}' not found for {game_key}; falling back to worst-case stock baselines"
                    ),
                ));
                ("worst_case".to_string(), None)
            }
        }
        _ => ("worst_case".to_string(), None),
    };

    let worst_baselines = cfg.worst_case_headroom_baselines.get(game_key);
    let weapon_hard_cap = match game {
        TargetGame::T4 => T4_HARD_WEAPON_CAP,
        TargetGame::T5 => cfg
            .engine_hard_limits
            .t5_weapon_index_hard_cap
            .min(T5_HARD_WEAPON_CAP),
    };

    let pool_entries: [(&str, u32); 8] = [
        ("weapon", req.mod_counts.weapon),
        ("material", req.mod_counts.material),
        ("image", req.mod_counts.image),
        ("xmodel", req.mod_counts.xmodel),
        ("xanim", req.mod_counts.xanim),
        ("fx", req.mod_counts.fx),
        ("rawfile", req.mod_counts.rawfile),
        ("sound", req.mod_counts.sound_alias),
    ];

    let mut meters = Vec::with_capacity(pool_entries.len());
    let mut overall_status = BudgetStatus::Pass;

    for (pool_name, mod_added) in pool_entries {
        let stock_used = if let Some(fp) = selected_footprint {
            fp.pool_used(pool_name)
        } else {
            worst_baselines
                .and_then(|m| m.get(pool_name))
                .map(|b| b.used)
                .unwrap_or(0)
        };

        let mut ceiling = profile_spec
            .and_then(|spec| spec.pools.get(pool_name).copied())
            .unwrap_or(0);

        if pool_name == "weapon" && ceiling > weapon_hard_cap {
            ceiling = weapon_hard_cap;
        }

        let total = stock_used.saturating_add(mod_added);
        let headroom = (ceiling as i64) - (total as i64);
        let pct = if ceiling > 0 {
            (total as f64 / ceiling as f64) * 100.0
        } else if total > 0 {
            100.0
        } else {
            0.0
        };

        let hard_weapon_fail = pool_name == "weapon" && total > weapon_hard_cap;
        let status = if total > ceiling || hard_weapon_fail {
            diagnostics.push(AfDiagnostic::new(
                Severity::Error,
                "BUDGET_POOL_EXCEEDED",
                format!(
                    "pool '{pool_name}' exceeded ceiling: stock({stock_used}) + mod({mod_added}) = {total} > {ceiling} (headroom {headroom})"
                ),
            ));
            BudgetStatus::Fail
        } else if pct >= POOL_WARN_THRESHOLD_PCT {
            diagnostics.push(AfDiagnostic::new(
                Severity::Warning,
                "BUDGET_POOL_HIGH",
                format!(
                    "pool '{pool_name}' at {pct:.1}% utilization ({total}/{ceiling}, headroom {headroom})"
                ),
            ));
            BudgetStatus::Warn
        } else {
            BudgetStatus::Pass
        };

        overall_status = overall_status.worst(status);

        meters.push(PoolMeter {
            name: pool_name.to_string(),
            stock_used,
            mod_added,
            total,
            ceiling,
            headroom,
            pct,
            status,
        });
    }

    // Hard bone ceiling check (<= 128 bones per XModel).
    let bone_limit = cfg.engine_hard_limits.max_bones_per_xmodel.min(MAX_COD_BONES);
    if req.max_model_bones > bone_limit {
        overall_status = BudgetStatus::Fail;
        diagnostics.push(AfDiagnostic::new(
            Severity::Error,
            "BUDGET_BONE_LIMIT_EXCEEDED",
            format!(
                "max XModel bone count {} exceeds hard engine limit of {bone_limit}",
                req.max_model_bones
            ),
        ));
    } else if req.max_model_bones * 100 >= bone_limit * 90 {
        overall_status = overall_status.worst(BudgetStatus::Warn);
        diagnostics.push(AfDiagnostic::new(
            Severity::Warning,
            "BUDGET_BONE_LIMIT_HIGH",
            format!(
                "max XModel bone count {} is close to hard engine limit of {bone_limit}",
                req.max_model_bones
            ),
        ));
    }

    // Optional DObj total bone ceiling check (<= 160 bones across viewmodel + viewhands).
    let dobj_limit = cfg.engine_hard_limits.max_dobj_bones;
    if let Some(dobj_bones) = req.max_dobj_bones {
        if dobj_bones > dobj_limit {
            overall_status = BudgetStatus::Fail;
            diagnostics.push(AfDiagnostic::new(
                Severity::Error,
                "BUDGET_DOBJ_BONE_LIMIT_EXCEEDED",
                format!(
                    "max DObj bone count {dobj_bones} exceeds hard engine limit of {dobj_limit}"
                ),
            ));
        } else if dobj_bones * 100 >= dobj_limit * 90 {
            overall_status = overall_status.worst(BudgetStatus::Warn);
            diagnostics.push(AfDiagnostic::new(
                Severity::Warning,
                "BUDGET_DOBJ_BONE_LIMIT_HIGH",
                format!(
                    "max DObj bone count {dobj_bones} is close to engine limit of {dobj_limit}"
                ),
            ));
        }
    }

    let passed = overall_status != BudgetStatus::Fail;

    BudgetAuditReport {
        profile: req.profile,
        profile_label,
        game,
        baseline_map: resolved_map_name,
        overall_status,
        passed,
        max_model_bones: req.max_model_bones,
        max_model_bones_limit: bone_limit,
        max_dobj_bones: req.max_dobj_bones,
        max_dobj_bones_limit: dobj_limit,
        meters,
        diagnostics,
    }
}
