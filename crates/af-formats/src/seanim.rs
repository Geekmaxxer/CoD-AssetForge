use af_core::{
    AfAnim, AfAnimBoneTrack, AfAnimType, AfError, AfNotetrack, AfResult, Quat, Vec3, CM_TO_INCH,
    INCH_TO_CM,
};

use crate::io_util::{
    check_cap, finite_or, write_cstr, write_var_index, BinReader, MAX_BONES, MAX_FRAMES,
    MAX_KEYFRAMES, MAX_NOTETRACKS,
};

pub const SEANIM_MAGIC: &[u8; 6] = b"SEAnim";
const SEANIM_VERSION: u16 = 1;
const SEANIM_HEADER_SIZE: u16 = 28;

const PRES_LOC: u8 = 0x01;
const PRES_ROT: u8 = 0x02;
const PRES_SCALE: u8 = 0x04;
const PRES_NOTES: u8 = 0x40;

const PROP_HIGH_PRECISION_F64: u8 = 0x01;

fn anim_type_from_u8(v: u8) -> AfAnimType {
    match v {
        0 => AfAnimType::Absolute,
        1 => AfAnimType::Additive,
        2 => AfAnimType::Relative,
        3 => AfAnimType::Delta,
        _ => AfAnimType::Relative,
    }
}

fn anim_type_to_u8(t: AfAnimType) -> u8 {
    match t {
        AfAnimType::Absolute => 0,
        AfAnimType::Additive => 1,
        AfAnimType::Relative => 2,
        AfAnimType::Delta => 3,
    }
}

