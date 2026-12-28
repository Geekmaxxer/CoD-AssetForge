use std::collections::{HashMap, HashSet};

use af_core::{AfDiagnostic, AfError, AfResult, AfSoundAlias, Severity, TargetGame};

/// Exact 63-column Call of Duty: Black Ops 1 (T5) SoundAlias CSV header (matching retail `cmn_foley.csv`).
pub const T5_SOUNDALIAS_COLUMNS: [&str; 63] = [
    "name",
    "file",
    "template",
    "loadspec",
    "secondary",
    "group",
    "vol_min",
    "vol_max",
    "team_vol_mod",
    "dist_min",
    "dist_max",
    "dist_reverb_max",
    "volume_falloff_curve",
    "reverb_falloff_curve",
    "volume_min_falloff_curve",
    "reverb_min_falloff_curve",
    "limit_count",
    "limit_type",
    "entity_limit_count",
    "entity_limit_type",
    "pitch_min",
    "pitch_max",
    "team_pitch_mod",
    "min_priority",
    "max_priority",
    "min_priority_threshold",
    "max_priority_threshold",
    "spatialized",
    "type",
    "loop",
    "randomize_type",
    "probability",
    "start_delay",
    "reverb_send",
    "duck",
    "pan",
    "center_send",
    "envelop_min",
    "envelop_max",
    "envelop_percentage",
    "occlusion_level",
    "occlusion_wet_dry",
    "is_big",
    "distance_lpf",
    "move_type",
    "move_time",
    "real_delay",
    "subtitle",
    "mature",
    "doppler",
    "futz",
    "context_type",
    "context_value",
    "compression",
    "timescale",
    "music",
    "fade_in",
    "fade_out",
    "pc_format",
    "pause",
    "stop_on_death",
    "bus",
    "snapshot",
];

/// Exact 44-column Call of Duty: World at War (T4) SoundAlias CSV header.
pub const T4_SOUNDALIAS_COLUMNS: [&str; 44] = [
    "name",
    "sequence",
    "file",
    "subtitle",
    "vol_min",
    "vol_max",
    "pitch_min",
    "pitch_max",
    "dist_min",
    "dist_max",
    "dist_reverb_max",
    "channel",
    "type",
    "probability",
    "loop",
    "masterslave",
    "loadspec",
    "secondaryaliasname",
    "chainaliasname",
    "volumefalloffcurve",
    "startdelay",
    "speakermap",
    "reverb",
    "lfe percentage",
    "center percentage",
    "platform",
    "envelop_min",
    "envelop_max",
    "envelop percentage",
    "occlusion_level",
    "occlusion_wet_dry",
    "real_delay",
    "distance_lpf",
    "move_type",
    "move_time",
    "min_priority",
    "max_priority",
    "min_priority_threshold",
    "max_priority_threshold",
    "isbig",
    "limit_count",
    "limit_type",
    "entity_limit_count",
    "entity_limit_type",
];

/// Return the canonical CSV header line for the requested target game.
pub fn soundalias_header(target: TargetGame) -> String {
    match target {
        TargetGame::T5 => T5_SOUNDALIAS_COLUMNS.join(","),
        TargetGame::T4 => T4_SOUNDALIAS_COLUMNS.join(","),
    }
}

/// Generate a T4 (44-column) or T5 (63-column) SoundAlias CSV string.
pub fn generate_soundalias_csv(aliases: &[AfSoundAlias], target: TargetGame) -> AfResult<String> {
    let mut lines = Vec::with_capacity(aliases.len() + 1);
    lines.push(soundalias_header(target));

    for (idx, alias) in aliases.iter().enumerate() {
        if alias.name.trim().is_empty() {
            return Err(AfError::validation(format!(
                "soundalias entry at index {idx} has an empty name"
            )));
        }
        if alias.file_spec.trim().is_empty() {
            return Err(AfError::validation(format!(
                "soundalias '{}' has an empty file_spec",
                alias.name
            )));
        }
        if !alias.vol_min.is_finite()
            || !alias.vol_max.is_finite()
            || !alias.pitch_min.is_finite()
            || !alias.pitch_max.is_finite()
            || !alias.dist_min.is_finite()
            || !alias.dist_max.is_finite()
        {
            return Err(AfError::validation(format!(
                "soundalias '{}' contains non-finite numeric parameters",
                alias.name
            )));
        }

        let row = match target {
            TargetGame::T5 => format_t5_row(alias),
            TargetGame::T4 => format_t4_row(alias),
        };
        lines.push(row);
    }

    let mut out = lines.join("\n");
    out.push('\n');
    Ok(out)
}

