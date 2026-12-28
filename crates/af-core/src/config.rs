use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{AfError, AfResult};
use crate::ir::TargetGame;

/// Portable user/workspace configuration persisted in `assetforge.toml`.
/// Never contains machine-specific defaults in published code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetForgeConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oat_root: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oat_src_root: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linker_exe: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlinker_exe: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blender_exe: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ffmpeg_exe: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ffprobe_exe: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone_verify_exe: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_dir: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<usize>,
    #[serde(default)]
    pub default_target: TargetGame,
}

impl Default for AssetForgeConfig {
    fn default() -> Self {
        Self {
            oat_root: None,
            oat_src_root: None,
            linker_exe: None,
            unlinker_exe: None,
            blender_exe: None,
            ffmpeg_exe: None,
            ffprobe_exe: None,
            zone_verify_exe: None,
            cache_dir: None,
            threads: None,
            default_target: TargetGame::T5,
        }
    }
}

impl AssetForgeConfig {
    pub fn load_from_file(path: &Path) -> AfResult<Self> {
        let raw = fs::read_to_string(path)?;
        let cfg: Self = toml::from_str(&raw)?;
        Ok(cfg)
    }

    pub fn save_to_file(&self, path: &Path) -> AfResult<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let body = toml::to_string_pretty(self)?;
        fs::write(path, body)?;
        Ok(())
    }

    /// Load `./assetforge.toml` if present, otherwise return default portable config.
    pub fn load_default() -> Self {
        let local = Path::new("assetforge.toml");
        if local.is_file() {
            Self::load_from_file(local).unwrap_or_default()
        } else {
            Self::default()
        }
    }
}

/// Optional CLI-level path overrides with highest resolution priority.
#[derive(Debug, Clone, Default)]
pub struct ToolOverrides {
    pub oat_root: Option<PathBuf>,
    pub oat_src_root: Option<PathBuf>,
    pub linker: Option<PathBuf>,
    pub unlinker: Option<PathBuf>,
    pub blender: Option<PathBuf>,
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
    pub af_zone_verify: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolSource {
    Override,
    EnvVar,
    Config,
    ExeRelative,
    PathEnv,
    StandardDir,
    NotFound,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolStatus {
    pub name: String,
    pub found: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    pub source: ToolSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

impl ToolStatus {
    fn found(name: &str, path: PathBuf, source: ToolSource) -> Self {
        Self {
            name: name.to_string(),
            found: true,
            path: Some(path),
            source,
            notes: None,
        }
    }

    fn not_found(name: &str, hint: impl Into<String>) -> Self {
        Self {
            name: name.to_string(),
            found: false,
            path: None,
            source: ToolSource::NotFound,
            notes: Some(hint.into()),
        }
    }
}

/// Portable discovery registry for all external tools required by CoD-AssetForge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolRegistry {
    pub linker: ToolStatus,
    pub unlinker: ToolStatus,
    pub blender: ToolStatus,
    pub ffmpeg: ToolStatus,
    pub ffprobe: ToolStatus,
    pub af_zone_verify: ToolStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oat_src_root: Option<PathBuf>,
}

impl ToolRegistry {
    /// Discover tools using priority:
    /// env vars -> `assetforge.toml` config -> exe-relative `bin/` -> `PATH` -> standard OS dirs.
    pub fn discover(config: &AssetForgeConfig) -> Self {
        Self::discover_with_overrides(config, &ToolOverrides::default())
    }

    /// Discover tools with explicit CLI overrides taking highest priority.
    pub fn discover_with_overrides(config: &AssetForgeConfig, overrides: &ToolOverrides) -> Self {
        let exe_dir = env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));

        let oat_root_override = overrides.oat_root.as_deref();
        let oat_root_env = env_path("AF_OAT_ROOT");
        let oat_root_cfg = config.oat_root.as_deref();

        let linker = resolve_oat_tool(
            "linker",
            exe_name("Linker"),
            overrides.linker.as_deref(),
            oat_root_override,
            "AF_LINKER_EXE",
            oat_root_env.as_deref(),
            config.linker_exe.as_deref(),
            oat_root_cfg,
            exe_dir.as_deref(),
        );

        let unlinker = resolve_oat_tool(
            "unlinker",
            exe_name("Unlinker"),
            overrides.unlinker.as_deref(),
            oat_root_override,
            "AF_UNLINKER_EXE",
            oat_root_env.as_deref(),
            config.unlinker_exe.as_deref(),
            oat_root_cfg,
            exe_dir.as_deref(),
        );

        let blender = resolve_tool(
            "blender",
            exe_name("blender"),
            overrides.blender.as_deref(),
            "AF_BLENDER_EXE",
            config.blender_exe.as_deref(),
            exe_dir.as_deref(),
            standard_blender_candidates(),
            "Set AF_BLENDER_EXE, assetforge.toml blender_exe, or install Blender",
        );

        let ffmpeg = resolve_tool(
            "ffmpeg",
            exe_name("ffmpeg"),
            overrides.ffmpeg.as_deref(),
            "AF_FFMPEG_EXE",
            config.ffmpeg_exe.as_deref(),
            exe_dir.as_deref(),
            standard_winget_or_media_candidates(exe_name("ffmpeg")),
            "Set AF_FFMPEG_EXE, assetforge.toml ffmpeg_exe, or install ffmpeg on PATH",
        );

        let ffprobe = resolve_tool(
            "ffprobe",
            exe_name("ffprobe"),
            overrides.ffprobe.as_deref(),
            "AF_FFPROBE_EXE",
            config.ffprobe_exe.as_deref(),
            exe_dir.as_deref(),
            standard_winget_or_media_candidates(exe_name("ffprobe")),
            "Set AF_FFPROBE_EXE, assetforge.toml ffprobe_exe, or install ffprobe on PATH",
        );

        let af_zone_verify = resolve_tool(
            "af_zone_verify",
            exe_name("af_zone_verify"),
            overrides.af_zone_verify.as_deref(),
            "AF_ZONE_VERIFY_EXE",
            config.zone_verify_exe.as_deref(),
            exe_dir.as_deref(),
            standard_zone_verify_candidates(exe_dir.as_deref()),
            "Set AF_ZONE_VERIFY_EXE or build native/af_zone_verify",
        );

        let oat_src_root = resolve_dir(
            overrides.oat_src_root.as_deref(),
            "AF_OAT_SRC_ROOT",
            config.oat_src_root.as_deref(),
        );

        Self {
            linker,
            unlinker,
            blender,
            ffmpeg,
            ffprobe,
            af_zone_verify,
            oat_src_root,
        }
    }

