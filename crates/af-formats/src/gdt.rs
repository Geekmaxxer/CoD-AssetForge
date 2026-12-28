use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use af_core::{AfError, AfResult};
use serde::{Deserialize, Serialize};

const PLACEHOLDER_TOKENS: &[&str] = &[
    "$white",
    "$black",
    "$gray",
    "$color",
    "$occlusion",
    "$reveal",
    "$normal",
    "$gloss",
    "$spec",
    "$identity",
    "$camo_base",
];

/// Returns `true` if `name_or_path` refers to an engine placeholder or synthetic dummy texture
/// (`$white`, `$black`, `tv_lookup`, etc.) that should never be treated as an artist texture.
pub fn is_placeholder_image(name_or_path: &str) -> bool {
    let trimmed = name_or_path.trim();
    if trimmed.is_empty() {
        return true;
    }
    let normalized = trimmed.replace('\\', "/");
    let stem = Path::new(&normalized)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&normalized)
        .to_ascii_lowercase();
    if stem.is_empty() || stem.starts_with('$') {
        return true;
    }
    if PLACEHOLDER_TOKENS.iter().any(|tok| stem.contains(tok)) {
        return true;
    }
    matches!(stem.as_str(), "tv_lookup" | "__fallback_solid__")
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GdtEntry {
    pub name: String,
    pub gdf_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub fields: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GdtImage {
    pub name: String,
    pub gdf_type: String,
    pub base_image: String,
    pub semantic: String,
    pub compression_method: String,
    pub fields: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GdtMaterial {
    pub name: String,
    pub material_type: String,
    pub surface_type: String,
    pub color_map: String,
    pub normal_map: String,
    pub spec_color_map: String,
    pub cosine_power_map: String,
    pub emissive_map: String,
    pub detail_map: String,
    pub alpha_reveal_map: String,
    pub occ_map: String,
    pub blend_func: String,
    pub alpha_test: String,
    pub resolved_color_image: String,
    pub resolved_normal_image: String,
    pub resolved_spec_image: String,
    pub resolved_emissive_image: String,
    pub fields: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GdtWeapon {
    pub name: String,
    pub display_name: String,
    pub gun_model: String,
    pub world_model: String,
    pub hand_model: String,
    pub hide_tags: Vec<String>,
    pub fields: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GdtDatabase {
    pub entries: Vec<GdtEntry>,
    pub images: BTreeMap<String, GdtImage>,
    pub materials: BTreeMap<String, GdtMaterial>,
    pub weapons: BTreeMap<String, GdtWeapon>,
}

impl GdtDatabase {
    /// Merge another parsed GDT database into this one and re-run Pass 2 resolution.
    pub fn merge(&mut self, other: Self) {
        self.entries.extend(other.entries);
        self.rebuild_typed_views();
    }

    /// Pass 2: resolve `image.gdf`/`ximage.gdf` references into `materials` and `weapons`,
    /// rejecting placeholder images (`$white`, `$black`, `tv_lookup`, etc.).
    pub fn rebuild_typed_views(&mut self) {
        self.images.clear();
        self.materials.clear();
        self.weapons.clear();

        // First collect all images (image.gdf and ximage.gdf).
        for entry in &self.entries {
            let gdf_low = entry.gdf_type.to_ascii_lowercase();
            if gdf_low == "image.gdf" || gdf_low == "ximage.gdf" {
                let base_image = entry
                    .fields
                    .get("baseImage")
                    .or_else(|| entry.fields.get("filename"))
                    .cloned()
                    .unwrap_or_default();
                let key = entry.name.to_ascii_lowercase();
                self.images.insert(
                    key,
                    GdtImage {
                        name: entry.name.clone(),
                        gdf_type: entry.gdf_type.clone(),
                        base_image,
                        semantic: entry.fields.get("semantic").cloned().unwrap_or_default(),
                        compression_method: entry
                            .fields
                            .get("compressionMethod")
                            .cloned()
                            .unwrap_or_default(),
                        fields: entry.fields.clone(),
                    },
                );
            }
        }

        let resolve_map = |raw: &str, images: &BTreeMap<String, GdtImage>| -> String {
            let trimmed = raw.trim();
            if trimmed.is_empty() || is_placeholder_image(trimmed) {
                return String::new();
            }
            let low = trimmed.to_ascii_lowercase();
            if let Some(img) = images.get(&low) {
                if !img.base_image.is_empty() && !is_placeholder_image(&img.base_image) {
                    return img.base_image.clone();
                }
            }
            trimmed.to_string()
        };

        // Second pass: build resolved materials and bulletweapon entries.
        for entry in &self.entries {
            let gdf_low = entry.gdf_type.to_ascii_lowercase();
            if gdf_low == "material.gdf" {
                let get_clean = |k: &str| -> String {
                    let v = entry.fields.get(k).map(String::as_str).unwrap_or("").trim();
                    if is_placeholder_image(v) {
                        String::new()
                    } else {
                        v.to_string()
                    }
                };

                let color_map = get_clean("colorMap");
                let mut normal_map = get_clean("normalMap");
                let detail_map = get_clean("detailMap");
                if normal_map.is_empty() && !detail_map.is_empty() {
                    // Preserve detailMap separately; also resolve emissive/normal cleanly.
                    normal_map = String::new();
                }
                let spec_color_map = get_clean("specColorMap");
                let cosine_power_map = get_clean("cosinePowerMap");
                let emissive_map = {
                    let em = get_clean("emissiveMap");
                    if em.is_empty() {
                        get_clean("emissiveColorMap")
                    } else {
                        em
                    }
                };
                let alpha_reveal_map = get_clean("alphaRevealMap");
                let occ_map = get_clean("occMap");

                let resolved_color = resolve_map(&color_map, &self.images);
                let resolved_normal = resolve_map(&normal_map, &self.images);
                let resolved_spec = if !spec_color_map.is_empty() {
                    resolve_map(&spec_color_map, &self.images)
                } else {
                    resolve_map(&cosine_power_map, &self.images)
                };
                let resolved_emissive = if !emissive_map.is_empty() {
                    resolve_map(&emissive_map, &self.images)
                } else {
                    String::new()
                };

                let mat = GdtMaterial {
                    name: entry.name.clone(),
                    material_type: entry
                        .fields
                        .get("materialType")
                        .cloned()
                        .unwrap_or_default(),
                    surface_type: entry
                        .fields
                        .get("surfaceType")
                        .or_else(|| entry.fields.get("glossSurfaceType"))
                        .cloned()
                        .unwrap_or_default(),
                    color_map,
                    normal_map,
                    spec_color_map,
                    cosine_power_map,
                    emissive_map,
                    detail_map,
                    alpha_reveal_map,
                    occ_map,
                    blend_func: entry.fields.get("blendFunc").cloned().unwrap_or_default(),
                    alpha_test: entry.fields.get("alphaTest").cloned().unwrap_or_default(),
                    resolved_color_image: resolved_color,
                    resolved_normal_image: resolved_normal,
                    resolved_spec_image: resolved_spec,
                    resolved_emissive_image: resolved_emissive,
                    fields: entry.fields.clone(),
                };
                self.materials
                    .insert(entry.name.to_ascii_lowercase(), mat);
            } else if gdf_low == "bulletweapon.gdf" || gdf_low.ends_with("weapon.gdf") {
                let raw_hide = entry
                    .fields
                    .get("hideTags")
                    .map(String::as_str)
                    .unwrap_or("");
                let hide_tags = parse_hide_tags(raw_hide);

                let weapon = GdtWeapon {
                    name: entry.name.clone(),
                    display_name: entry
                        .fields
                        .get("displayName")
                        .cloned()
                        .unwrap_or_default(),
                    gun_model: entry.fields.get("gunModel").cloned().unwrap_or_default(),
                    world_model: entry.fields.get("worldModel").cloned().unwrap_or_default(),
                    hand_model: entry.fields.get("handModel").cloned().unwrap_or_default(),
                    hide_tags,
                    fields: entry.fields.clone(),
                };
                self.weapons
                    .insert(entry.name.to_ascii_lowercase(), weapon);
            }
        }
    }
}

fn parse_hide_tags(raw: &str) -> Vec<String> {
    // Handle both literal "\r\n" / "\n" escape sequences and actual newlines.
    let unescaped = raw
        .replace("\\r\\n", "\n")
        .replace("\\n", "\n")
        .replace("\\r", "\n")
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    unescaped
        .split(|c: char| c == '\n' || c.is_whitespace())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// Extract quoted strings from a single GDT line, preserving backslash escapes inside values
/// and rejecting unterminated `"..."` quotes.
fn extract_quoted_tokens(line: &str, line_no: usize) -> AfResult<Vec<String>> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            i += 1;
            let mut val = String::new();
            let mut seg_start = i;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                    // Count preceding backslashes to distinguish `\"` from `\\"`.
                    let mut bs = 0usize;
                    let mut j = i;
                    while j > seg_start && bytes[j - 1] == b'\\' {
                        bs += 1;
                        j -= 1;
                    }
                    if bs.is_multiple_of(2) {
                        val.push_str(&line[seg_start..i]);
                        val.push('"');
                        i += 2;
                        seg_start = i;
                        continue;
                    }
                }
                if bytes[i] == b'"' {
                    val.push_str(&line[seg_start..i]);
                    closed = true;
                    i += 1;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err(AfError::parse(format!(
                    "GDT line {}: unterminated string literal",
                    line_no + 1
                )));
            }
            out.push(val);
        } else {
            i += 1;
        }
    }
    Ok(out)
}

/// Update `brace_depth` for any unquoted `{` or `}` characters on `line`, returning an error
/// immediately if depth ever becomes negative.
fn scan_unquoted_braces(line: &str, line_no: usize, brace_depth: &mut i32) -> AfResult<()> {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    let mut in_quotes = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_quotes {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_quotes = false;
            }
        } else {
            match b {
                b'"' => in_quotes = true,
                b'{' => *brace_depth += 1,
                b'}' => {
                    *brace_depth -= 1;
                    if *brace_depth < 0 {
                        return Err(AfError::parse(format!(
                            "GDT line {}: unexpected '}}'",
                            line_no + 1
                        )));
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    Ok(())
}

/// Two-pass `.gdt` parser supporting `"image.gdf"`, `"ximage.gdf"`, `"material.gdf"`,
/// `"bulletweapon.gdf"`, and arbitrary `.gdf` asset records.
pub fn parse_gdt(text: &str) -> AfResult<GdtDatabase> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim().is_empty() {
        return Err(AfError::parse("empty GDT file"));
    }

    let mut entries: Vec<GdtEntry> = Vec::new();
    let mut current: Option<GdtEntry> = None;
    let mut inside_entry_body = false;
    let mut brace_depth: i32 = 0;

    // Pass 1: parse raw GDT blocks into GdtEntry records.
    for (line_no, raw_line) in text.lines().enumerate() {
        let s = raw_line.trim();
        if s.is_empty() || s.starts_with("//") {
            continue;
        }

        if s.chars().all(|c| c == '{' || c.is_whitespace()) && s.contains('{') {
            let opens = s.chars().filter(|&c| c == '{').count() as i32;
            brace_depth += opens;
            if current.is_some() && !inside_entry_body {
                inside_entry_body = true;
            }
            continue;
        }
        if s.chars().all(|c| c == '}' || c.is_whitespace()) && s.contains('}') {
            let closes = s.chars().filter(|&c| c == '}').count() as i32;
            if brace_depth - closes < 0 {
                return Err(AfError::parse(format!(
                    "GDT line {}: unexpected '}}'",
                    line_no + 1
                )));
            }
            for _ in 0..closes {
                brace_depth -= 1;
                if inside_entry_body {
                    if let Some(entry) = current.take() {
                        entries.push(entry);
                    }
                    inside_entry_body = false;
                }
            }
            continue;
        }

        let toks = extract_quoted_tokens(s, line_no)?;

        if !inside_entry_body {
            // Entry header: "name" ( "type.gdf" ) or "name" [ "parent" ]
            if toks.len() >= 2 && s.contains('(') {
                current = Some(GdtEntry {
                    name: toks[0].clone(),
                    gdf_type: toks[1].clone(),
                    parent: None,
                    fields: BTreeMap::new(),
                });
                if s.ends_with('{') {
                    brace_depth += 1;
                    inside_entry_body = true;
                }
            } else if toks.len() >= 2 && s.contains('[') {
                current = Some(GdtEntry {
                    name: toks[0].clone(),
                    gdf_type: String::new(),
                    parent: Some(toks[1].clone()),
                    fields: BTreeMap::new(),
                });
                if s.ends_with('{') {
                    brace_depth += 1;
                    inside_entry_body = true;
                }
            } else {
                scan_unquoted_braces(s, line_no, &mut brace_depth)?;
            }
        } else if let Some(ref mut entry) = current {
            if toks.len() >= 2 {
                entry.fields.insert(toks[0].clone(), toks[1].clone());
            } else {
                scan_unquoted_braces(s, line_no, &mut brace_depth)?;
            }
        }
    }

    if brace_depth != 0 {
        return Err(AfError::parse(format!(
            "GDT EOF: unclosed '{{' (brace depth {brace_depth})"
        )));
    }
    if current.is_some() {
        return Err(AfError::parse(
            "GDT EOF: incomplete asset block without closing body",
        ));
    }
    if entries.is_empty() {
        return Err(AfError::parse("GDT file contains no valid asset blocks"));
    }

    let mut db = GdtDatabase {
        entries,
        ..Default::default()
    };
    // Pass 2: resolve references and reject placeholder images.
    db.rebuild_typed_views();
    Ok(db)
}

/// Parse and merge multiple `.gdt` files from disk into a single resolved `GdtDatabase`.
pub fn parse_gdt_files(paths: &[PathBuf]) -> AfResult<GdtDatabase> {
    let mut combined = GdtDatabase::default();
    for path in paths {
        let text = fs::read_to_string(path)?;
        let parsed = parse_gdt(&text)?;
        combined.entries.extend(parsed.entries);
    }
    combined.rebuild_typed_views();
    Ok(combined)
}

/// Serialize a `GdtDatabase` back into standard Call of Duty `.gdt` text format.
pub fn write_gdt(db: &GdtDatabase) -> String {
    let mut out = String::with_capacity(2048);
    let _ = writeln!(out, "{{");
    for entry in &db.entries {
        if let Some(ref parent) = entry.parent {
            let _ = writeln!(out, "\t\"{}\" [ \"{}\" ]", entry.name, parent);
        } else {
            let _ = writeln!(out, "\t\"{}\" ( \"{}\" )", entry.name, entry.gdf_type);
        }
        let _ = writeln!(out, "\t{{");
        for (k, v) in &entry.fields {
            let escaped = v.replace('"', "\\\"");
            let _ = writeln!(out, "\t\t\"{k}\" \"{escaped}\"");
        }
        let _ = writeln!(out, "\t}}");
    }
    let _ = writeln!(out, "}}");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_gdt_strict_error_checks() {
        // Empty and whitespace-only
        assert!(parse_gdt("").is_err());
        assert!(parse_gdt("   \r\n\t  ").is_err());

        // Comments-only / empty braces / garbage with 0 valid asset blocks
        assert!(parse_gdt("// comment only\n").is_err());
        assert!(parse_gdt("{\n}\n").is_err());
        assert!(parse_gdt("not a valid gdt at all\n").is_err());

        // Negative brace depth
        assert!(parse_gdt("}").is_err());
        assert!(parse_gdt("{\n}\n}\n").is_err());

        // Unclosed '{' at EOF
        let unclosed = "{\n\t\"a\" ( \"image.gdf\" )\n\t{\n\t\t\"baseImage\" \"x.png\"\n\t}\n";
        assert!(parse_gdt(unclosed).is_err());

        // Unterminated quote on a line
        let bad_quote = "{\n\t\"a\" ( \"image.gdf\" )\n\t{\n\t\t\"baseImage\" \"x.png\n\t}\n}\n";
        assert!(parse_gdt(bad_quote).is_err());

        // Escaped quotes and trailing double-backslash paths parse cleanly
        let escaped = "{\n\t\"a\" ( \"image.gdf\" )\n\t{\n\t\t\"baseImage\" \"dir\\\\sub\\\\\"\n\t\t\"note\" \"quoted \\\"ok\\\"\"\n\t}\n}\n";
        let db = parse_gdt(escaped).expect("escaped gdt");
        assert_eq!(db.entries.len(), 1);
        assert_eq!(
            db.entries[0].fields.get("baseImage").map(String::as_str),
            Some("dir\\\\sub\\\\")
        );
        assert_eq!(
            db.entries[0].fields.get("note").map(String::as_str),
            Some("quoted \"ok\"")
        );
    }
}
