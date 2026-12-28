use af_core::{AfError, AfIwiFlags, AfPixelFormat, AfResult, AfTexture, TargetGame};

use crate::dxt::{
    decode_format, downsample_mip_once, encode_format, mip_count_2d, mip_count_3d,
};
use crate::pbr_baker::{validate_dimensions, RgbaImageBuf, MAX_IMAGE_DIM};

/// IWI file magic tag (`"IWi"`).
pub const IWI_MAGIC: [u8; 3] = *b"IWi";
/// Call of Duty: World at War (T4) IWI binary version.
pub const IWI_VERSION_T4: u8 = 6;
/// Call of Duty: Black Ops (T5) IWI binary version.
pub const IWI_VERSION_T5: u8 = 13;
/// Exact T4 IWI v6 header size (`4B version header + 24B iwi6::IwiHeader`).
pub const IWI_V6_HEADER_SIZE: usize = 28;
/// Exact T5 IWI v13 header size (`4B version header + 44B iwi13::IwiHeader`).
pub const IWI_V13_HEADER_SIZE: usize = 48;

fn mip_level_byte_size(
    format: AfPixelFormat,
    width: u16,
    height: u16,
    depth: u16,
    is_volmap: bool,
    face_count: usize,
    mip_level: usize,
) -> AfResult<usize> {
    let shift = mip_level.min(31) as u32;
    let mw = ((width as u32) >> shift).max(1);
    let mh = ((height as u32) >> shift).max(1);
    let md = if is_volmap {
        ((depth as u32) >> shift).max(1) as usize
    } else {
        1usize
    };
    let slice_bytes = format.mip_byte_size(mw, mh);
    slice_bytes
        .checked_mul(md)
        .and_then(|v| v.checked_mul(face_count))
        .ok_or_else(|| AfError::validation("IWI mip level byte size overflow"))
}

fn validate_texture_for_write(
    tex: &AfTexture,
    allow_rgba16f: bool,
) -> AfResult<(u8, u16, bool, usize, usize)> {
    if !allow_rgba16f && tex.format == AfPixelFormat::Rgba16F {
        return Err(AfError::format(
            "IWI v6 does not support Rgba16F pixel format",
        ));
    }

    validate_dimensions(tex.width as u32, tex.height as u32)?;

    let is_cubemap = (tex.flags & AfIwiFlags::CUBEMAP) != 0;
    let is_volmap = (tex.flags & AfIwiFlags::VOLMAP) != 0;
    if is_cubemap && is_volmap {
        return Err(AfError::validation(
            "IWI texture cannot set both CUBEMAP and VOLMAP flags",
        ));
    }

    let header_depth = if is_volmap {
        if tex.depth == 0 || (tex.depth as u32) > MAX_IMAGE_DIM {
            return Err(AfError::validation(format!(
                "invalid IWI volmap depth {}",
                tex.depth
            )));
        }
        tex.depth
    } else {
        1u16
    };

    let face_count = if is_cubemap { 6usize } else { 1usize };
    let full_mip_count = if is_volmap {
        mip_count_3d(tex.width as u32, tex.height as u32, header_depth as u32)
    } else {
        mip_count_2d(tex.width as u32, tex.height as u32)
    };

    if tex.mipmaps.is_empty() {
        return Err(AfError::validation(
            "IWI texture must contain at least mip level 0",
        ));
    }

    let mut flags = tex.flags;
    let mip_count = if (flags & AfIwiFlags::NOMIPMAPS) != 0 {
        if tex.mipmaps.len() != 1 {
            return Err(AfError::validation(format!(
                "IWI texture has NOMIPMAPS flag set but provided {} mip levels",
                tex.mipmaps.len()
            )));
        }
        1usize
    } else if tex.mipmaps.len() == 1 && full_mip_count > 1 {
        flags |= AfIwiFlags::NOMIPMAPS;
        1usize
    } else if tex.mipmaps.len() == full_mip_count {
        full_mip_count
    } else {
        return Err(AfError::validation(format!(
            "IWI texture mipmap count mismatch: got {}, expected {} for {}x{}x{}",
            tex.mipmaps.len(),
            full_mip_count,
            tex.width,
            tex.height,
            header_depth
        )));
    };

    for m in 0..mip_count {
        let expected = mip_level_byte_size(
            tex.format,
            tex.width,
            tex.height,
            header_depth,
            is_volmap,
            face_count,
            m,
        )?;
        if tex.mipmaps[m].len() != expected {
            return Err(AfError::validation(format!(
                "IWI mip level {m} byte length mismatch: got {}, expected {}",
                tex.mipmaps[m].len(),
                expected
            )));
        }
    }

    Ok((flags, header_depth, is_volmap, face_count, mip_count))
}

