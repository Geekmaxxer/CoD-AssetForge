use std::collections::BTreeMap;
use std::fmt::Write as _;

use af_core::{
    AfAnim, AfAnimBoneTrack, AfAnimType, AfError, AfNotetrack, AfResult, Mat3, Quat, Vec3,
};

use crate::io_util::{check_cap, finite_or, MAX_BONES, MAX_FRAMES, MAX_NOTETRACKS};

#[derive(Debug, Clone, Default)]
struct Sample {
    pos: Option<Vec3>,
    scale: Option<Vec3>,
    axis_x: Option<Vec3>,
    axis_y: Option<Vec3>,
    axis_z: Option<Vec3>,
}

fn split_nums(rest: &str) -> Vec<&str> {
    rest.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|t| !t.is_empty())
        .collect()
}

fn parse_quoted(s: &str) -> Option<String> {
    let start = s.find('"')?;
    let rest = &s[start + 1..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn parse_vec3(rest: &str, ctx: &str) -> AfResult<Vec3> {
    let nums = split_nums(rest);
    if nums.len() < 3 {
        return Err(AfError::parse(format!("expected 3 floats for {ctx}")));
    }
    let x = nums[0]
        .parse::<f32>()
        .map(|v| finite_or(v, 0.0))
        .map_err(|_| AfError::parse(format!("invalid float in {ctx}")))?;
    let y = nums[1]
        .parse::<f32>()
        .map(|v| finite_or(v, 0.0))
        .map_err(|_| AfError::parse(format!("invalid float in {ctx}")))?;
    let z = nums[2]
        .parse::<f32>()
        .map(|v| finite_or(v, 0.0))
        .map_err(|_| AfError::parse(format!("invalid float in {ctx}")))?;
    Ok(Vec3::new(x, y, z))
}

/// Read an ASCII Call of Duty `.xanim_export` v3 file into `AfAnim`.
pub fn read_xanim_export(text: &str) -> AfResult<AfAnim> {
    let mut saw_animation = false;
    let mut fps: f32 = 30.0;
    let mut declared_frames: u32 = 0;

    let mut parts: BTreeMap<usize, String> = BTreeMap::new();
    let mut frames: BTreeMap<u32, BTreeMap<usize, Sample>> = BTreeMap::new();
    let mut notetracks: Vec<AfNotetrack> = Vec::new();

    let mut in_notetracks = false;
    let mut cur_frame: Option<u32> = None;
    let mut cur_part: Option<usize> = None;

    for (line_no, raw_line) in text.lines().enumerate() {
        let s = raw_line.trim();
        if s.is_empty() || s.starts_with("//") {
            continue;
        }

        if s == "ANIMATION" {
            saw_animation = true;
            continue;
        }
        if s.starts_with("VERSION ") {
            continue;
        }
        if s == "NOTETRACKS" {
            in_notetracks = true;
            cur_frame = None;
            cur_part = None;
            continue;
        }

        if in_notetracks {
            if let Some(rest) = s.strip_prefix("FRAME ") {
                if let Some(name) = parse_quoted(rest) {
                    let pre = rest.split('"').next().unwrap_or("");
                    let frame = split_nums(pre)
                        .first()
                        .and_then(|t| t.parse::<u32>().ok())
                        .unwrap_or(0);
                    check_cap("xanim_export notetracks", notetracks.len() + 1, MAX_NOTETRACKS)?;
                    notetracks.push(AfNotetrack { frame, name });
                }
            } else if let Some(rest) = s.strip_prefix("NOTETRACK ") {
                if let Some(name) = parse_quoted(rest) {
                    let pre = rest.split('"').next().unwrap_or("");
                    let frame = split_nums(pre)
                        .first()
                        .and_then(|t| t.parse::<u32>().ok())
                        .unwrap_or(0);
                    check_cap("xanim_export notetracks", notetracks.len() + 1, MAX_NOTETRACKS)?;
                    notetracks.push(AfNotetrack { frame, name });
                }
            }
            continue;
        }

        if let Some(rest) = s.strip_prefix("NUMPARTS ") {
            let count = rest
                .trim()
                .parse::<usize>()
                .map_err(|_| AfError::parse(format!("line {}: invalid NUMPARTS", line_no + 1)))?;
            check_cap("xanim_export parts", count, MAX_BONES)?;
            continue;
        }
        if let Some(rest) = s.strip_prefix("FRAMERATE ") {
            fps = rest
                .trim()
                .parse::<f32>()
                .map(|v| finite_or(v, 30.0).max(1.0))
                .map_err(|_| AfError::parse(format!("line {}: invalid FRAMERATE", line_no + 1)))?;
            continue;
        }
        if let Some(rest) = s.strip_prefix("NUMFRAMES ") {
            declared_frames = rest
                .trim()
                .parse::<u32>()
                .map_err(|_| AfError::parse(format!("line {}: invalid NUMFRAMES", line_no + 1)))?;
            check_cap("xanim_export frames", declared_frames as usize, MAX_FRAMES)?;
            continue;
        }
        if let Some(rest) = s.strip_prefix("FRAME ") {
            let fidx = split_nums(rest)
                .first()
                .ok_or_else(|| AfError::parse(format!("line {}: missing FRAME index", line_no + 1)))?
                .parse::<u32>()
                .map_err(|_| AfError::parse(format!("line {}: invalid FRAME index", line_no + 1)))?;
            check_cap("xanim_export frames", frames.len() + 1, MAX_FRAMES)?;
            frames.entry(fidx).or_default();
            cur_frame = Some(fidx);
            cur_part = None;
            continue;
        }
        if let Some(rest) = s.strip_prefix("PART ") {
            if let Some(name) = parse_quoted(rest) {
                let pre = rest.split('"').next().unwrap_or("");
                let idx = split_nums(pre)
                    .first()
                    .ok_or_else(|| {
                        AfError::parse(format!("line {}: missing PART index", line_no + 1))
                    })?
                    .parse::<usize>()
                    .map_err(|_| {
                        AfError::parse(format!("line {}: invalid PART index", line_no + 1))
                    })?;
                check_cap("xanim_export parts", parts.len() + 1, MAX_BONES)?;
                parts.insert(idx, name);
            } else {
                let idx = split_nums(rest)
                    .first()
                    .ok_or_else(|| {
                        AfError::parse(format!("line {}: missing PART data index", line_no + 1))
                    })?
                    .parse::<usize>()
                    .map_err(|_| {
                        AfError::parse(format!("line {}: invalid PART data index", line_no + 1))
                    })?;
                cur_part = Some(idx);
            }
            continue;
        }

        if let (Some(fi), Some(pi)) = (cur_frame, cur_part) {
            if let Some(rest) = s.strip_prefix("OFFSET ") {
                let v = parse_vec3(rest, "OFFSET")?;
                frames.entry(fi).or_default().entry(pi).or_default().pos = Some(v);
            } else if let Some(rest) = s.strip_prefix("SCALE ") {
                let v = parse_vec3(rest, "SCALE")?;
                frames.entry(fi).or_default().entry(pi).or_default().scale = Some(v);
            } else if let Some(rest) = s.strip_prefix("X ") {
                let v = parse_vec3(rest, "X")?;
                frames.entry(fi).or_default().entry(pi).or_default().axis_x = Some(v);
            } else if let Some(rest) = s.strip_prefix("Y ") {
                let v = parse_vec3(rest, "Y")?;
                frames.entry(fi).or_default().entry(pi).or_default().axis_y = Some(v);
            } else if let Some(rest) = s.strip_prefix("Z ") {
                let v = parse_vec3(rest, "Z")?;
                frames.entry(fi).or_default().entry(pi).or_default().axis_z = Some(v);
            }
        }
    }

    if !saw_animation && parts.is_empty() && frames.is_empty() {
        return Err(AfError::parse(
            "invalid xanim_export text: missing ANIMATION header and frame data",
        ));
    }

    let mut tracks = Vec::with_capacity(parts.len());
    for (&pidx, pname) in &parts {
        let mut rotations = Vec::new();
        let mut translations = Vec::new();
        let mut scales = Vec::new();

        for (&fidx, part_map) in &frames {
            let Some(sample) = part_map.get(&pidx) else {
                continue;
            };
            if let Some(pos) = sample.pos {
                translations.push((fidx, pos));
            }
            if let Some(sc) = sample.scale {
                scales.push((fidx, sc));
            }
            if sample.axis_x.is_some() || sample.axis_y.is_some() || sample.axis_z.is_some() {
                let m = Mat3::from_axes(
                    sample.axis_x.unwrap_or(Vec3::X),
                    sample.axis_y.unwrap_or(Vec3::Y),
                    sample.axis_z.unwrap_or(Vec3::Z),
                )
                .orthonormalize();
                rotations.push((fidx, Quat::from_mat3(&m)));
            }
        }

        tracks.push(AfAnimBoneTrack {
            bone_name: pname.clone(),
            rotations,
            translations,
            scales,
            world_space: true,
        });
    }

    let max_frame_key = frames.keys().next_back().map(|&k| k + 1).unwrap_or(0);
    let frame_count = declared_frames
        .max(max_frame_key)
        .max(frames.len() as u32)
        .max(1);

    Ok(AfAnim {
        name: String::new(),
        fps,
        frame_count,
        looped: false,
        delta: false,
        left_hand_grip_ik: false,
        streamable: false,
        anim_type: AfAnimType::Absolute,
        tracks,
        notetracks,
    })
}

/// Serialize an `AfAnim` to ASCII `.xanim_export` v3 format.
pub fn write_xanim_export(anim: &AfAnim) -> String {
    write_xanim_export_impl(anim, false)
}

/// Serialize an `AfAnim` to a strict T4-compatible ASCII `.xanim_export` v3 file
/// (ensuring dense sequential frames `0..frame_count`, integer FPS >= 1, and clean notetracks).
pub fn write_t4_xanim_export(anim: &AfAnim) -> String {
    write_xanim_export_impl(anim, true)
}

fn write_xanim_export_impl(anim: &AfAnim, dense_t4: bool) -> String {
    let mut out = String::with_capacity(4096);
    let _ = writeln!(out, "// Exported by CoD-AssetForge");
    let _ = writeln!(out, "ANIMATION");
    let _ = writeln!(out, "VERSION 3");
    let _ = writeln!(out);

    let _ = writeln!(out, "NUMPARTS {}", anim.tracks.len());
    for (idx, tr) in anim.tracks.iter().enumerate() {
        let _ = writeln!(out, "PART {idx} \"{}\"", tr.bone_name);
    }
    let _ = writeln!(out);

    let fps_int = anim.fps.round().max(1.0) as u32;
    let _ = writeln!(out, "FRAMERATE {fps_int}");

    type PartPose = (Option<Vec3>, Option<Vec3>, Option<Quat>);
    let mut frame_map: BTreeMap<u32, BTreeMap<usize, PartPose>> = BTreeMap::new();
    for (pidx, tr) in anim.tracks.iter().enumerate() {
        for &(f, t) in &tr.translations {
            frame_map.entry(f).or_default().entry(pidx).or_default().0 = Some(t);
        }
        for &(f, s) in &tr.scales {
            frame_map.entry(f).or_default().entry(pidx).or_default().1 = Some(s);
        }
        for &(f, q) in &tr.rotations {
            frame_map.entry(f).or_default().entry(pidx).or_default().2 = Some(q);
        }
    }

    let max_key = frame_map.keys().next_back().map(|&k| k + 1).unwrap_or(0);
    let total_frames = anim.frame_count.max(max_key).max(1);
    let _ = writeln!(out, "NUMFRAMES {total_frames}");
    let _ = writeln!(out);

    if dense_t4 {
        for fidx in 0..total_frames {
            let _ = writeln!(out, "FRAME {fidx}");
            for pidx in 0..anim.tracks.len() {
                let (pos, sc, rot) = frame_map
                    .get(&fidx)
                    .and_then(|m| m.get(&pidx))
                    .copied()
                    .unwrap_or((None, None, None));
                let p = pos.unwrap_or(Vec3::ZERO);
                let s = sc.unwrap_or(Vec3::ONE);
                let m = rot.unwrap_or(Quat::IDENTITY).to_mat3();
                let ax = m.col(0);
                let ay = m.col(1);
                let az = m.col(2);
                let _ = writeln!(out, "PART {pidx}");
                let _ = writeln!(out, "OFFSET {:.6}, {:.6}, {:.6}", p.x, p.y, p.z);
                let _ = writeln!(out, "SCALE {:.6}, {:.6}, {:.6}", s.x, s.y, s.z);
                let _ = writeln!(out, "X {:.6}, {:.6}, {:.6}", ax.x, ax.y, ax.z);
                let _ = writeln!(out, "Y {:.6}, {:.6}, {:.6}", ay.x, ay.y, ay.z);
                let _ = writeln!(out, "Z {:.6}, {:.6}, {:.6}", az.x, az.y, az.z);
                let _ = writeln!(out);
            }
        }
    } else {
        for (&fidx, parts) in &frame_map {
            let _ = writeln!(out, "FRAME {fidx}");
            for (&pidx, &(pos, sc, rot)) in parts {
                let p = pos.unwrap_or(Vec3::ZERO);
                let s = sc.unwrap_or(Vec3::ONE);
                let m = rot.unwrap_or(Quat::IDENTITY).to_mat3();
                let ax = m.col(0);
                let ay = m.col(1);
                let az = m.col(2);
                let _ = writeln!(out, "PART {pidx}");
                let _ = writeln!(out, "OFFSET {:.6}, {:.6}, {:.6}", p.x, p.y, p.z);
                let _ = writeln!(out, "SCALE {:.6}, {:.6}, {:.6}", s.x, s.y, s.z);
                let _ = writeln!(out, "X {:.6}, {:.6}, {:.6}", ax.x, ax.y, ax.z);
                let _ = writeln!(out, "Y {:.6}, {:.6}, {:.6}", ay.x, ay.y, ay.z);
                let _ = writeln!(out, "Z {:.6}, {:.6}, {:.6}", az.x, az.y, az.z);
                let _ = writeln!(out);
            }
        }
    }

    let _ = writeln!(out, "NOTETRACKS");
    if !anim.notetracks.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "PART 0");
        let _ = writeln!(out, "NUMTRACKS 1");
        let _ = writeln!(out, "NOTETRACK 0");
        let _ = writeln!(out, "NUMKEYS {}", anim.notetracks.len());
        for note in &anim.notetracks {
            let _ = writeln!(out, "FRAME {} \"{}\"", note.frame, note.name);
        }
    }

    out
}
