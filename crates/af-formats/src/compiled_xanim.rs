use af_core::{
    AfAnim, AfAnimBoneTrack, AfAnimType, AfError, AfNotetrack, AfResult, Quat, TargetGame, Vec3,
};

use crate::io_util::{check_cap, finite_or, write_cstr, BinReader, MAX_BONES};

/// Exact decompiled OAT / Treyarch linker translation quantization scales.
pub const HALF_TRANS_SIZE_SCALE: f32 = 0.003_921_569; // 1.0 / 255.0
pub const FULL_TRANS_SIZE_SCALE: f32 = 0.000_015_259_022; // 1.0 / 65535.0

const VERSION_T4: u16 = 17;
const VERSION_T5: u16 = 19;

const FLAG_LOOPED: u8 = 0x01;
const FLAG_DELTA: u8 = 0x02;
const FLAG_T5_LEFT_HAND_GRIP_IK: u8 = 0x04;
const FLAG_T5_STREAMABLE: u8 = 0x08;
const FLAG_T6_DELTA_3D: u8 = 0x04;
const FLAG_T6_LEFT_HAND_GRIP_IK: u8 = 0x08;
const FLAG_T6_COMPATIBILITY: u8 = 0x80;

const QUAT_W_SQ_CONST: i32 = 0x3FFF_0001; // 32767^2

fn anim_type_to_asset_type(anim_type: AfAnimType) -> u8 {
    match anim_type {
        AfAnimType::Absolute => 0,
        AfAnimType::Relative => 1,
        AfAnimType::Delta => 2,
        AfAnimType::Additive => 3,
    }
}

fn asset_type_to_anim_type(asset_type: u8) -> AfAnimType {
    match asset_type {
        0 => AfAnimType::Absolute,
        1 => AfAnimType::Relative,
        2 => AfAnimType::Delta,
        3 => AfAnimType::Additive,
        _ => AfAnimType::Relative,
    }
}

#[inline]
fn consume_quat(reader: &mut BinReader<'_>) -> AfResult<[i16; 4]> {
    let x = reader.read_i16()? as i32;
    let y = reader.read_i16()? as i32;
    let z = reader.read_i16()? as i32;
    let temp = QUAT_W_SQ_CONST - (x * x + y * y + z * z);
    let w = if temp <= 0 {
        0
    } else {
        ((temp as f32).sqrt() + 0.5).floor().clamp(0.0, 32767.0) as i16
    };
    Ok([x as i16, y as i16, z as i16, w])
}

#[inline]
fn consume_quat2(reader: &mut BinReader<'_>) -> AfResult<[i16; 2]> {
    let z = reader.read_i16()? as i32;
    let temp = QUAT_W_SQ_CONST - z * z;
    let w = if temp <= 0 {
        0
    } else {
        ((temp as f32).sqrt() + 0.5).floor().clamp(0.0, 32767.0) as i16
    };
    Ok([z as i16, w])
}

#[inline]
fn flip_quat(q: &mut [i16; 4]) {
    q[0] = q[0].wrapping_neg();
    q[1] = q[1].wrapping_neg();
    q[2] = q[2].wrapping_neg();
    q[3] = q[3].wrapping_neg();
}

#[inline]
fn flip_quat2(q: &mut [i16; 2]) {
    q[0] = q[0].wrapping_neg();
    q[1] = q[1].wrapping_neg();
}

fn quantize_quat(q: Quat) -> [i16; 4] {
    let qn = q.normalize();
    let mut ix = (qn.x * 32767.0).round().clamp(-32767.0, 32767.0) as i32;
    let mut iy = (qn.y * 32767.0).round().clamp(-32767.0, 32767.0) as i32;
    let mut iz = (qn.z * 32767.0).round().clamp(-32767.0, 32767.0) as i32;
    let mut iw = (qn.w * 32767.0).round().clamp(-32767.0, 32767.0) as i32;

    let s3 = ix * ix + iy * iy + iz * iz;
    if s3 > QUAT_W_SQ_CONST {
        let sc = ((QUAT_W_SQ_CONST - 1) as f64 / s3 as f64).sqrt();
        ix = ((ix as f64) * sc) as i32;
        iy = ((iy as f64) * sc) as i32;
        iz = ((iz as f64) * sc) as i32;
        iw = 0;
    }
    [ix as i16, iy as i16, iz as i16, iw as i16]
}