/// Read a DTZxPorter SEAnim v1 binary file into `AfAnim`.
/// Converts translation keys from centimeters to CoD inches (`CM_TO_INCH = 1.0 / 2.54`).
pub fn read_seanim(bytes: &[u8]) -> AfResult<AfAnim> {
    if bytes.len() < 36 {
        return Err(AfError::parse(format!(
            "truncated SEAnim header: need 36 bytes, got {}",
            bytes.len()
        )));
    }
    let mut reader = BinReader::new(bytes);
    let magic = reader.read_bytes(6)?;
    if magic != SEANIM_MAGIC {
        return Err(AfError::parse("invalid SEAnim magic header"));
    }

    let version = reader.read_u16()?;
    if version != SEANIM_VERSION {
        return Err(AfError::parse(format!(
            "unsupported SEAnim version {version} (expected {SEANIM_VERSION})"
        )));
    }

    let header_size = reader.read_u16()?;
    if header_size < SEANIM_HEADER_SIZE {
        return Err(AfError::parse(format!(
            "invalid SEAnim headerSize {header_size} (expected >= {SEANIM_HEADER_SIZE})"
        )));
    }

    let anim_type_raw = reader.read_u8()?;
    let looped_raw = reader.read_u8()?;
    let data_presence = reader.read_u8()?;
    let data_properties = reader.read_u8()?;
    let _reserved0 = reader.read_bytes(2)?;
    let fps_raw = reader.read_f32()?;
    let frame_count = reader.read_u32()?;
    let bone_count = reader.read_u32()? as usize;
    let bone_anim_mod_count = reader.read_u8()? as usize;
    let _reserved1 = reader.read_bytes(3)?;
    let notetrack_count = reader.read_u32()? as usize;

    let body_start = 8usize
        .checked_add(header_size as usize)
        .ok_or_else(|| AfError::parse("SEAnim headerSize overflow"))?;
    if body_start > reader.pos() {
        reader.set_pos(body_start)?;
    }

    check_cap("SEAnim bones", bone_count, MAX_BONES)?;
    check_cap("SEAnim frames", frame_count as usize, MAX_FRAMES)?;
    check_cap("SEAnim notetracks", notetrack_count, MAX_NOTETRACKS)?;

    let mut bone_names = Vec::with_capacity(bone_count);
    for _ in 0..bone_count {
        bone_names.push(reader.read_cstr()?);
    }

    // Bone animation type modifiers (variable bone index width + u8 modifier)
    for _ in 0..bone_anim_mod_count {
        let _bi = reader.read_var_index(bone_count)?;
        let _mod_type = reader.read_u8()?;
    }

    let is_f64 = (data_properties & PROP_HIGH_PRECISION_F64) != 0;
    let has_loc = (data_presence & PRES_LOC) != 0;
    let has_rot = (data_presence & PRES_ROT) != 0;
    let has_scale = (data_presence & PRES_SCALE) != 0;
    let has_notes = (data_presence & PRES_NOTES) != 0;

    let frame_width_basis = frame_count.max(1) as usize;
    let mut total_keyframes = 0usize;
    let mut tracks = Vec::with_capacity(bone_count);

    for bname in bone_names {
        let _bone_flags = reader.read_u8()?;
        let mut translations = Vec::new();
        let mut rotations = Vec::new();
        let mut scales = Vec::new();

        if has_loc {
            let kcnt = reader.read_var_index(frame_width_basis)? as usize;
            total_keyframes = total_keyframes.saturating_add(kcnt);
            check_cap("SEAnim keyframes", total_keyframes, MAX_KEYFRAMES)?;
            translations.reserve(kcnt.min(4096));
            for _ in 0..kcnt {
                let fi = reader.read_var_index(frame_width_basis)?;
                let (vx, vy, vz) = if is_f64 {
                    (
                        reader.read_f64()? as f32,
                        reader.read_f64()? as f32,
                        reader.read_f64()? as f32,
                    )
                } else {
                    let v = reader.read_f32x3()?;
                    (v[0], v[1], v[2])
                };
                translations.push((
                    fi,
                    Vec3::new(
                        finite_or(vx, 0.0) * CM_TO_INCH,
                        finite_or(vy, 0.0) * CM_TO_INCH,
                        finite_or(vz, 0.0) * CM_TO_INCH,
                    ),
                ));
            }
        }

        if has_rot {
            let kcnt = reader.read_var_index(frame_width_basis)? as usize;
            total_keyframes = total_keyframes.saturating_add(kcnt);
            check_cap("SEAnim keyframes", total_keyframes, MAX_KEYFRAMES)?;
            rotations.reserve(kcnt.min(4096));
            for _ in 0..kcnt {
                let fi = reader.read_var_index(frame_width_basis)?;
                let (qx, qy, qz, qw) = if is_f64 {
                    (
                        reader.read_f64()? as f32,
                        reader.read_f64()? as f32,
                        reader.read_f64()? as f32,
                        reader.read_f64()? as f32,
                    )
                } else {
                    let q = reader.read_f32x4()?;
                    (q[0], q[1], q[2], q[3])
                };
                rotations.push((
                    fi,
                    Quat::new(
                        finite_or(qx, 0.0),
                        finite_or(qy, 0.0),
                        finite_or(qz, 0.0),
                        finite_or(qw, 1.0),
                    )
                    .normalize(),
                ));
            }
        }

        if has_scale {
            let kcnt = reader.read_var_index(frame_width_basis)? as usize;
            total_keyframes = total_keyframes.saturating_add(kcnt);
            check_cap("SEAnim keyframes", total_keyframes, MAX_KEYFRAMES)?;
            scales.reserve(kcnt.min(4096));
            for _ in 0..kcnt {
                let fi = reader.read_var_index(frame_width_basis)?;
                let (sx, sy, sz) = if is_f64 {
                    (
                        reader.read_f64()? as f32,
                        reader.read_f64()? as f32,
                        reader.read_f64()? as f32,
                    )
                } else {
                    let s = reader.read_f32x3()?;
                    (s[0], s[1], s[2])
                };
                scales.push((
                    fi,
                    Vec3::new(finite_or(sx, 1.0), finite_or(sy, 1.0), finite_or(sz, 1.0)),
                ));
            }
        }

        tracks.push(AfAnimBoneTrack {
            bone_name: bname,
            rotations,
            translations,
            scales,
            world_space: false,
        });
    }

    let mut notetracks = Vec::new();
    if has_notes && notetrack_count > 0 {
        notetracks.reserve(notetrack_count.min(1024));
        for _ in 0..notetrack_count {
            let frame = reader.read_var_index(frame_width_basis)?;
            let name = reader.read_cstr()?;
            notetracks.push(AfNotetrack { frame, name });
        }
    }

    let anim_type = anim_type_from_u8(anim_type_raw);
    Ok(AfAnim {
        name: String::new(),
        fps: finite_or(fps_raw, 30.0).max(1.0),
        frame_count: frame_count.max(1),
        looped: looped_raw != 0,
        delta: anim_type == AfAnimType::Delta,
        left_hand_grip_ik: false,
        streamable: false,
        anim_type,
        tracks,
        notetracks,
    })
}