fn format_t5_row(a: &AfSoundAlias) -> String {
    let is_music = a.bus.eq_ignore_ascii_case("music");
    let is_streamed = is_music || a.file_spec.to_ascii_lowercase().ends_with(".ogg");
    let spatialized = if a.dist_max <= 0.0 || is_music || a.bus.eq_ignore_ascii_case("ui") {
        "2d"
    } else {
        "3d"
    };
    let sound_type = if is_streamed { "streamed" } else { "loaded" };
    let loop_str = if a.looping { "looping" } else { "nonlooping" };
    let music_str = if is_music { "yes" } else { "no" };
    let group = if a.channel.trim().is_empty() {
        "auto"
    } else {
        a.channel.trim()
    };
    let bus = if a.bus.trim().is_empty() {
        "wpn_plr"
    } else {
        a.bus.trim()
    };

    let vol_min = fmt_num(a.vol_min);
    let vol_max = fmt_num(a.vol_max);
    let dist_min = fmt_num(a.dist_min);
    let dist_max = fmt_num(a.dist_max);
    let pitch_min = fmt_num(a.pitch_min);
    let pitch_max = fmt_num(a.pitch_max);
    let secondary = a.secondary_alias.as_deref().unwrap_or("");
    let subtitle = a.subtitle.as_deref().unwrap_or("");

    let fields: [&str; 63] = [
        a.name.trim(),          // 0: name
        a.file_spec.trim(),     // 1: file
        "",                     // 2: template
        "",                     // 3: loadspec
        secondary,              // 4: secondary
        group,                  // 5: group
        &vol_min,               // 6: vol_min
        &vol_max,               // 7: vol_max
        "1",                    // 8: team_vol_mod
        &dist_min,              // 9: dist_min
        &dist_max,              // 10: dist_max
        &dist_max,              // 11: dist_reverb_max
        "default",              // 12: volume_falloff_curve
        "default",              // 13: reverb_falloff_curve
        "",                     // 14: volume_min_falloff_curve
        "",                     // 15: reverb_min_falloff_curve
        "0",                    // 16: limit_count
        "none",                 // 17: limit_type
        "0",                    // 18: entity_limit_count
        "none",                 // 19: entity_limit_type
        &pitch_min,             // 20: pitch_min
        &pitch_max,             // 21: pitch_max
        "1",                    // 22: team_pitch_mod
        "50",                   // 23: min_priority
        "90",                   // 24: max_priority
        "0",                    // 25: min_priority_threshold
        "1",                    // 26: max_priority_threshold
        spatialized,            // 27: spatialized
        sound_type,             // 28: type
        loop_str,               // 29: loop
        "",                     // 30: randomize_type
        "1",                    // 31: probability
        "0",                    // 32: start_delay
        "0.5",                  // 33: reverb_send
        "",                     // 34: duck
        "",                     // 35: pan
        "0",                    // 36: center_send
        "0",                    // 37: envelop_min
        "0",                    // 38: envelop_max
        "0",                    // 39: envelop_percentage
        "0.5",                  // 40: occlusion_level
        "0",                    // 41: occlusion_wet_dry
        "no",                   // 42: is_big
        "no",                   // 43: distance_lpf
        "none",                 // 44: move_type
        "0",                    // 45: move_time
        "0",                    // 46: real_delay
        subtitle,               // 47: subtitle
        "no",                   // 48: mature
        "no",                   // 49: doppler
        "no",                   // 50: futz
        "",                     // 51: context_type
        "",                     // 52: context_value
        "",                     // 53: compression
        "yes",                  // 54: timescale
        music_str,              // 55: music
        "0",                    // 56: fade_in
        "0",                    // 57: fade_out
        "pcm",                  // 58: pc_format
        "yes",                  // 59: pause
        "no",                   // 60: stop_on_death
        bus,                    // 61: bus
        "",                     // 62: snapshot
    ];

    fields
        .iter()
        .map(|f| escape_csv_field(f))
        .collect::<Vec<_>>()
        .join(",")
}