/// Serialize an `AfTexture` into a native T4 World at War IWI v6 (`IWi\x06`, 28-byte header)
/// matching OpenAssetTools `IwiWriter6.cpp` byte-for-byte.
pub fn write_iwi_v6(tex: &AfTexture) -> AfResult<Vec<u8>> {
    let (flags, header_depth, is_volmap, face_count, mip_count) =
        validate_texture_for_write(tex, false)?;

    let mut file_size_for_picmip = [0u32; 4];
    let mut current_size = IWI_V6_HEADER_SIZE;

    for m in (0..mip_count).rev() {
        let mip_bytes = mip_level_byte_size(
            tex.format,
            tex.width,
            tex.height,
            header_depth,
            is_volmap,
            face_count,
            m,
        )?;
        current_size = current_size
            .checked_add(mip_bytes)
            .ok_or_else(|| AfError::validation("IWI v6 total file size overflow"))?;
        if current_size > u32::MAX as usize {
            return Err(AfError::validation("IWI v6 file size exceeds u32::MAX"));
        }
        if m < 4 {
            file_size_for_picmip[m] = current_size as u32;
        }
    }

    let mut out = Vec::with_capacity(current_size);
    // 4-byte IwiVersionHeader
    out.extend_from_slice(&IWI_MAGIC);
    out.push(IWI_VERSION_T4);
    // 24-byte iwi6::IwiHeader
    out.push(tex.format.iwi_format_id() as u8);
    out.push(flags);
    out.extend_from_slice(&tex.width.to_le_bytes());
    out.extend_from_slice(&tex.height.to_le_bytes());
    out.extend_from_slice(&header_depth.to_le_bytes());
    for sz in file_size_for_picmip {
        out.extend_from_slice(&sz.to_le_bytes());
    }
    debug_assert_eq!(out.len(), IWI_V6_HEADER_SIZE);

    // Payload stored smallest-to-largest (mip N-1 down to mip 0).
    for m in (0..mip_count).rev() {
        out.extend_from_slice(&tex.mipmaps[m]);
    }
    debug_assert_eq!(out.len(), current_size);

    Ok(out)
}

/// Serialize an `AfTexture` into a native T5 Black Ops IWI v13 (`IWi\x0D`, 48-byte header)
/// matching OpenAssetTools `IwiWriter13.cpp` byte-for-byte.
pub fn write_iwi_v13(tex: &AfTexture) -> AfResult<Vec<u8>> {
    let (flags, header_depth, is_volmap, face_count, mip_count) =
        validate_texture_for_write(tex, true)?;

    let mut file_size_for_picmip = [0u32; 8];
    let mut current_size = IWI_V13_HEADER_SIZE;

    for m in (0..mip_count).rev() {
        let mip_bytes = mip_level_byte_size(
            tex.format,
            tex.width,
            tex.height,
            header_depth,
            is_volmap,
            face_count,
            m,
        )?;
        current_size = current_size
            .checked_add(mip_bytes)
            .ok_or_else(|| AfError::validation("IWI v13 total file size overflow"))?;
        if current_size > u32::MAX as usize {
            return Err(AfError::validation("IWI v13 file size exceeds u32::MAX"));
        }
        if m < 8 {
            file_size_for_picmip[m] = current_size as u32;
        }
    }

    let gamma = if tex.gamma.is_finite() {
        tex.gamma
    } else {
        0.0f32
    };

    let mut out = Vec::with_capacity(current_size);
    // 4-byte IwiVersionHeader
    out.extend_from_slice(&IWI_MAGIC);
    out.push(IWI_VERSION_T5);
    // 44-byte iwi13::IwiHeader
    out.push(tex.format.iwi_format_id() as u8);
    out.push(flags);
    out.extend_from_slice(&tex.width.to_le_bytes());
    out.extend_from_slice(&tex.height.to_le_bytes());
    out.extend_from_slice(&header_depth.to_le_bytes());
    out.extend_from_slice(&gamma.to_le_bytes());
    for sz in file_size_for_picmip {
        out.extend_from_slice(&sz.to_le_bytes());
    }
    debug_assert_eq!(out.len(), IWI_V13_HEADER_SIZE);

    // Payload stored smallest-to-largest (mip N-1 down to mip 0).
    for m in (0..mip_count).rev() {
        out.extend_from_slice(&tex.mipmaps[m]);
    }
    debug_assert_eq!(out.len(), current_size);

    Ok(out)
}