    pub fn all_statuses(&self) -> Vec<&ToolStatus> {
        vec![
            &self.linker,
            &self.unlinker,
            &self.blender,
            &self.ffmpeg,
            &self.ffprobe,
            &self.af_zone_verify,
        ]
    }

    pub fn require_linker(&self) -> AfResult<&Path> {
        require_status(&self.linker)
    }

    pub fn require_unlinker(&self) -> AfResult<&Path> {
        require_status(&self.unlinker)
    }

    pub fn require_blender(&self) -> AfResult<&Path> {
        require_status(&self.blender)
    }

    pub fn require_ffmpeg(&self) -> AfResult<&Path> {
        require_status(&self.ffmpeg)
    }

    pub fn require_ffprobe(&self) -> AfResult<&Path> {
        require_status(&self.ffprobe)
    }

    pub fn require_zone_verify(&self) -> AfResult<&Path> {
        require_status(&self.af_zone_verify)
    }
}

fn require_status(status: &ToolStatus) -> AfResult<&Path> {
    status.path.as_deref().ok_or_else(|| {
        let hint = status
            .notes
            .as_deref()
            .unwrap_or("tool binary not found in configured or standard locations");
        AfError::external_tool(&status.name, format!("not found: {hint}"))
    })
}

fn exe_name(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_string()
    }
}

