use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use af_core::{AfError, AfResult, TargetGame};
use serde::{Deserialize, Serialize};

/// Default stock-ignore zone name emitted when `StageSpec::stock_ignore_name` is not overridden.
pub const DEFAULT_STOCK_IGNORE_NAME: &str = "af_stock_ignore";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum XModelType {
    #[default]
    Rigid,
    Animated,
}

impl XModelType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rigid => "rigid",
            Self::Animated => "animated",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct XModelLodStage {
    pub distance: f32,
    pub file: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct XModelStageEntry {
    pub name: String,
    #[serde(default)]
    pub lods: Vec<XModelLodStage>,
    #[serde(default)]
    pub model_type: XModelType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_bone_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flags: Option<u32>,
}

impl XModelStageEntry {
    pub fn rigid(name: impl Into<String>, lod0_file: impl Into<String>, distance: f32) -> Self {
        Self {
            name: name.into(),
            lods: vec![XModelLodStage {
                distance,
                file: lod0_file.into(),
            }],
            model_type: XModelType::Rigid,
            root_bone_name: Some(String::from("tag_origin")),
            flags: Some(524_288),
        }
    }

    pub fn animated(name: impl Into<String>, lod0_file: impl Into<String>, distance: f32) -> Self {
        Self {
            name: name.into(),
            lods: vec![XModelLodStage {
                distance,
                file: lod0_file.into(),
            }],
            model_type: XModelType::Animated,
            root_bone_name: Some(String::from("tag_origin")),
            flags: Some(0),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct IgnoreAssetEntry {
    pub kind: String,
    pub name: String,
}

impl IgnoreAssetEntry {
    pub fn new(kind: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            name: name.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartClassificationEntry {
    pub bone_name: String,
    pub hitloc: String,
}

impl PartClassificationEntry {
    pub fn new(bone_name: impl Into<String>, hitloc: impl Into<String>) -> Self {
        Self {
            bone_name: bone_name.into(),
            hitloc: hitloc.into(),
        }
    }
}

/// Complete specification for staging an OpenAssetTools project directory prior to linking.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StageSpec {
    pub zone_name: String,
    #[serde(default)]
    pub target: TargetGame,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock_ignore_name: Option<String>,
    #[serde(default = "default_true")]
    pub use_default_stock_ignore: bool,
    #[serde(default)]
    pub stock_ignore_entries: Vec<IgnoreAssetEntry>,
    #[serde(default)]
    pub materials: Vec<String>,
    #[serde(default)]
    pub images: Vec<String>,
    #[serde(default)]
    pub xanims: Vec<String>,
    #[serde(default)]
    pub xmodels: Vec<XModelStageEntry>,
    #[serde(default)]
    pub weapons: Vec<String>,
    #[serde(default)]
    pub rawfiles: Vec<String>,
    #[serde(default)]
    pub gdt_files: Vec<PathBuf>,
    #[serde(default)]
    pub part_classification: Vec<PartClassificationEntry>,
}

const fn default_true() -> bool {
    true
}

impl Default for StageSpec {
    fn default() -> Self {
        Self {
            zone_name: String::from("mod"),
            target: TargetGame::T5,
            stock_ignore_name: None,
            use_default_stock_ignore: true,
            stock_ignore_entries: Vec::new(),
            materials: Vec::new(),
            images: Vec::new(),
            xanims: Vec::new(),
            xmodels: Vec::new(),
            weapons: Vec::new(),
            rawfiles: Vec::new(),
            gdt_files: Vec::new(),
            part_classification: Vec::new(),
        }
    }
}

/// Artifacts written to disk by `stage_oat_project`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedProject {
    pub job_dir: PathBuf,
    pub zone_name: String,
    pub target: TargetGame,
    pub zone_file: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock_ignore_zone_file: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock_ignore_csv_file: Option<PathBuf>,
    pub xmodel_json_files: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_classification_file: Option<PathBuf>,
    pub staged_gdt_files: Vec<PathBuf>,
}

/// Returns the verified stock ignore entries for the target game so mod FastFiles do not duplicate
/// stock `code_post_gfx` or `common` techsets and sentinel images.
pub fn default_stock_ignore_entries(target: TargetGame) -> Vec<IgnoreAssetEntry> {
    match target {
        TargetGame::T5 => vec![
            IgnoreAssetEntry::new("techniqueset", "mc_l_sm_r0c0"),
            IgnoreAssetEntry::new("techniqueset", "mc_l_sm_r0c0n0s0"),
            IgnoreAssetEntry::new("techniqueset", "mc_l_sm_r0c0n0s0_wpn_clrdtl_hero"),
            IgnoreAssetEntry::new("techniqueset", "mc_l_sm_t0c0n0s0"),
            IgnoreAssetEntry::new("techniqueset", "mc_l_sm_b0c0n0s0"),
            IgnoreAssetEntry::new("techniqueset", "mc_unlit_replace"),
            IgnoreAssetEntry::new("techniqueset", "mc_unlit_add"),
            IgnoreAssetEntry::new("techniqueset", "mc_reflexsight"),
            IgnoreAssetEntry::new("image", "$identitynormalmap"),
            IgnoreAssetEntry::new("image", "weapon_camo_neutral"),
            IgnoreAssetEntry::new("image", "~$white-rgbl"),
        ],
        TargetGame::T4 => vec![
            IgnoreAssetEntry::new("techniqueset", "mc_l_sm_r0c0"),
            IgnoreAssetEntry::new("techniqueset", "mc_l_sm_r0c0n0s0"),
            IgnoreAssetEntry::new("techniqueset", "mc_l_sm_t0c0n0s0"),
            IgnoreAssetEntry::new("techniqueset", "mc_l_sm_b0c0n0s0"),
            IgnoreAssetEntry::new("techniqueset", "mc_unlit"),
            IgnoreAssetEntry::new("techniqueset", "mc_unlit_replace"),
            IgnoreAssetEntry::new("techniqueset", "mc_unlit_add"),
            IgnoreAssetEntry::new("image", "$identitynormalmap"),
            IgnoreAssetEntry::new("image", "$white"),
            IgnoreAssetEntry::new("image", "$black"),
        ],
    }
}

/// Validate a zone or asset identifier so staged files cannot escape the job directory.
fn validate_identifier(name: &str, label: &str) -> AfResult<()> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(AfError::validation(format!("{label} must not be empty")));
    }
    if trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.bytes().any(|b| b == 0 || b < 0x20)
    {
        return Err(AfError::validation(format!(
            "{label} '{name}' contains forbidden path or control characters"
        )));
    }
    Ok(())
}

/// Validate a zone asset name (allows forward slashes for `mc/foo` materials or `maps/bar.gsc` rawfiles,
/// while still forbidding `..`, backslashes, drive letters, leading slashes, and newlines).
fn validate_asset_ref(name: &str, label: &str) -> AfResult<String> {
    let normalized = name.trim().replace('\\', "/");
    if normalized.is_empty() {
        return Err(AfError::validation(format!("{label} entry must not be empty")));
    }
    if normalized.starts_with('/')
        || normalized.contains(':')
        || normalized.split('/').any(|seg| seg == "..")
        || normalized.bytes().any(|b| b == 0 || b == b'\r' || b == b'\n')
    {
        return Err(AfError::validation(format!(
            "{label} entry '{name}' contains invalid path or control characters"
        )));
    }
    Ok(normalized)
}

fn game_tag(target: TargetGame) -> &'static str {
    match target {
        TargetGame::T4 => "T4",
        TargetGame::T5 => "T5",
    }
}

/// Stage an OpenAssetTools project directory with `zone_source/`, `raw/xmodel/`, optional stock
/// ignore zone/CSV, optional `raw/partclassification.csv`, and optional `source_data/*.gdt`.
///
/// Assets in `zone_source/<zone>.zone` are emitted in verified safe order:
/// `rawfile`, `material`, `image`, `xanim`, `weapon`, and **`xmodel` LAST** (critical for T5
/// `highMipBounds` binary patching).
pub fn stage_oat_project(job_dir: &Path, spec: &StageSpec) -> AfResult<StagedProject> {
    validate_identifier(&spec.zone_name, "zone_name")?;

    let zone_source_dir = job_dir.join("zone_source");
    let raw_dir = job_dir.join("raw");
    let xmodel_dir = raw_dir.join("xmodel");
    let source_data_dir = job_dir.join("source_data");

    fs::create_dir_all(&zone_source_dir)?;
    fs::create_dir_all(&xmodel_dir)?;
    fs::create_dir_all(&source_data_dir)?;

    // Build deduplicated stock-ignore entries preserving deterministic order.
    let mut ignore_entries: Vec<IgnoreAssetEntry> = Vec::new();
    let mut ignore_seen: BTreeSet<(String, String)> = BTreeSet::new();
    if spec.use_default_stock_ignore {
        for entry in default_stock_ignore_entries(spec.target) {
            let key = (entry.kind.to_ascii_lowercase(), entry.name.clone());
            if ignore_seen.insert(key) {
                ignore_entries.push(entry);
            }
        }
    }
    for entry in &spec.stock_ignore_entries {
        let kind = entry.kind.trim().to_ascii_lowercase();
        let name = validate_asset_ref(&entry.name, "stock_ignore")?;
        if kind.is_empty() || kind.contains(',') || kind.bytes().any(|b| b < 0x20) {
            return Err(AfError::validation(format!(
                "invalid stock_ignore asset kind '{}'",
                entry.kind
            )));
        }
        let key = (kind.clone(), name.clone());
        if ignore_seen.insert(key) {
            ignore_entries.push(IgnoreAssetEntry { kind, name });
        }
    }

    let mut stock_ignore_zone_file = None;
    let mut stock_ignore_csv_file = None;
    let mut stock_ignore_ref_name = None;

    if !ignore_entries.is_empty() {
        let ignore_name = spec
            .stock_ignore_name
            .as_deref()
            .unwrap_or(DEFAULT_STOCK_IGNORE_NAME);
        validate_identifier(ignore_name, "stock_ignore_name")?;

        let mut csv_body = String::new();
        for entry in &ignore_entries {
            csv_body.push_str(&entry.kind);
            csv_body.push(',');
            csv_body.push_str(&entry.name);
            csv_body.push('\n');
        }

        let ignore_csv_path = zone_source_dir.join(format!("{ignore_name}.csv"));
        let ignore_zone_path = zone_source_dir.join(format!("{ignore_name}.zone"));
        let zone_body = format!(">game,{}\n{csv_body}", game_tag(spec.target));

        fs::write(&ignore_csv_path, &csv_body)?;
        fs::write(&ignore_zone_path, &zone_body)?;

        stock_ignore_csv_file = Some(ignore_csv_path);
        stock_ignore_zone_file = Some(ignore_zone_path);
        stock_ignore_ref_name = Some(ignore_name.to_string());
    }

    // Build main zone file in verified safe order:
    // rawfile -> material -> image -> xanim -> weapon -> xmodel (LAST!)
    let mut zone_lines: Vec<String> = Vec::new();
    zone_lines.push(format!(">game,{}", game_tag(spec.target)));
    if let Some(ref ign) = stock_ignore_ref_name {
        zone_lines.push(format!("ignore,{ign}"));
    }

    append_unique_lines(&mut zone_lines, "rawfile", &spec.rawfiles)?;
    append_unique_lines(&mut zone_lines, "material", &spec.materials)?;
    append_unique_lines(&mut zone_lines, "image", &spec.images)?;
    append_unique_lines(&mut zone_lines, "xanim", &spec.xanims)?;
    append_unique_lines(&mut zone_lines, "weapon", &spec.weapons)?;

    // Write raw/xmodel/<name>.json and emit xmodel lines strictly LAST.
    let mut xmodel_json_files = Vec::with_capacity(spec.xmodels.len());
    let mut seen_xmodels = BTreeSet::new();
    for xm in &spec.xmodels {
        validate_identifier(&xm.name, "xmodel.name")?;
        if !seen_xmodels.insert(xm.name.clone()) {
            continue;
        }
        zone_lines.push(format!("xmodel,{}", xm.name));

        if !xm.lods.is_empty() {
            let mut lods_json = Vec::with_capacity(xm.lods.len());
            for lod in &xm.lods {
                if !lod.distance.is_finite() || lod.distance < 0.0 {
                    return Err(AfError::validation(format!(
                        "xmodel '{}' has invalid LOD distance {}",
                        xm.name, lod.distance
                    )));
                }
                let file_ref = validate_asset_ref(&lod.file, "xmodel.lod.file")?;
                lods_json.push(serde_json::json!({
                    "distance": lod.distance,
                    "file": file_ref,
                }));
            }

            let mut obj = serde_json::Map::new();
            obj.insert(
                String::from("$schema"),
                serde_json::Value::String(String::from(
                    "http://openassettools.dev/schema/xmodel.v1.json",
                )),
            );
            obj.insert(
                String::from("_game"),
                serde_json::Value::String(spec.target.as_str().to_string()),
            );
            obj.insert(
                String::from("_type"),
                serde_json::Value::String(String::from("xmodel")),
            );
            obj.insert(String::from("_version"), serde_json::json!(2));
            if let Some(flags) = xm.flags {
                obj.insert(String::from("flags"), serde_json::json!(flags));
            }
            obj.insert(String::from("lods"), serde_json::Value::Array(lods_json));
            if let Some(ref root_bone) = xm.root_bone_name {
                obj.insert(
                    String::from("rootBoneName"),
                    serde_json::Value::String(root_bone.clone()),
                );
            }
            obj.insert(
                String::from("type"),
                serde_json::Value::String(xm.model_type.as_str().to_string()),
            );

            let out_json = xmodel_dir.join(format!("{}.json", xm.name));
            let rendered = serde_json::to_string_pretty(&serde_json::Value::Object(obj))? + "\n";
            fs::write(&out_json, rendered)?;
            xmodel_json_files.push(out_json);
        }
    }

    let zone_file = zone_source_dir.join(format!("{}.zone", spec.zone_name));
    let mut zone_text = zone_lines.join("\n");
    zone_text.push('\n');
    fs::write(&zone_file, zone_text)?;

    // Optional raw/partclassification.csv
    let part_classification_file = if !spec.part_classification.is_empty() {
        let mut csv = String::new();
        for entry in &spec.part_classification {
            let bone = entry.bone_name.trim();
            let hitloc = entry.hitloc.trim();
            if bone.is_empty() || hitloc.is_empty() {
                return Err(AfError::validation(
                    "part_classification entries require non-empty bone_name and hitloc",
                ));
            }
            if bone.contains(',') || hitloc.contains(',') {
                return Err(AfError::validation(format!(
                    "part_classification entry '{bone},{hitloc}' must not contain commas"
                )));
            }
            csv.push_str(bone);
            csv.push(',');
            csv.push_str(hitloc);
            csv.push('\n');
        }
        let pc_path = raw_dir.join("partclassification.csv");
        fs::write(&pc_path, csv)?;
        Some(pc_path)
    } else {
        None
    };

    // Optional GDT files copied into source_data/
    let mut staged_gdt_files = Vec::with_capacity(spec.gdt_files.len());
    for gdt_src in &spec.gdt_files {
        if !gdt_src.is_file() {
            return Err(AfError::invalid_input(format!(
                "GDT file '{}' does not exist",
                gdt_src.display()
            )));
        }
        let file_name = gdt_src.file_name().ok_or_else(|| {
            AfError::invalid_input(format!(
                "GDT path '{}' has no file name",
                gdt_src.display()
            ))
        })?;
        let dst = source_data_dir.join(file_name);
        if dst != *gdt_src {
            fs::copy(gdt_src, &dst)?;
        }
        staged_gdt_files.push(dst);
    }

    Ok(StagedProject {
        job_dir: job_dir.to_path_buf(),
        zone_name: spec.zone_name.clone(),
        target: spec.target,
        zone_file,
        stock_ignore_zone_file,
        stock_ignore_csv_file,
        xmodel_json_files,
        part_classification_file,
        staged_gdt_files,
    })
}

fn append_unique_lines(out: &mut Vec<String>, kind: &str, items: &[String]) -> AfResult<()> {
    let mut seen = BTreeSet::new();
    for raw_item in items {
        let item = validate_asset_ref(raw_item, kind)?;
        if seen.insert(item.clone()) {
            out.push(format!("{kind},{item}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_stage_oat_project_order_and_files() {
        let dir = tempdir().expect("tempdir");
        let gdt_src = dir.path().join("custom_props.gdt");
        fs::write(&gdt_src, "{\n}\n").expect("write gdt");

        let spec = StageSpec {
            zone_name: "af_test_zone".into(),
            target: TargetGame::T5,
            rawfiles: vec!["maps/af_test.gsc".into()],
            materials: vec!["mc/af_crate_mat".into(), "mc/af_crate_mat".into()],
            images: vec!["af_crate_c".into()],
            xanims: vec!["af_crate_idle".into()],
            weapons: vec!["af_rifle_zm".into()],
            xmodels: vec![XModelStageEntry::rigid(
                "af_crate",
                "model_export/af_crate_lod0.glb",
                4000.0,
            )],
            gdt_files: vec![gdt_src],
            part_classification: vec![
                PartClassificationEntry::new("j_head", "head"),
                PartClassificationEntry::new("j_spineupper", "torso_upper"),
            ],
            ..Default::default()
        };

        let job = dir.path().join("job");
        let staged = stage_oat_project(&job, &spec).expect("stage");
        assert!(staged.zone_file.is_file());
        assert!(staged
            .stock_ignore_zone_file
            .as_ref()
            .expect("ignore zone")
            .is_file());
        assert_eq!(staged.xmodel_json_files.len(), 1);
        assert!(staged.xmodel_json_files[0].is_file());
        assert!(staged
            .part_classification_file
            .as_ref()
            .expect("partclass")
            .is_file());
        assert_eq!(staged.staged_gdt_files.len(), 1);

        let zone_txt = fs::read_to_string(&staged.zone_file).expect("read zone");
        let lines: Vec<&str> = zone_txt.lines().collect();
        assert_eq!(lines[0], ">game,T5");
        assert_eq!(lines[1], "ignore,af_stock_ignore");
        assert_eq!(lines[2], "rawfile,maps/af_test.gsc");
        assert_eq!(lines[3], "material,mc/af_crate_mat");
        assert_eq!(lines[4], "image,af_crate_c");
        assert_eq!(lines[5], "xanim,af_crate_idle");
        assert_eq!(lines[6], "weapon,af_rifle_zm");
        assert_eq!(lines[7], "xmodel,af_crate");

        let ignore_txt = fs::read_to_string(
            staged
                .stock_ignore_zone_file
                .as_ref()
                .expect("ignore zone"),
        )
        .expect("read ignore");
        assert!(ignore_txt.starts_with(">game,T5\n"));
        assert!(ignore_txt.contains("techniqueset,mc_l_sm_r0c0n0s0_wpn_clrdtl_hero\n"));
        assert!(ignore_txt.contains("image,~$white-rgbl\n"));

        let xm_val: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&staged.xmodel_json_files[0]).expect("xm"))
                .expect("json");
        assert_eq!(xm_val["_game"], "t5");
        assert_eq!(xm_val["_type"], "xmodel");
        assert_eq!(xm_val["_version"], 2);
        assert_eq!(xm_val["type"], "rigid");
        assert_eq!(xm_val["lods"][0]["file"], "model_export/af_crate_lod0.glb");
    }

    #[test]
    fn test_stage_t4_animated_xmodel_and_ignores() {
        let dir = tempdir().expect("tempdir");
        let spec = StageSpec {
            zone_name: "af_waw_pack".into(),
            target: TargetGame::T4,
            materials: vec!["mc/af_waw_gun".into()],
            xmodels: vec![XModelStageEntry::animated(
                "af_waw_gun_vm",
                "model_export/af_waw_gun_vm.xmodel_export",
                2500.0,
            )],
            ..Default::default()
        };
        let staged = stage_oat_project(dir.path(), &spec).expect("stage t4");
        let zone_txt = fs::read_to_string(&staged.zone_file).expect("read");
        assert!(zone_txt.starts_with(">game,T4\nignore,af_stock_ignore\n"));
        assert!(zone_txt.ends_with("xmodel,af_waw_gun_vm\n"));

        let xm_val: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&staged.xmodel_json_files[0]).expect("xm"))
                .expect("json");
        assert_eq!(xm_val["_game"], "t4");
        assert_eq!(xm_val["type"], "animated");
    }

    #[test]
    fn test_stage_rejects_path_traversal() {
        let dir = tempdir().expect("tempdir");
        let spec = StageSpec {
            zone_name: "../escape".into(),
            ..Default::default()
        };
        assert!(stage_oat_project(dir.path(), &spec).is_err());
    }
}