/// Parse and strictly validate a T4 IWI v6 (`IWi\x06`) or T5 IWI v13 (`IWi\x0D`) binary buffer.
/// Returns `(AfTexture, version)` with mipmaps ordered largest-first (`mipmaps[0]` is mip 0).
/// Never panics on truncated, malformed, or hostile inputs.
pub fn read_iwi(bytes: &[u8]) -> AfResult<(AfTexture, u8)> {
    if bytes.len() < 4 {
        return Err(AfError::parse(format!(
            "IWI buffer too short for version header ({} bytes)",
            bytes.len()
        )));
    }
    if bytes[0..3] != IWI_MAGIC {
        return Err(AfError::parse("invalid IWI magic (expected 'IWi')"));
    }

    let version = bytes[3];
    let (header_size, picmip_slots) = match version {
        IWI_VERSION_T4 => (IWI_V6_HEADER_SIZE, 4usize),
        IWI_VERSION_T5 => (IWI_V13_HEADER_SIZE, 8usize),
        other => {
            return Err(AfError::format(format!(
                "unsupported IWI version {other} (supported: 6 for T4, 13 for T5)"
            )));
        }
    };

    if bytes.len() < header_size {
        return Err(AfError::parse(format!(
            "IWI v{version} buffer truncated: {} bytes < {header_size}-byte header",
            bytes.len()
        )));
    }

    let format_id = bytes[4] as i8;
    let format = AfPixelFormat::from_iwi_format_id(format_id).ok_or_else(|| {
        AfError::format(format!(
            "unsupported or invalid IWI v{version} pixel format id 0x{:02X}",
            bytes[4]
        ))
    })?;
    if version == IWI_VERSION_T4 && format == AfPixelFormat::Rgba16F {
        return Err(AfError::format(
            "IWI v6 cannot use Rgba16F pixel format 0x13",
        ));
    }

    let flags = bytes[5];
    let width = u16::from_le_bytes([bytes[6], bytes[7]]);
    let height = u16::from_le_bytes([bytes[8], bytes[9]]);
    let raw_depth = u16::from_le_bytes([bytes[10], bytes[11]]);

    validate_dimensions(width as u32, height as u32)?;

    let is_cubemap = (flags & AfIwiFlags::CUBEMAP) != 0;
    let is_volmap = (flags & AfIwiFlags::VOLMAP) != 0;
    if is_cubemap && is_volmap {
        return Err(AfError::parse(
            "IWI header sets both CUBEMAP and VOLMAP flags",
        ));
    }

    let depth = if is_volmap {
        if raw_depth == 0 || (raw_depth as u32) > MAX_IMAGE_DIM {
            return Err(AfError::parse(format!(
                "invalid IWI volmap depth {raw_depth}"
            )));
        }
        raw_depth
    } else {
        1u16
    };

    let (gamma, picmip_offset) = if version == IWI_VERSION_T5 {
        let g = f32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
        (if g.is_finite() { g } else { 0.0 }, 16usize)
    } else {
        (0.0f32, 12usize)
    };

    let mut picmip_sizes = [0u32; 8];
    for (slot, dst) in picmip_sizes.iter_mut().enumerate().take(picmip_slots) {
        let off = picmip_offset + slot * 4;
        *dst = u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]);
    }

    let face_count = if is_cubemap { 6usize } else { 1usize };
    let has_mipmaps = (flags & AfIwiFlags::NOMIPMAPS) == 0;
    let mip_count = if has_mipmaps {
        if is_volmap {
            mip_count_3d(width as u32, height as u32, depth as u32)
        } else {
            mip_count_2d(width as u32, height as u32)
        }
    } else {
        1usize
    };

    let mut mipmaps = vec![Vec::new(); mip_count];
    let mut cursor = header_size;

    for m in (0..mip_count).rev() {
        let mip_bytes = mip_level_byte_size(
            format, width, height, depth, is_volmap, face_count, m,
        )?;
        let next_cursor = cursor
            .checked_add(mip_bytes)
            .ok_or_else(|| AfError::parse("IWI payload offset overflow"))?;

        if m < picmip_slots && picmip_sizes[m] as usize != next_cursor {
            return Err(AfError::parse(format!(
                "IWI v{version} invalid fileSizeForPicmip[{m}]: header has {}, expected {next_cursor}",
                picmip_sizes[m]
            )));
        }

        if next_cursor > bytes.len() {
            return Err(AfError::parse(format!(
                "IWI v{version} truncated in mip level {m}: need {next_cursor} bytes, file has {}",
                bytes.len()
            )));
        }

        mipmaps[m] = bytes[cursor..next_cursor].to_vec();
        cursor = next_cursor;
    }

    if cursor != bytes.len() {
        return Err(AfError::parse(format!(
            "IWI v{version} trailing bytes: consumed {cursor} bytes, buffer has {}",
            bytes.len()
        )));
    }

    Ok((
        AfTexture {
            name: String::new(),
            width,
            height,
            depth,
            format,
            flags,
            gamma,
            mipmaps,
        },
        version,
    ))
}

