use std::collections::BTreeMap;

use af_core::{
    compress_cod_lz4, decompress_cod_lz4, AfAnim, AfAnimBoneTrack, AfAnimType, AfError,
    AfNotetrack, AfResult, Mat3, Quat, Vec3,
};

use crate::io_util::{
    check_cap, clamp_f32_to_i16, finite_or, write_aligned_cstr, BinReader, MAX_BONES, MAX_FRAMES,
    MAX_NOTETRACKS,
};

const TAG_COMMENT: u16 = 0xC355;
const TAG_ANIMATION: u16 = 0x7AAC;
const TAG_VERSION: u16 = 0x24D1;
const TAG_NUMPARTS: u16 = 0x9279;
const TAG_PART: u16 = 0x360B;
const TAG_FRAMERATE: u16 = 0x92D3;
const TAG_NUMFRAMES: u16 = 0xB917;
const TAG_FRAME: u16 = 0xC723;
const TAG_PART_DATA: u16 = 0x745A;
const TAG_OFFSET: u16 = 0x9383;
const TAG_SCALE: u16 = 0x1C56;
const TAG_AXIS_X: u16 = 0xDCFD;
const TAG_AXIS_Y: u16 = 0xCCDC;
const TAG_AXIS_Z: u16 = 0xFCBF;
const TAG_NOTETRACKS: u16 = 0x7A6C;
const TAG_NOTETRACK_PER_PART: u16 = 0xC7F3;
const TAG_NOTETRACK_KEY: u16 = 0x9016;

#[derive(Debug, Clone, Default)]
struct FramePartSample {
    pos: Option<Vec3>,
    scale: Option<Vec3>,
    axis_x: Option<Vec3>,
    axis_y: Option<Vec3>,
    axis_z: Option<Vec3>,
}