struct EncodedQuatTrack {
    is_no_quat: bool,
    flip_quat: bool,
    indices: Vec<u16>,
    stored_xyz: Vec<i16>,
}

fn encode_quat_track(rotations: &[(u32, Quat)], num_loop_frames: u16) -> EncodedQuatTrack {
    if rotations.is_empty() {
        return EncodedQuatTrack {
            is_no_quat: true,
            flip_quat: false,
            indices: Vec::new(),
            stored_xyz: Vec::new(),
        };
    }

    // Clamp & sort keys by frame index, keeping last value if duplicates exist.
    let max_fi = num_loop_frames.saturating_sub(1);
    let mut sorted: Vec<(u16, [i16; 4])> = rotations
        .iter()
        .map(|&(fi, q)| ((fi as u16).min(max_fi), quantize_quat(q)))
        .collect();
    sorted.sort_by_key(|&(fi, _)| fi);
    let mut dedup: Vec<(u16, [i16; 4])> = Vec::with_capacity(sorted.len());
    for (fi, q) in sorted {
        if let Some(last) = dedup.last_mut() {
            if last.0 == fi {
                last.1 = q;
                continue;
            }
        }
        dedup.push((fi, q));
    }

    // Enforce quaternion sign continuity across sequential frames.
    for i in 1..dedup.len() {
        let prev = dedup[i - 1].1;
        let cur = &mut dedup[i].1;
        let dot = (prev[0] as i64) * (cur[0] as i64)
            + (prev[1] as i64) * (cur[1] as i64)
            + (prev[2] as i64) * (cur[2] as i64)
            + (prev[3] as i64) * (cur[3] as i64);
        if dot < 0 {
            flip_quat(cur);
        }
    }

    // Check if constant across all frames.
    let first = dedup[0].1;
    let is_const = dedup.iter().skip(1).all(|&(_, q)| {
        (q[0] as i32 - first[0] as i32).abs() <= 2
            && (q[1] as i32 - first[1] as i32).abs() <= 2
            && (q[2] as i32 - first[2] as i32).abs() <= 2
            && (q[3] as i32 - first[3] as i32).abs() <= 2
    });

    let (indices, frames): (Vec<u16>, Vec<[i16; 4]>) = if is_const {
        if (first[0] as i32).abs() <= 2
            && (first[1] as i32).abs() <= 2
            && (first[2] as i32).abs() <= 2
        {
            return EncodedQuatTrack {
                is_no_quat: true,
                flip_quat: false,
                indices: Vec::new(),
                stored_xyz: Vec::new(),
            };
        }
        (vec![0], vec![first])
    } else {
        (
            dedup.iter().map(|&(fi, _)| fi).collect(),
            dedup.iter().map(|&(_, q)| q).collect(),
        )
    };

    // Exact OAT CompiledXAnimWriter::EncodeQuatFrames sign encoding.
    let flip_q = frames[0][3] < 0;
    let target_neg = flip_q;
    let mut stored = Vec::with_capacity(frames.len() * 3);

    for (idx, &frame) in frames.iter().enumerate() {
        let omitted_neg = frame[3] < 0;
        let mut cont_neg = false;
        if idx > 0 && omitted_neg != target_neg {
            let prev = frames[idx - 1];
            let dot = (prev[0] as i64) * (frame[0] as i64)
                + (prev[1] as i64) * (frame[1] as i64)
                + (prev[2] as i64) * (frame[2] as i64)
                + (prev[3] as i64) * (frame[3] as i64);
            cont_neg = dot > 0;
        }
        let raw_neg = flip_q != cont_neg;
        let sign: i32 = if raw_neg { -1 } else { 1 };
        for &comp in frame.iter().take(3) {
            let val = ((comp as i32) * sign).clamp(-32767, 32767) as i16;
            stored.push(val);
        }
    }

    EncodedQuatTrack {
        is_no_quat: false,
        flip_quat: flip_q,
        indices,
        stored_xyz: stored,
    }
}