/// High-level streaming helper: encode mip 0 directly from borrowed `img` (zero mip-0 clone),
/// stream remaining mip levels one-by-one (dropping each prior RGBA mip immediately after
/// downsampling), serialize to T4 v6 or T5 v13 IWI, and return `(iwi_bytes, encoded_mip0_bytes)`.
pub fn encode_rgba_to_iwi_with_mip0(
    img: &RgbaImageBuf,
    format: AfPixelFormat,
    target: TargetGame,
    flags: u8,
    is_normal: bool,
) -> AfResult<(Vec<u8>, Vec<u8>)> {
    validate_dimensions(img.width, img.height)?;
    if img.width > u16::MAX as u32 || img.height > u16::MAX as u32 {
        return Err(AfError::validation(format!(
            "IWI dimensions {}x{} exceed u16::MAX",
            img.width, img.height
        )));
    }

    let nomipmaps = (flags & AfIwiFlags::NOMIPMAPS) != 0;
    let total_mips = if nomipmaps {
        1
    } else {
        mip_count_2d(img.width, img.height)
    };

    let mut encoded_mips = Vec::with_capacity(total_mips);
    // Encode mip 0 directly from the borrowed input buffer (avoids cloning 64 MiB on 4K images).
    encoded_mips.push(encode_format(img, format)?);

    if !nomipmaps && total_mips > 1 {
        let mut cur_w = (img.width >> 1).max(1);
        let mut cur_h = (img.height >> 1).max(1);
        let mut current = downsample_mip_once(img, cur_w, cur_h, is_normal);
        encoded_mips.push(encode_format(&current, format)?);

        while cur_w > 1 || cur_h > 1 {
            let next_w = (cur_w >> 1).max(1);
            let next_h = (cur_h >> 1).max(1);
            let next = downsample_mip_once(&current, next_w, next_h, is_normal);
            // Drop previous uncompressed mip before encoding the next level.
            current = next;
            cur_w = next_w;
            cur_h = next_h;
            encoded_mips.push(encode_format(&current, format)?);
        }
    }

    let mut tex = AfTexture {
        name: String::new(),
        width: img.width as u16,
        height: img.height as u16,
        depth: 1,
        format,
        flags,
        gamma: 0.0,
        mipmaps: encoded_mips,
    };

    let iwi_bytes = match target {
        TargetGame::T4 => write_iwi_v6(&tex)?,
        TargetGame::T5 => write_iwi_v13(&tex)?,
    };
    let mip0_bytes = tex.mipmaps.swap_remove(0);

    Ok((iwi_bytes, mip0_bytes))
}

/// High-level helper: stream mip-by-mip downsampling and compression, and serialize to T4 v6 or T5 v13 IWI.
pub fn encode_rgba_to_iwi(
    img: &RgbaImageBuf,
    format: AfPixelFormat,
    target: TargetGame,
    flags: u8,
    is_normal: bool,
) -> AfResult<Vec<u8>> {
    let (iwi_bytes, _mip0) = encode_rgba_to_iwi_with_mip0(img, format, target, flags, is_normal)?;
    Ok(iwi_bytes)
}

/// High-level helper: parse a T4 v6 or T5 v13 IWI buffer and decode mip level 0 to RGBA8.
pub fn decode_iwi_mip0_to_rgba(bytes: &[u8]) -> AfResult<(RgbaImageBuf, u8, AfPixelFormat)> {
    let (tex, version) = read_iwi(bytes)?;
    let mip0 = tex
        .mipmaps
        .first()
        .ok_or_else(|| AfError::parse("IWI texture contains no mip 0 payload"))?;
    let single_slice = tex.format.mip_byte_size(tex.width as u32, tex.height as u32);
    if mip0.len() < single_slice {
        return Err(AfError::parse("IWI mip 0 slice truncated"));
    }
    let img = decode_format(
        &mip0[..single_slice],
        tex.width as u32,
        tex.height as u32,
        tex.format,
    )?;
    Ok((img, version, tex.format))
}