/// Read a CoD `.xanim_bin` binary TLV file (either `*LZ4*`-compressed or raw uncompressed).
pub fn read_xanim_bin(bytes: &[u8]) -> AfResult<AfAnim> {
    let data = decompress_cod_lz4(bytes)?;
    if data.is_empty() {
        return Err(AfError::parse("empty xanim_bin payload"));
    }

    let mut reader = BinReader::new(&data);
    let mut saw_anim_tag = false;
    let mut fps: f32 = 30.0;
    let mut declared_frames: u32 = 0;

    let mut parts_by_idx: BTreeMap<u16, String> = BTreeMap::new();
    let mut frames_raw: BTreeMap<u32, BTreeMap<u16, FramePartSample>> = BTreeMap::new();
    let mut notetracks: Vec<AfNotetrack> = Vec::new();

    let mut cur_frame: Option<u32> = None;
    let mut cur_part: Option<u16> = None;

    while reader.remaining() >= 2 {
        let tag_offset = reader.pos();
        let tag = reader.read_u16()?;

        match tag {
            TAG_COMMENT => {
                let _ = reader.read_u16()?;
                let _ = reader.read_aligned_cstr()?;
            }
            TAG_ANIMATION => {
                let _ = reader.read_u16()?;
                saw_anim_tag = true;
            }
            TAG_VERSION => {
                let ver = reader.read_u16()?;
                if ver == 0 || ver > 16 {
                    return Err(AfError::parse(format!(
                        "unsupported xanim_bin version {ver}"
                    )));
                }
            }
            TAG_NUMPARTS => {
                let nparts = reader.read_u16()? as usize;
                check_cap("xanim_bin parts", nparts, MAX_BONES)?;
            }
            TAG_PART => {
                let idx = reader.read_u16()?;
                let name = reader.read_aligned_cstr()?;
                check_cap("xanim_bin parts", parts_by_idx.len() + 1, MAX_BONES)?;
                parts_by_idx.insert(idx, name);
            }
            TAG_FRAMERATE => {
                let raw_fps = reader.read_u16()?;
                fps = (raw_fps.max(1)) as f32;
            }
            TAG_NUMFRAMES => {
                let _ = reader.read_u16()?;
                declared_frames = reader.read_u32()?;
                check_cap("xanim_bin frames", declared_frames as usize, MAX_FRAMES)?;
            }
            TAG_FRAME => {
                let _ = reader.read_u16()?;
                let fidx = reader.read_u32()?;
                check_cap("xanim_bin frames", frames_raw.len() + 1, MAX_FRAMES)?;
                frames_raw.entry(fidx).or_default();
                cur_frame = Some(fidx);
                cur_part = None;
            }
            TAG_PART_DATA => {
                let pidx = reader.read_u16()?;
                cur_part = Some(pidx);
            }
            TAG_OFFSET => {
                let _ = reader.read_u16()?;
                let [ox, oy, oz] = reader.read_f32x3()?;
                if let (Some(fi), Some(pi)) = (cur_frame, cur_part) {
                    let entry = frames_raw.entry(fi).or_default().entry(pi).or_default();
                    entry.pos = Some(Vec3::new(
                        finite_or(ox, 0.0),
                        finite_or(oy, 0.0),
                        finite_or(oz, 0.0),
                    ));
                }
            }
            TAG_SCALE => {
                let _ = reader.read_u16()?;
                let [sx, sy, sz] = reader.read_f32x3()?;
                if let (Some(fi), Some(pi)) = (cur_frame, cur_part) {
                    let entry = frames_raw.entry(fi).or_default().entry(pi).or_default();
                    entry.scale = Some(Vec3::new(
                        finite_or(sx, 1.0),
                        finite_or(sy, 1.0),
                        finite_or(sz, 1.0),
                    ));
                }
            }
            TAG_AXIS_X | TAG_AXIS_Y | TAG_AXIS_Z => {
                let [ax, ay, az] = reader.read_i16x3()?;
                let v = Vec3::new(
                    ax as f32 / 32767.0,
                    ay as f32 / 32767.0,
                    az as f32 / 32767.0,
                );
                if let (Some(fi), Some(pi)) = (cur_frame, cur_part) {
                    let entry = frames_raw.entry(fi).or_default().entry(pi).or_default();
                    match tag {
                        TAG_AXIS_X => entry.axis_x = Some(v),
                        TAG_AXIS_Y => entry.axis_y = Some(v),
                        _ => entry.axis_z = Some(v),
                    }
                }
            }
            TAG_NOTETRACKS => {
                let count = reader.read_u16()? as usize;
                check_cap("xanim_bin notetracks", count, MAX_NOTETRACKS)?;
            }
            TAG_NOTETRACK_PER_PART => {
                let _part_idx = reader.read_u16()?;
            }
            TAG_NOTETRACK_KEY => {
                let _ = reader.read_u16()?;
                let frame = reader.read_u32()?;
                let name = reader.read_aligned_cstr()?;
                check_cap("xanim_bin notetracks", notetracks.len() + 1, MAX_NOTETRACKS)?;
                notetracks.push(AfNotetrack { frame, name });
            }
            0x0000 => {
                // Trailing zero padding at EOF.
            }
            unknown => {
                return Err(AfError::parse(format!(
                    "unknown xanim_bin tag 0x{unknown:04X} at offset 0x{tag_offset:X}"
                )));
            }
        }
    }

    if !saw_anim_tag && parts_by_idx.is_empty() && frames_raw.is_empty() {
        return Err(AfError::parse(
            "invalid xanim_bin stream: missing ANIMATION header and frame data",
        ));
    }

    let mut tracks: Vec<AfAnimBoneTrack> = Vec::with_capacity(parts_by_idx.len());
    for (&pidx, pname) in &parts_by_idx {
        let mut rotations = Vec::new();
        let mut translations = Vec::new();
        let mut scales = Vec::new();

        for (&fidx, part_map) in &frames_raw {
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

    let max_frame_key = frames_raw.keys().next_back().map(|&k| k + 1).unwrap_or(0);
    let frame_count = declared_frames
        .max(max_frame_key)
        .max(frames_raw.len() as u32)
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

/// Write an `AfAnim` to CoD `.xanim_bin` binary TLV format.
/// When `compress` is `true`, wraps the payload in a `*LZ4*` container.
pub fn write_xanim_bin(anim: &AfAnim, compress: bool) -> AfResult<Vec<u8>> {
    if anim.tracks.len() > u16::MAX as usize {
        return Err(AfError::format(format!(
            "xanim_bin supports at most {} parts, got {}",
            u16::MAX,
            anim.tracks.len()
        )));
    }

    let mut out = Vec::with_capacity(4096);

    // Header
    out.extend_from_slice(&(TAG_COMMENT as u32).to_le_bytes());
    write_aligned_cstr(&mut out, "CoD-AssetForge XANIM_BIN");
    out.extend_from_slice(&(TAG_ANIMATION as u32).to_le_bytes());
    out.extend_from_slice(&TAG_VERSION.to_le_bytes());
    out.extend_from_slice(&3u16.to_le_bytes());

    // Parts
    out.extend_from_slice(&TAG_NUMPARTS.to_le_bytes());
    out.extend_from_slice(&(anim.tracks.len() as u16).to_le_bytes());
    for (idx, tr) in anim.tracks.iter().enumerate() {
        out.extend_from_slice(&TAG_PART.to_le_bytes());
        out.extend_from_slice(&(idx as u16).to_le_bytes());
        write_aligned_cstr(&mut out, &tr.bone_name);
    }

    let fps_u16 = anim.fps.round().clamp(1.0, u16::MAX as f32) as u16;
    out.extend_from_slice(&TAG_FRAMERATE.to_le_bytes());
    out.extend_from_slice(&fps_u16.to_le_bytes());

    // Index all keyframes by frame -> part index.
    type PartPose = (Option<Vec3>, Option<Vec3>, Option<Quat>);
    let mut frame_map: BTreeMap<u32, BTreeMap<u16, PartPose>> = BTreeMap::new();
    for (pidx, tr) in anim.tracks.iter().enumerate() {
        let p = pidx as u16;
        for &(f, t) in &tr.translations {
            frame_map.entry(f).or_default().entry(p).or_default().0 = Some(t);
        }
        for &(f, s) in &tr.scales {
            frame_map.entry(f).or_default().entry(p).or_default().1 = Some(s);
        }
        for &(f, q) in &tr.rotations {
            frame_map.entry(f).or_default().entry(p).or_default().2 = Some(q);
        }
    }

    let num_frames = anim.frame_count.max(frame_map.len() as u32);
    out.extend_from_slice(&(TAG_NUMFRAMES as u32).to_le_bytes());
    out.extend_from_slice(&num_frames.to_le_bytes());

    for (fidx, parts) in &frame_map {
        out.extend_from_slice(&(TAG_FRAME as u32).to_le_bytes());
        out.extend_from_slice(&fidx.to_le_bytes());

        for (&pidx, &(pos, scale, rot)) in parts {
            out.extend_from_slice(&TAG_PART_DATA.to_le_bytes());
            out.extend_from_slice(&pidx.to_le_bytes());

            let p = pos.unwrap_or(Vec3::ZERO);
            out.extend_from_slice(&(TAG_OFFSET as u32).to_le_bytes());
            out.extend_from_slice(&p.x.to_le_bytes());
            out.extend_from_slice(&p.y.to_le_bytes());
            out.extend_from_slice(&p.z.to_le_bytes());

            if let Some(sc) = scale {
                out.extend_from_slice(&(TAG_SCALE as u32).to_le_bytes());
                out.extend_from_slice(&sc.x.to_le_bytes());
                out.extend_from_slice(&sc.y.to_le_bytes());
                out.extend_from_slice(&sc.z.to_le_bytes());
            }

            let m = rot.unwrap_or(Quat::IDENTITY).to_mat3();
            let ax = m.col(0);
            let ay = m.col(1);
            let az = m.col(2);

            out.extend_from_slice(&TAG_AXIS_X.to_le_bytes());
            out.extend_from_slice(&clamp_f32_to_i16(ax.x).to_le_bytes());
            out.extend_from_slice(&clamp_f32_to_i16(ax.y).to_le_bytes());
            out.extend_from_slice(&clamp_f32_to_i16(ax.z).to_le_bytes());

            out.extend_from_slice(&TAG_AXIS_Y.to_le_bytes());
            out.extend_from_slice(&clamp_f32_to_i16(ay.x).to_le_bytes());
            out.extend_from_slice(&clamp_f32_to_i16(ay.y).to_le_bytes());
            out.extend_from_slice(&clamp_f32_to_i16(ay.z).to_le_bytes());

            out.extend_from_slice(&TAG_AXIS_Z.to_le_bytes());
            out.extend_from_slice(&clamp_f32_to_i16(az.x).to_le_bytes());
            out.extend_from_slice(&clamp_f32_to_i16(az.y).to_le_bytes());
            out.extend_from_slice(&clamp_f32_to_i16(az.z).to_le_bytes());
        }
    }

    // Notetracks
    let note_count = anim.notetracks.len().min(u16::MAX as usize);
    out.extend_from_slice(&TAG_NOTETRACKS.to_le_bytes());
    out.extend_from_slice(&(note_count as u16).to_le_bytes());
    if note_count > 0 {
        out.extend_from_slice(&TAG_NOTETRACK_PER_PART.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        for note in anim.notetracks.iter().take(note_count) {
            out.extend_from_slice(&(TAG_NOTETRACK_KEY as u32).to_le_bytes());
            out.extend_from_slice(&note.frame.to_le_bytes());
            write_aligned_cstr(&mut out, &note.name);
        }
    }

    if compress {
        Ok(compress_cod_lz4(&out))
    } else {
        Ok(out)
    }
}