fn is_sequential_full_coverage(indices: &[u16], num_loop_frames: u16) -> bool {
    if indices.len() != num_loop_frames as usize {
        return false;
    }
    indices.iter().enumerate().all(|(i, &v)| v as usize == i)
}

fn write_indices_if_needed(
    out: &mut Vec<u8>,
    indices: &[u16],
    num_loop_frames: u16,
    use_byte_indices: bool,
) {
    if indices.len() <= 1 || is_sequential_full_coverage(indices, num_loop_frames) {
        return;
    }
    if use_byte_indices {
        for &idx in indices {
            out.push(idx as u8);
        }
    } else {
        for &idx in indices {
            out.extend_from_slice(&idx.to_le_bytes());
        }
    }
}

fn read_indices_if_needed(
    reader: &mut BinReader<'_>,
    num_indices: u16,
    use_byte_indices: bool,
    num_loop_frames: u16,
) -> AfResult<Vec<u16>> {
    if num_indices >= num_loop_frames {
        Ok((0..num_indices).collect())
    } else if use_byte_indices {
        let raw = reader.read_bytes(num_indices as usize)?;
        Ok(raw.iter().map(|&b| b as u16).collect())
    } else {
        let mut out = Vec::with_capacity(num_indices as usize);
        for _ in 0..num_indices {
            out.push(reader.read_u16()?);
        }
        Ok(out)
    }
}

fn skip_delta_track(
    reader: &mut BinReader<'_>,
    has_delta_3d: bool,
    use_byte_indices: bool,
    num_loop_frames: u16,
) -> AfResult<()> {
    // Delta quat
    let nq = reader.read_u16()?;
    if nq == 1 {
        if has_delta_3d {
            let _ = consume_quat(reader)?;
        } else {
            let _ = consume_quat2(reader)?;
        }
    } else if nq > 1 {
        let _ = read_indices_if_needed(reader, nq, use_byte_indices, num_loop_frames)?;
        for _ in 0..nq {
            if has_delta_3d {
                let _ = consume_quat(reader)?;
            } else {
                let _ = consume_quat2(reader)?;
            }
        }
    }

    // Delta trans
    let nt = reader.read_u16()?;
    if nt == 1 {
        let _ = reader.read_f32x3()?;
    } else if nt > 1 {
        let _ = read_indices_if_needed(reader, nt, use_byte_indices, num_loop_frames)?;
        let small_trans = reader.read_u8()? != 0;
        let _mins = reader.read_f32x3()?;
        let _size = reader.read_f32x3()?;
        let elem_sz = if small_trans { 3usize } else { 6usize };
        reader.skip((nt as usize).saturating_mul(elem_sz))?;
    }
    Ok(())
}