fn format_t4_row(a: &AfSoundAlias) -> String {
    let is_music = a.bus.eq_ignore_ascii_case("music");
    let sound_type = if is_music { "streamed" } else { "loaded" };
    let loop_str = if a.looping { "looping" } else { "nonlooping" };
    let channel = if a.channel.trim().is_empty() {
        "auto"
    } else {
        a.channel.trim()
    };

    let vol_min = fmt_num(a.vol_min);
    let vol_max = fmt_num(a.vol_max);
    let pitch_min = fmt_num(a.pitch_min);
    let pitch_max = fmt_num(a.pitch_max);
    let dist_min = fmt_num(a.dist_min);
    let dist_max = fmt_num(a.dist_max);
    let secondary = a.secondary_alias.as_deref().unwrap_or("");
    let subtitle = a.subtitle.as_deref().unwrap_or("");

    let fields: [&str; 44] = [
        a.name.trim(),      // 0: name
        "",                 // 1: sequence
        a.file_spec.trim(), // 2: file
        subtitle,           // 3: subtitle
        &vol_min,           // 4: vol_min
        &vol_max,           // 5: vol_max
        &pitch_min,         // 6: pitch_min
        &pitch_max,         // 7: pitch_max
        &dist_min,          // 8: dist_min
        &dist_max,          // 9: dist_max
        &dist_max,          // 10: dist_reverb_max
        channel,            // 11: channel
        sound_type,         // 12: type
        "1",                // 13: probability
        loop_str,           // 14: loop
        "",                 // 15: masterslave
        "",                 // 16: loadspec
        secondary,          // 17: secondaryaliasname
        "",                 // 18: chainaliasname
        "default",          // 19: volumefalloffcurve
        "0",                // 20: startdelay
        "",                 // 21: speakermap
        "yes",              // 22: reverb
        "0",                // 23: lfe percentage
        "0",                // 24: center percentage
        "",                 // 25: platform
        "0",                // 26: envelop_min
        "0",                // 27: envelop_max
        "0",                // 28: envelop percentage
        "0.5",              // 29: occlusion_level
        "0",                // 30: occlusion_wet_dry
        "0",                // 31: real_delay
        "no",               // 32: distance_lpf
        "none",             // 33: move_type
        "0",                // 34: move_time
        "50",               // 35: min_priority
        "90",               // 36: max_priority
        "0",                // 37: min_priority_threshold
        "1",                // 38: max_priority_threshold
        "no",               // 39: isbig
        "0",                // 40: limit_count
        "none",             // 41: limit_type
        "0",                // 42: entity_limit_count
        "none",             // 43: entity_limit_type
    ];

    fields
        .iter()
        .map(|f| escape_csv_field(f))
        .collect::<Vec<_>>()
        .join(",")
}

fn fmt_num(v: f32) -> String {
    if (v.fract()).abs() < 1e-6 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn escape_csv_field(field: &str) -> String {
    if field.contains(',') || field.contains('"') || field.contains('\n') || field.contains('\r') {
        let escaped = field.replace('"', "\"\"");
        format!("\"{escaped}\"")
    } else {
        field.to_string()
    }
}

/// Parse a single CSV line supporting RFC 4180 quotes without panicking on malformed input.
fn parse_csv_line(line: &str) -> AfResult<Vec<String>> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    current.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                current.push(c);
            }
        } else {
            match c {
                ',' => {
                    fields.push(std::mem::take(&mut current));
                }
                '"' if current.is_empty() => {
                    in_quotes = true;
                }
                _ => current.push(c),
            }
        }
    }

    if in_quotes {
        return Err(AfError::parse("unterminated quoted field in SoundAlias CSV"));
    }

    fields.push(current);
    Ok(fields)
}