fn env_path(var: &str) -> Option<PathBuf> {
    env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn resolve_dir(
    override_dir: Option<&Path>,
    env_var: &str,
    config_dir: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(p) = override_dir {
        if p.is_dir() {
            return Some(p.to_path_buf());
        }
    }
    if let Some(p) = env_path(env_var) {
        if p.is_dir() {
            return Some(p);
        }
    }
    if let Some(p) = config_dir {
        if p.is_dir() {
            return Some(p.to_path_buf());
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn resolve_oat_tool(
    tool_name: &str,
    binary_name: String,
    override_exe: Option<&Path>,
    override_oat_root: Option<&Path>,
    env_exe_var: &str,
    env_oat_root: Option<&Path>,
    config_exe: Option<&Path>,
    config_oat_root: Option<&Path>,
    exe_dir: Option<&Path>,
) -> ToolStatus {
    // 1. Overrides
    if let Some(p) = override_exe {
        if p.is_file() {
            return ToolStatus::found(tool_name, p.to_path_buf(), ToolSource::Override);
        }
    }
    if let Some(root) = override_oat_root {
        let cand = root.join(&binary_name);
        if cand.is_file() {
            return ToolStatus::found(tool_name, cand, ToolSource::Override);
        }
    }

    // 2. Environment variables
    if let Some(p) = env_path(env_exe_var) {
        if p.is_file() {
            return ToolStatus::found(tool_name, p, ToolSource::EnvVar);
        }
    }
    if let Some(root) = env_oat_root {
        let cand = root.join(&binary_name);
        if cand.is_file() {
            return ToolStatus::found(tool_name, cand, ToolSource::EnvVar);
        }
    }

    // 3. Config file
    if let Some(p) = config_exe {
        if p.is_file() {
            return ToolStatus::found(tool_name, p.to_path_buf(), ToolSource::Config);
        }
    }
    if let Some(root) = config_oat_root {
        let cand = root.join(&binary_name);
        if cand.is_file() {
            return ToolStatus::found(tool_name, cand, ToolSource::Config);
        }
    }

    // 4. Exe-relative bin/
    if let Some(found) = search_exe_relative(exe_dir, &binary_name) {
        return ToolStatus::found(tool_name, found, ToolSource::ExeRelative);
    }

    // 5. PATH
    if let Some(found) = search_path_env(&binary_name) {
        return ToolStatus::found(tool_name, found, ToolSource::PathEnv);
    }

    // 6. Standard OS install dirs
    for cand in standard_oat_candidates(&binary_name) {
        if cand.is_file() {
            return ToolStatus::found(tool_name, cand, ToolSource::StandardDir);
        }
    }

    ToolStatus::not_found(
        tool_name,
        format!("Set AF_OAT_ROOT or {env_exe_var}, or configure oat_root in assetforge.toml"),
    )
}

#[allow(clippy::too_many_arguments)]
fn resolve_tool(
    tool_name: &str,
    binary_name: String,
    override_exe: Option<&Path>,
    env_var: &str,
    config_exe: Option<&Path>,
    exe_dir: Option<&Path>,
    standard_candidates: Vec<PathBuf>,
    hint: &str,
) -> ToolStatus {
    // 1. Override
    if let Some(p) = override_exe {
        if p.is_file() {
            return ToolStatus::found(tool_name, p.to_path_buf(), ToolSource::Override);
        }
    }

    // 2. Env var
    if let Some(p) = env_path(env_var) {
        if p.is_file() {
            return ToolStatus::found(tool_name, p, ToolSource::EnvVar);
        }
    }

    // 3. Config
    if let Some(p) = config_exe {
        if p.is_file() {
            return ToolStatus::found(tool_name, p.to_path_buf(), ToolSource::Config);
        }
    }

    // 4. Exe-relative bin/
    if let Some(found) = search_exe_relative(exe_dir, &binary_name) {
        return ToolStatus::found(tool_name, found, ToolSource::ExeRelative);
    }

    // 5. PATH
    if let Some(found) = search_path_env(&binary_name) {
        return ToolStatus::found(tool_name, found, ToolSource::PathEnv);
    }

    // 6. Standard OS dirs
    for cand in standard_candidates {
        if cand.is_file() {
            return ToolStatus::found(tool_name, cand, ToolSource::StandardDir);
        }
    }

    ToolStatus::not_found(tool_name, hint)
}

fn search_exe_relative(exe_dir: Option<&Path>, binary_name: &str) -> Option<PathBuf> {
    let dir = exe_dir?;
    let candidates = [
        dir.join(binary_name),
        dir.join("bin").join(binary_name),
        dir.parent()
            .map(|p| p.join("bin").join(binary_name))
            .unwrap_or_default(),
    ];
    candidates
        .into_iter()
        .find(|c| !c.as_os_str().is_empty() && c.is_file())
}

fn search_path_env(binary_name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let cand = dir.join(binary_name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

fn standard_blender_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let exe = exe_name("blender");

    #[cfg(windows)]
    {
        for base_var in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(base) = env_path(base_var) {
                let bf = base.join("Blender Foundation");
                if let Ok(rd) = fs::read_dir(&bf) {
                    let mut dirs: Vec<PathBuf> = rd
                        .filter_map(|e| e.ok().map(|entry| entry.path()))
                        .filter(|p| p.is_dir())
                        .collect();
                    // Sort descending so newest Blender version (e.g. Blender 5.3) is picked first.
                    dirs.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
                    for d in dirs {
                        out.push(d.join(&exe));
                    }
                }
            }
        }
        if let Some(local_app) = env_path("LOCALAPPDATA") {
            out.push(local_app.join("Microsoft").join("WinGet").join("Links").join(&exe));
        }
    }

    #[cfg(not(windows))]
    {
        out.push(PathBuf::from("/usr/local/bin").join(&exe));
        out.push(PathBuf::from("/usr/bin").join(&exe));
        out.push(PathBuf::from("/opt/homebrew/bin").join(&exe));
    }

    out
}

fn standard_winget_or_media_candidates(binary_name: String) -> Vec<PathBuf> {
    let mut out = Vec::new();

    #[cfg(windows)]
    {
        if let Some(local_app) = env_path("LOCALAPPDATA") {
            out.push(
                local_app
                    .join("Microsoft")
                    .join("WinGet")
                    .join("Links")
                    .join(&binary_name),
            );
        }
        if let Some(pf) = env_path("ProgramFiles") {
            out.push(pf.join("ffmpeg").join("bin").join(&binary_name));
            out.push(pf.join("FFmpeg").join("bin").join(&binary_name));
        }
        if let Some(pd) = env_path("ProgramData") {
            out.push(pd.join("chocolatey").join("bin").join(&binary_name));
        }
    }

    #[cfg(not(windows))]
    {
        out.push(PathBuf::from("/usr/local/bin").join(&binary_name));
        out.push(PathBuf::from("/usr/bin").join(&binary_name));
        out.push(PathBuf::from("/opt/homebrew/bin").join(&binary_name));
    }

    out
}

fn standard_oat_candidates(binary_name: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();

    #[cfg(windows)]
    {
        if let Some(pf) = env_path("ProgramFiles") {
            out.push(pf.join("OpenAssetTools").join(binary_name));
        }
        if let Some(local_app) = env_path("LOCALAPPDATA") {
            out.push(local_app.join("OpenAssetTools").join(binary_name));
        }
    }

    // Check portable relative `tools/OpenAssetTools*` under current working directory.
    if let Ok(cwd) = env::current_dir() {
        let tools_dir = cwd.join("tools");
        if let Ok(rd) = fs::read_dir(&tools_dir) {
            let mut dirs: Vec<PathBuf> = rd
                .filter_map(|e| e.ok().map(|entry| entry.path()))
                .filter(|p| {
                    p.is_dir()
                        && p.file_name()
                            .and_then(|n| n.to_str())
                            .map(|s| s.to_ascii_lowercase().starts_with("openassettools"))
                            .unwrap_or(false)
                })
                .collect();
            dirs.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
            for d in dirs {
                out.push(d.join(binary_name));
            }
        }
    }

    out
}

fn standard_zone_verify_candidates(exe_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let exe = exe_name("af_zone_verify");

    if let Ok(cwd) = env::current_dir() {
        out.push(cwd.join("build").join("bin").join(&exe));
        out.push(
            cwd.join("build")
                .join("af_zone_verify")
                .join("Release")
                .join(&exe),
        );
        out.push(
            cwd.join("native")
                .join("af_zone_verify")
                .join("build")
                .join("Release")
                .join(&exe),
        );
    }

    if let Some(dir) = exe_dir {
        if let Some(parent) = dir.parent() {
            out.push(parent.join("af_zone_verify").join("Release").join(&exe));
        }
    }

    out
}