/// Encode an `AfAnim` into an exact compiled binary `xanim` file matching OAT
/// `CompiledXAnimLoader.cpp` / `CompiledXAnimWriter.cpp`:
/// - `TargetGame::T4` -> Version 17
/// - `TargetGame::T5` -> Version 19
pub fn write_compiled_xanim(anim: &AfAnim, target: TargetGame) -> AfResult<Vec<u8>> {
    if anim.tracks.len() > u16::MAX as usize {
        return Err(AfError::format(format!(
            "compiled xanim supports at most {} bones, got {}",
            u16::MAX,
            anim.tracks.len()
        )));
    }
    if anim.frame_count > u16::MAX as u32 {
        return Err(AfError::format(format!(
            "compiled xanim supports at most {} frames, got {}",
            u16::MAX,
            anim.frame_count
        )));
    }

    let version = match target {
        TargetGame::T4 => VERSION_T4,
        TargetGame::T5 => VERSION_T5,
    };

    // OAT convention: numLoopFrames = m_num_frames + 1 (always >= 2 for valid animation).
    // Looped header stores m_num_frames; non-looped header stores numLoopFrames.
    let num_loop_frames: u16 = anim.frame_count.max(2) as u16;
    let m_num_frames: u16 = num_loop_frames.saturating_sub(1);
    let header_num_frames: u16 = if anim.looped {
        m_num_frames
    } else {
        num_loop_frames
    };
    let use_byte_indices = m_num_frames < 256;

    let mut flags: u8 = 0;
    if anim.looped {
        flags |= FLAG_LOOPED;
    }
    if anim.delta {
        flags |= FLAG_DELTA;
    }
    if target == TargetGame::T5 {
        if anim.left_hand_grip_ik {
            flags |= FLAG_T5_LEFT_HAND_GRIP_IK;
        }
        if anim.streamable {
            flags |= FLAG_T5_STREAMABLE;
        }
    }

    let bone_count = anim.tracks.len() as u16;
    let asset_type = anim_type_to_asset_type(anim.anim_type);
    let framerate = anim.fps.round().clamp(1.0, u16::MAX as f32) as u16;

    let encoded_quats: Vec<EncodedQuatTrack> = anim
        .tracks
        .iter()
        .map(|tr| encode_quat_track(&tr.rotations, num_loop_frames))
        .collect();

    let mut out = Vec::with_capacity(1024);

    // 10-byte header
    out.extend_from_slice(&version.to_le_bytes());
    out.extend_from_slice(&header_num_frames.to_le_bytes());
    out.extend_from_slice(&bone_count.to_le_bytes());
    out.push(flags);
    out.push(asset_type);
    out.extend_from_slice(&framerate.to_le_bytes());

    // Optional v19 streamable primed_length
    if target == TargetGame::T5 && anim.streamable {
        out.extend_from_slice(&0.0f32.to_le_bytes());
    }

    // Optional delta track (empty quat + empty trans if delta flag set)
    if anim.delta {
        out.extend_from_slice(&0u16.to_le_bytes()); // delta quat count = 0
        out.extend_from_slice(&0u16.to_le_bytes()); // delta trans count = 0
    }

    if bone_count > 0 {
        let bitmask_size = (bone_count as usize).div_ceil(8);
        let mut flip_bits = vec![0u8; bitmask_size];
        let mut half_bits = vec![0u8; bitmask_size];

        for (i, eq) in encoded_quats.iter().enumerate() {
            if eq.flip_quat {
                flip_bits[i / 8] |= 1u8 << (i % 8);
            }
            // CRITICAL OAT invariant: CompiledXAnimLoader asserts halfQuat == true when numQuatIndices == 0!
            if eq.is_no_quat {
                half_bits[i / 8] |= 1u8 << (i % 8);
            }
        }

        out.extend_from_slice(&flip_bits);
        out.extend_from_slice(&half_bits);

        for tr in &anim.tracks {
            write_cstr(&mut out, &tr.bone_name);
        }

        for (i, tr) in anim.tracks.iter().enumerate() {
            let eq = &encoded_quats[i];
            // Write quat track
            if eq.is_no_quat || eq.indices.is_empty() {
                out.extend_from_slice(&0u16.to_le_bytes());
            } else if eq.indices.len() == 1 {
                out.extend_from_slice(&1u16.to_le_bytes());
                for &v in &eq.stored_xyz[..3] {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            } else {
                let nq = eq.indices.len() as u16;
                out.extend_from_slice(&nq.to_le_bytes());
                write_indices_if_needed(&mut out, &eq.indices, num_loop_frames, use_byte_indices);
                for &v in &eq.stored_xyz {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }

            // Write trans track
            write_trans_track(&mut out, &tr.translations, num_loop_frames, use_byte_indices);
        }
    }

    // Notetracks: max 254 entries, omit synthetic "end"
    let clean_notes: Vec<(String, u16)> = anim
        .notetracks
        .iter()
        .filter(|n| !n.name.is_empty() && n.name != "end")
        .take(254)
        .map(|n| (n.name.clone(), (n.frame as u16).min(m_num_frames)))
        .collect();

    out.push(clean_notes.len() as u8);
    for (name, frame) in clean_notes {
        write_cstr(&mut out, &name);
        out.extend_from_slice(&frame.to_le_bytes());
    }

    Ok(out)
}

fn write_trans_track(
    out: &mut Vec<u8>,
    translations: &[(u32, Vec3)],
    num_loop_frames: u16,
    use_byte_indices: bool,
) {
    if translations.is_empty() {
        out.extend_from_slice(&0u16.to_le_bytes());
        return;
    }

    let max_fi = num_loop_frames.saturating_sub(1);
    let mut sorted: Vec<(u16, Vec3)> = translations
        .iter()
        .map(|&(fi, v)| {
            (
                (fi as u16).min(max_fi),
                Vec3::new(
                    finite_or(v.x, 0.0),
                    finite_or(v.y, 0.0),
                    finite_or(v.z, 0.0),
                ),
            )
        })
        .collect();
    sorted.sort_by_key(|&(fi, _)| fi);
    let mut dedup: Vec<(u16, Vec3)> = Vec::with_capacity(sorted.len());
    for (fi, v) in sorted {
        if let Some(last) = dedup.last_mut() {
            if last.0 == fi {
                last.1 = v;
                continue;
            }
        }
        dedup.push((fi, v));
    }

    let first = dedup[0].1;
    let is_const = dedup.iter().skip(1).all(|&(_, v)| {
        (v.x - first.x).abs() < 1e-4
            && (v.y - first.y).abs() < 1e-4
            && (v.z - first.z).abs() < 1e-4
    });

    if dedup.len() == 1 || is_const {
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&first.x.to_le_bytes());
        out.extend_from_slice(&first.y.to_le_bytes());
        out.extend_from_slice(&first.z.to_le_bytes());
        return;
    }

    let indices: Vec<u16> = dedup.iter().map(|&(fi, _)| fi).collect();
    let nt = indices.len() as u16;
    out.extend_from_slice(&nt.to_le_bytes());
    write_indices_if_needed(out, &indices, num_loop_frames, use_byte_indices);

    // Use 16-bit full precision (smallTrans = 0) for millimeter accuracy.
    out.push(0u8);

    let mut mins = [f32::INFINITY; 3];
    let mut maxs = [f32::NEG_INFINITY; 3];
    for &(_, v) in &dedup {
        let a = v.to_array();
        for k in 0..3 {
            mins[k] = mins[k].min(a[k]);
            maxs[k] = maxs[k].max(a[k]);
        }
    }
    let spans = [maxs[0] - mins[0], maxs[1] - mins[1], maxs[2] - mins[2]];

    for m in mins {
        out.extend_from_slice(&m.to_le_bytes());
    }
    // OAT decodes step = raw_size * FULL_TRANS_SIZE_SCALE (1.0 / 65535.0),
    // so storing raw_size = span gives value = mins + u16 * (span / 65535.0).
    for sp in spans {
        out.extend_from_slice(&sp.to_le_bytes());
    }

    for &(_, v) in &dedup {
        let a = v.to_array();
        for k in 0..3 {
            let q = if spans[k] < 1e-7 {
                0u16
            } else {
                let norm = ((a[k] - mins[k]) / spans[k]).clamp(0.0, 1.0);
                (norm * 65535.0).round().clamp(0.0, 65535.0) as u16
            };
            out.extend_from_slice(&q.to_le_bytes());
        }
    }
}

/// Decode a compiled T4 (v17) or T5 (v19) binary `xanim` into `(AfAnim, TargetGame)`.
pub fn read_compiled_xanim(bytes: &[u8]) -> AfResult<(AfAnim, TargetGame)> {
    if bytes.len() < 10 {
        return Err(AfError::parse(format!(
            "truncated compiled xanim header: need 10 bytes, got {}",
            bytes.len()
        )));
    }
    let mut reader = BinReader::new(bytes);

    let version = reader.read_u16()?;
    let target = match version {
        VERSION_T4 => TargetGame::T4,
        VERSION_T5 => TargetGame::T5,
        other => {
            return Err(AfError::parse(format!(
                "unsupported compiled xanim version {other} (expected 17 for T4 or 19 for T5)"
            )));
        }
    };

    let header_num_frames = reader.read_u16()?;
    let bone_count = reader.read_u16()? as usize;
    let flags = reader.read_u8()?;
    let asset_type = reader.read_u8()?;
    let framerate = reader.read_u16()?;

    check_cap("compiled xanim bones", bone_count, MAX_BONES)?;

    let is_looped = (flags & FLAG_LOOPED) != 0;
    let has_delta = (flags & FLAG_DELTA) != 0;
    let is_t6_compat = version == VERSION_T5 && (flags & FLAG_T6_COMPATIBILITY) != 0;
    let has_delta_3d = is_t6_compat && (flags & FLAG_T6_DELTA_3D) != 0;
    let left_hand_grip_ik = if version == VERSION_T5 {
        if is_t6_compat {
            (flags & FLAG_T6_LEFT_HAND_GRIP_IK) != 0
        } else {
            (flags & FLAG_T5_LEFT_HAND_GRIP_IK) != 0
        }
    } else {
        false
    };
    let streamable = version == VERSION_T5 && !is_t6_compat && (flags & FLAG_T5_STREAMABLE) != 0;

    let num_loop_frames = if is_looped {
        header_num_frames
            .checked_add(1)
            .ok_or_else(|| AfError::parse("compiled xanim num_loop_frames overflow"))?
    } else {
        header_num_frames
    };
    if num_loop_frames == 0 {
        return Err(AfError::parse(
            "compiled xanim header declares 0 loop frames",
        ));
    }
    let m_num_frames = num_loop_frames - 1;
    let use_byte_indices = m_num_frames < 256;

    if version == VERSION_T5 && streamable {
        let _primed_length = reader.read_f32()?;
    }

    if has_delta || has_delta_3d {
        skip_delta_track(&mut reader, has_delta_3d, use_byte_indices, num_loop_frames)?;
    }

    let mut tracks = Vec::with_capacity(bone_count);
    if bone_count > 0 {
        let bitmask_size = bone_count.div_ceil(8);
        let flip_bits = reader.read_bytes(bitmask_size)?.to_vec();
        let half_bits = reader.read_bytes(bitmask_size)?.to_vec();

        let mut bone_names = Vec::with_capacity(bone_count);
        for _ in 0..bone_count {
            bone_names.push(reader.read_cstr()?);
        }

        for (bi, bname) in bone_names.into_iter().enumerate() {
            let flip_q = ((flip_bits[bi / 8] >> (bi % 8)) & 1) != 0;
            let half_q = ((half_bits[bi / 8] >> (bi % 8)) & 1) != 0;

            // Read quat track
            let nq = reader.read_u16()?;
            let mut rotations: Vec<(u32, Quat)> = Vec::new();
            if nq == 0 {
                // NO_QUAT (half_q expected to be set by OAT)
            } else if nq == 1 {
                let q = if half_q {
                    let mut q2 = consume_quat2(&mut reader)?;
                    if flip_q {
                        flip_quat2(&mut q2);
                    }
                    Quat::new(0.0, 0.0, q2[0] as f32 / 32767.0, q2[1] as f32 / 32767.0).normalize()
                } else {
                    let mut q4 = consume_quat(&mut reader)?;
                    if flip_q {
                        flip_quat(&mut q4);
                    }
                    Quat::new(
                        q4[0] as f32 / 32767.0,
                        q4[1] as f32 / 32767.0,
                        q4[2] as f32 / 32767.0,
                        q4[3] as f32 / 32767.0,
                    )
                    .normalize()
                };
                rotations.push((0, q));
            } else {
                let indices =
                    read_indices_if_needed(&mut reader, nq, use_byte_indices, num_loop_frames)?;
                rotations.reserve(nq as usize);
                if half_q {
                    let mut frames2: Vec<[i16; 2]> = Vec::with_capacity(nq as usize);
                    for k in 0..(nq as usize) {
                        let mut cur = consume_quat2(&mut reader)?;
                        if k > 0 {
                            let prev = frames2[k - 1];
                            let dot = (prev[0] as i64) * (cur[0] as i64)
                                + (prev[1] as i64) * (cur[1] as i64);
                            if dot < 0 {
                                flip_quat2(&mut cur);
                            }
                        } else if flip_q {
                            flip_quat2(&mut cur);
                        }
                        frames2.push(cur);
                        let q =
                            Quat::new(0.0, 0.0, cur[0] as f32 / 32767.0, cur[1] as f32 / 32767.0)
                                .normalize();
                        rotations.push((indices[k] as u32, q));
                    }
                } else {
                    let mut frames4: Vec<[i16; 4]> = Vec::with_capacity(nq as usize);
                    for k in 0..(nq as usize) {
                        let mut cur = consume_quat(&mut reader)?;
                        if k > 0 {
                            let prev = frames4[k - 1];
                            let dot = (prev[0] as i64) * (cur[0] as i64)
                                + (prev[1] as i64) * (cur[1] as i64)
                                + (prev[2] as i64) * (cur[2] as i64)
                                + (prev[3] as i64) * (cur[3] as i64);
                            if dot < 0 {
                                flip_quat(&mut cur);
                            }
                        } else if flip_q {
                            flip_quat(&mut cur);
                        }
                        frames4.push(cur);
                        let q = Quat::new(
                            cur[0] as f32 / 32767.0,
                            cur[1] as f32 / 32767.0,
                            cur[2] as f32 / 32767.0,
                            cur[3] as f32 / 32767.0,
                        )
                        .normalize();
                        rotations.push((indices[k] as u32, q));
                    }
                }
            }

            // Read trans track
            let nt = reader.read_u16()?;
            let mut translations: Vec<(u32, Vec3)> = Vec::new();
            if nt == 0 {
                // NO_TRANS
            } else if nt == 1 {
                let c = reader.read_f32x3()?;
                translations.push((
                    0,
                    Vec3::new(
                        finite_or(c[0], 0.0),
                        finite_or(c[1], 0.0),
                        finite_or(c[2], 0.0),
                    ),
                ));
            } else {
                let indices =
                    read_indices_if_needed(&mut reader, nt, use_byte_indices, num_loop_frames)?;
                let small_trans = reader.read_u8()? != 0;
                let mins = reader.read_f32x3()?;
                let raw_size = reader.read_f32x3()?;
                let scale = if small_trans {
                    HALF_TRANS_SIZE_SCALE
                } else {
                    FULL_TRANS_SIZE_SCALE
                };
                let step = [
                    finite_or(raw_size[0], 0.0) * scale,
                    finite_or(raw_size[1], 0.0) * scale,
                    finite_or(raw_size[2], 0.0) * scale,
                ];
                let mins_clean = [
                    finite_or(mins[0], 0.0),
                    finite_or(mins[1], 0.0),
                    finite_or(mins[2], 0.0),
                ];

                translations.reserve(nt as usize);
                if small_trans {
                    for &fi in &indices {
                        let b = reader.read_bytes(3)?;
                        translations.push((
                            fi as u32,
                            Vec3::new(
                                mins_clean[0] + (b[0] as f32) * step[0],
                                mins_clean[1] + (b[1] as f32) * step[1],
                                mins_clean[2] + (b[2] as f32) * step[2],
                            ),
                        ));
                    }
                } else {
                    for &fi in &indices {
                        let qx = reader.read_u16()? as f32;
                        let qy = reader.read_u16()? as f32;
                        let qz = reader.read_u16()? as f32;
                        translations.push((
                            fi as u32,
                            Vec3::new(
                                mins_clean[0] + qx * step[0],
                                mins_clean[1] + qy * step[1],
                                mins_clean[2] + qz * step[2],
                            ),
                        ));
                    }
                }
            }

            tracks.push(AfAnimBoneTrack {
                bone_name: bname,
                rotations,
                translations,
                scales: Vec::new(),
                world_space: false,
            });
        }
    }

    // Read notetracks
    let mut notetracks = Vec::new();
    if reader.remaining() >= 1 {
        let num_notes = reader.read_u8()? as usize;
        notetracks.reserve(num_notes);
        for _ in 0..num_notes {
            let name = reader.read_cstr()?;
            let frame = reader.read_u16()? as u32;
            notetracks.push(AfNotetrack { frame, name });
        }
    }

    Ok((
        AfAnim {
            name: String::new(),
            fps: (framerate.max(1)) as f32,
            frame_count: num_loop_frames as u32,
            looped: is_looped,
            delta: has_delta || has_delta_3d,
            left_hand_grip_ik,
            streamable,
            anim_type: asset_type_to_anim_type(asset_type),
            tracks,
            notetracks,
        },
        target,
    ))
}