/// Write an `AfAnim` to DTZxPorter SEAnim v1 binary format.
/// Converts CoD inch translations to centimeters (`* 2.54`).
pub fn write_seanim(anim: &AfAnim) -> AfResult<Vec<u8>> {
    let has_loc = anim.tracks.iter().any(|t| !t.translations.is_empty());
    let has_rot = anim.tracks.iter().any(|t| !t.rotations.is_empty());
    let has_scale = anim.tracks.iter().any(|t| !t.scales.is_empty());
    let has_notes = !anim.notetracks.is_empty();

    let mut data_presence = 0u8;
    if has_loc {
        data_presence |= PRES_LOC;
    }
    if has_rot {
        data_presence |= PRES_ROT;
    }
    if has_scale {
        data_presence |= PRES_SCALE;
    }
    if has_notes {
        data_presence |= PRES_NOTES;
    }

    let frame_count = anim.frame_count.max(1);
    let bone_count = anim.tracks.len() as u32;
    let note_count = anim.notetracks.len() as u32;
    let frame_width_basis = frame_count as usize;

    let mut out = Vec::with_capacity(2048);

    // 36-byte header
    out.extend_from_slice(SEANIM_MAGIC);
    out.extend_from_slice(&SEANIM_VERSION.to_le_bytes());
    out.extend_from_slice(&SEANIM_HEADER_SIZE.to_le_bytes());
    out.push(anim_type_to_u8(anim.anim_type));
    out.push(if anim.looped { 1 } else { 0 });
    out.push(data_presence);
    out.push(0u8); // f32 precision
    out.extend_from_slice(&[0u8; 2]); // reserved
    out.extend_from_slice(&anim.fps.max(1.0).to_le_bytes());
    out.extend_from_slice(&frame_count.to_le_bytes());
    out.extend_from_slice(&bone_count.to_le_bytes());
    out.push(0u8); // boneAnimModCount
    out.extend_from_slice(&[0u8; 3]); // reserved
    out.extend_from_slice(&note_count.to_le_bytes());

    // Bone names
    for tr in &anim.tracks {
        write_cstr(&mut out, &tr.bone_name);
    }

    // Bone tracks
    for tr in &anim.tracks {
        out.push(0u8); // bone flags
        if has_loc {
            write_var_index(&mut out, tr.translations.len() as u32, frame_width_basis);
            for &(fi, v) in &tr.translations {
                write_var_index(&mut out, fi, frame_width_basis);
                let cm = v * INCH_TO_CM;
                out.extend_from_slice(&cm.x.to_le_bytes());
                out.extend_from_slice(&cm.y.to_le_bytes());
                out.extend_from_slice(&cm.z.to_le_bytes());
            }
        }
        if has_rot {
            write_var_index(&mut out, tr.rotations.len() as u32, frame_width_basis);
            for &(fi, q) in &tr.rotations {
                let qn = q.normalize();
                write_var_index(&mut out, fi, frame_width_basis);
                out.extend_from_slice(&qn.x.to_le_bytes());
                out.extend_from_slice(&qn.y.to_le_bytes());
                out.extend_from_slice(&qn.z.to_le_bytes());
                out.extend_from_slice(&qn.w.to_le_bytes());
            }
        }
        if has_scale {
            write_var_index(&mut out, tr.scales.len() as u32, frame_width_basis);
            for &(fi, s) in &tr.scales {
                write_var_index(&mut out, fi, frame_width_basis);
                out.extend_from_slice(&s.x.to_le_bytes());
                out.extend_from_slice(&s.y.to_le_bytes());
                out.extend_from_slice(&s.z.to_le_bytes());
            }
        }
    }

    // Notetracks
    if has_notes {
        for note in &anim.notetracks {
            write_var_index(&mut out, note.frame, frame_width_basis);
            write_cstr(&mut out, &note.name);
        }
    }

    Ok(out)
}
