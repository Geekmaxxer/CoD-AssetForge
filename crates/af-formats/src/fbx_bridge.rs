use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use af_core::{AfError, AfMesh, AfResult};

use crate::gltf_io::read_glb;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Import an `.fbx` file into `AfMesh` by invoking headless Blender (`blender_exe`)
/// with `presets/blender/blender_fbx_bridge.py` to export a temporary glTF 2.0 `.glb`.
///
/// The temporary `.glb` is always cleaned up after reading.
pub fn import_fbx_via_blender(
    blender_exe: &Path,
    script_path: &Path,
    fbx_path: &Path,
    temp_dir: &Path,
) -> AfResult<AfMesh> {
    if !blender_exe.is_file() {
        return Err(AfError::external_tool(
            "blender",
            format!("Blender executable not found at '{}'", blender_exe.display()),
        ));
    }
    if !script_path.is_file() {
        return Err(AfError::invalid_input(format!(
            "FBX bridge script not found at '{}'",
            script_path.display()
        )));
    }
    if !fbx_path.is_file() {
        return Err(AfError::invalid_input(format!(
            "FBX input file not found at '{}'",
            fbx_path.display()
        )));
    }

    fs::create_dir_all(temp_dir)?;
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let stem = fbx_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("fbx_import");
    let out_glb = temp_dir.join(format!("af_fbx_{pid}_{seq}_{stem}.glb"));

    let output = Command::new(blender_exe)
        .arg("--background")
        .arg("--factory-startup")
        .arg("--python")
        .arg(script_path)
        .arg("--")
        .arg("--input")
        .arg(fbx_path)
        .arg("--output")
        .arg(&out_glb)
        .output()
        .map_err(|e| {
            AfError::external_tool("blender", format!("failed to launch Blender process: {e}"))
        })?;

    if !output.status.success() {
        let _ = fs::remove_file(&out_glb);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(AfError::external_tool(
            "blender",
            format!(
                "Blender FBX bridge exited with status {}: stderr='{}' stdout='{}'",
                output.status,
                stderr.trim(),
                stdout.trim()
            ),
        ));
    }

    if !out_glb.is_file() {
        return Err(AfError::external_tool(
            "blender",
            format!(
                "Blender FBX bridge completed without creating '{}'",
                out_glb.display()
            ),
        ));
    }

    let glb_bytes = fs::read(&out_glb)?;
    let _ = fs::remove_file(&out_glb);

    let mut mesh = read_glb(&glb_bytes)?;
    if mesh.name.is_empty() {
        mesh.name = stem.to_string();
    }
    Ok(mesh)
}