/// Parse a T4 or T5 SoundAlias CSV document into `AfSoundAlias` records.
pub fn parse_soundalias_csv(text: &str, target: TargetGame) -> AfResult<Vec<AfSoundAlias>> {
    let cleaned = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let mut header_map: Option<HashMap<String, usize>> = None;
    let mut aliases = Vec::new();

    for (line_idx, raw_line) in cleaned.lines().enumerate() {
        let line_no = line_idx + 1;
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        let cols = parse_csv_line(raw_line)
            .map_err(|e| AfError::parse(format!("line {line_no}: {e}")))?;

        let Some(ref hmap) = header_map else {
            let mut map = HashMap::with_capacity(cols.len());
            for (i, col) in cols.iter().enumerate() {
                let key = col.trim().to_ascii_lowercase();
                if !key.is_empty() {
                    map.entry(key).or_insert(i);
                }
            }
            if !map.contains_key("name") || !map.contains_key("file") {
                return Err(AfError::parse(format!(
                    "line {line_no}: SoundAlias CSV header missing required 'name' and/or 'file' columns"
                )));
            }
            header_map = Some(map);
            continue;
        };

        let get_col = |key: &str| -> &str {
            hmap.get(key)
                .and_then(|&idx| cols.get(idx))
                .map(|s| s.trim())
                .unwrap_or("")
        };

        let name = get_col("name");
        let file_spec = get_col("file");
        if name.is_empty() && file_spec.is_empty() {
            continue;
        }

        let vol_min = parse_opt_f32(get_col("vol_min"), 0.85, "vol_min", line_no)?;
        let vol_max = parse_opt_f32(get_col("vol_max"), vol_min, "vol_max", line_no)?;
        let pitch_min = parse_opt_f32(get_col("pitch_min"), 1.0, "pitch_min", line_no)?;
        let pitch_max = parse_opt_f32(get_col("pitch_max"), pitch_min, "pitch_max", line_no)?;
        let dist_min = parse_opt_f32(get_col("dist_min"), 100.0, "dist_min", line_no)?;
        let dist_max = parse_opt_f32(get_col("dist_max"), 2400.0, "dist_max", line_no)?;

        let loop_val = get_col("loop").to_ascii_lowercase();
        let looping = match loop_val.as_str() {
            "" | "nonlooping" | "no" | "0" | "false" => false,
            "looping" | "yes" | "1" | "true" => true,
            other => {
                return Err(AfError::parse(format!(
                    "line {line_no}: invalid loop value '{other}' (expected 'looping' or 'nonlooping')"
                )));
            }
        };

        let type_val = get_col("type").to_ascii_lowercase();
        if !type_val.is_empty()
            && !matches!(type_val.as_str(), "loaded" | "streamed" | "primed")
        {
            return Err(AfError::parse(format!(
                "line {line_no}: invalid soundalias type '{type_val}' (expected 'loaded', 'streamed', or 'primed')"
            )));
        }

        let channel = match target {
            TargetGame::T5 => {
                let g = get_col("group");
                if !g.is_empty() {
                    g.to_string()
                } else {
                    let c = get_col("channel");
                    if c.is_empty() {
                        "auto".to_string()
                    } else {
                        c.to_string()
                    }
                }
            }
            TargetGame::T4 => {
                let c = get_col("channel");
                if !c.is_empty() {
                    c.to_string()
                } else {
                    let g = get_col("group");
                    if g.is_empty() {
                        "auto".to_string()
                    } else {
                        g.to_string()
                    }
                }
            }
        };

        let bus = {
            let b = get_col("bus");
            if !b.is_empty() {
                b.to_string()
            } else if type_val == "streamed" || get_col("music").eq_ignore_ascii_case("yes") {
                "music".to_string()
            } else {
                "wpn_plr".to_string()
            }
        };

        let secondary_raw = match target {
            TargetGame::T5 => {
                let s = get_col("secondary");
                if !s.is_empty() {
                    s
                } else {
                    get_col("secondaryaliasname")
                }
            }
            TargetGame::T4 => {
                let s = get_col("secondaryaliasname");
                if !s.is_empty() {
                    s
                } else {
                    get_col("secondary")
                }
            }
        };
        let secondary_alias = if secondary_raw.is_empty() {
            None
        } else {
            Some(secondary_raw.to_string())
        };

        let subtitle_raw = get_col("subtitle");
        let subtitle = if subtitle_raw.is_empty() {
            None
        } else {
            Some(subtitle_raw.to_string())
        };

        aliases.push(AfSoundAlias {
            name: name.to_string(),
            file_spec: file_spec.to_string(),
            vol_min,
            vol_max,
            pitch_min,
            pitch_max,
            dist_min,
            dist_max,
            channel,
            bus,
            looping,
            secondary_alias,
            subtitle,
            target,
        });
    }

    if header_map.is_none() {
        return Err(AfError::parse("SoundAlias CSV is empty or has no header row"));
    }

    Ok(aliases)
}

fn parse_opt_f32(raw: &str, default: f32, field: &str, line_no: usize) -> AfResult<f32> {
    if raw.is_empty() {
        return Ok(default);
    }
    let parsed = raw.parse::<f32>().map_err(|_| {
        AfError::parse(format!(
            "line {line_no}: invalid float '{raw}' in column '{field}'"
        ))
    })?;
    if !parsed.is_finite() {
        return Err(AfError::parse(format!(
            "line {line_no}: non-finite float '{raw}' in column '{field}'"
        )));
    }
    Ok(parsed)
}

/// Validate a list of SoundAlias records, reporting collisions, invalid ranges,
/// and invalid looping/loaded/streamed configurations.
pub fn validate_soundaliases(aliases: &[AfSoundAlias]) -> Vec<AfDiagnostic> {
    let mut diags = Vec::new();
    let mut seen_exact: HashSet<(String, String)> = HashSet::with_capacity(aliases.len());
    let mut seen_names: HashMap<String, usize> = HashMap::with_capacity(aliases.len());

    for (idx, alias) in aliases.iter().enumerate() {
        let label = if alias.name.trim().is_empty() {
            format!("alias[{idx}]")
        } else {
            alias.name.clone()
        };

        if alias.name.trim().is_empty() {
            diags.push(
                AfDiagnostic::new(
                    Severity::Error,
                    "SA_EMPTY_NAME",
                    "soundalias name must not be empty",
                )
                .with_asset(label.clone()),
            );
        }

        if alias.file_spec.trim().is_empty() {
            diags.push(
                AfDiagnostic::new(
                    Severity::Error,
                    "SA_EMPTY_FILE",
                    "soundalias file_spec must not be empty",
                )
                .with_asset(label.clone()),
            );
        } else {
            let f = alias.file_spec.trim();
            if f.starts_with('/') || f.starts_with('\\') || f.contains(':') {
                diags.push(
                    AfDiagnostic::new(
                        Severity::Warning,
                        "SA_NON_RELATIVE_PATH",
                        format!("soundalias file_spec '{f}' should be a relative sound path"),
                    )
                    .with_asset(label.clone()),
                );
            }
            if alias.target == TargetGame::T4 && f.to_ascii_lowercase().ends_with(".ogg") {
                diags.push(
                    AfDiagnostic::new(
                        Severity::Error,
                        "SA_INVALID_STREAM_FORMAT",
                        format!(
                            "T4 (World at War) does not support OGG streaming for '{f}'; use 16-bit PCM WAV"
                        ),
                    )
                    .with_asset(label.clone()),
                );
            }
        }

        // Duplicate collision checks
        if !alias.name.trim().is_empty() {
            let name_lower = alias.name.trim().to_ascii_lowercase();
            let file_lower = alias.file_spec.trim().to_ascii_lowercase();
            if !seen_exact.insert((name_lower.clone(), file_lower)) {
                diags.push(
                    AfDiagnostic::new(
                        Severity::Error,
                        "SA_DUPLICATE_ALIAS",
                        format!(
                            "exact duplicate soundalias collision for '{}' pointing to '{}'",
                            alias.name, alias.file_spec
                        ),
                    )
                    .with_asset(label.clone()),
                );
            } else if let Some(&first_idx) = seen_names.get(&name_lower) {
                diags.push(
                    AfDiagnostic::new(
                        Severity::Warning,
                        "SA_DUPLICATE_ALIAS_NAME",
                        format!(
                            "duplicate soundalias name '{}' (first seen at index {first_idx}); ensure randomize variants are intentional",
                            alias.name
                        ),
                    )
                    .with_asset(label.clone()),
                );
            } else {
                seen_names.insert(name_lower, idx);
            }
        }

        // Volume validation
        if !alias.vol_min.is_finite()
            || !alias.vol_max.is_finite()
            || alias.vol_min < 0.0
            || alias.vol_max < 0.0
            || alias.vol_min > 2.0
            || alias.vol_max > 2.0
        {
            diags.push(
                AfDiagnostic::new(
                    Severity::Error,
                    "SA_INVALID_VOLUME",
                    format!(
                        "invalid volume values (vol_min={}, vol_max={}); expected 0.0..=2.0",
                        alias.vol_min, alias.vol_max
                    ),
                )
                .with_asset(label.clone()),
            );
        } else if alias.vol_min > alias.vol_max {
            diags.push(
                AfDiagnostic::new(
                    Severity::Error,
                    "SA_INVALID_VOLUME_RANGE",
                    format!(
                        "vol_min ({}) exceeds vol_max ({})",
                        alias.vol_min, alias.vol_max
                    ),
                )
                .with_asset(label.clone()),
            );
        }

        // Pitch validation
        if !alias.pitch_min.is_finite()
            || !alias.pitch_max.is_finite()
            || alias.pitch_min <= 0.0
            || alias.pitch_max <= 0.0
            || alias.pitch_max > 4.0
        {
            diags.push(
                AfDiagnostic::new(
                    Severity::Error,
                    "SA_INVALID_PITCH",
                    format!(
                        "invalid pitch values (pitch_min={}, pitch_max={}); expected (0.0, 4.0]",
                        alias.pitch_min, alias.pitch_max
                    ),
                )
                .with_asset(label.clone()),
            );
        } else if alias.pitch_min > alias.pitch_max {
            diags.push(
                AfDiagnostic::new(
                    Severity::Error,
                    "SA_INVALID_PITCH_RANGE",
                    format!(
                        "pitch_min ({}) exceeds pitch_max ({})",
                        alias.pitch_min, alias.pitch_max
                    ),
                )
                .with_asset(label.clone()),
            );
        }

        // Distance validation
        if !alias.dist_min.is_finite()
            || !alias.dist_max.is_finite()
            || alias.dist_min < 0.0
            || alias.dist_max < 0.0
        {
            diags.push(
                AfDiagnostic::new(
                    Severity::Error,
                    "SA_INVALID_DISTANCE",
                    format!(
                        "invalid distance values (dist_min={}, dist_max={}); expected >= 0.0",
                        alias.dist_min, alias.dist_max
                    ),
                )
                .with_asset(label.clone()),
            );
        } else if alias.dist_max > 0.0 && alias.dist_min > alias.dist_max {
            diags.push(
                AfDiagnostic::new(
                    Severity::Error,
                    "SA_INVALID_DISTANCE_RANGE",
                    format!(
                        "dist_min ({}) exceeds dist_max ({})",
                        alias.dist_min, alias.dist_max
                    ),
                )
                .with_asset(label.clone()),
            );
        }

        // Looping / loaded / streamed consistency checks
        if alias.looping {
            if alias.secondary_alias.is_some() {
                diags.push(
                    AfDiagnostic::new(
                        Severity::Warning,
                        "SA_LOOP_SECONDARY",
                        "looping soundalias should not chain a secondary_alias",
                    )
                    .with_asset(label.clone()),
                );
            }
            if alias.bus.eq_ignore_ascii_case("ui") {
                diags.push(
                    AfDiagnostic::new(
                        Severity::Warning,
                        "SA_LOOP_UI_BUS",
                        "looping soundalias assigned to one-shot 'ui' bus",
                    )
                    .with_asset(label.clone()),
                );
            }
        }

        if alias.bus.eq_ignore_ascii_case("music") && alias.dist_max > 0.0 {
            diags.push(
                AfDiagnostic::new(
                    Severity::Warning,
                    "SA_STREAMED_MUSIC_3D",
                    "streamed music alias has non-zero dist_max; 2D music aliases typically set dist_max=0",
                )
                .with_asset(label.clone()),
            );
        }

        if let Some(ref sec) = alias.secondary_alias {
            if sec.eq_ignore_ascii_case(&alias.name) {
                diags.push(
                    AfDiagnostic::new(
                        Severity::Error,
                        "SA_SELF_SECONDARY",
                        "soundalias secondary_alias references itself (infinite recursion)",
                    )
                    .with_asset(label),
                );
            }
        }
    }

    diags
}
