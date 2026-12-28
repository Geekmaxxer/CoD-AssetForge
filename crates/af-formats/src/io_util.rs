use af_core::{AfError, AfResult};

/// Hard safety limits to prevent malformed or malicious binary headers from triggering OOM.
pub const MAX_BONES: usize = 65_536;
pub const MAX_VERTS: usize = 10_000_000;
pub const MAX_FACES: usize = 20_000_000;
pub const MAX_MATERIALS: usize = 65_536;
pub const MAX_OBJECTS: usize = 65_536;
pub const MAX_FRAMES: usize = 1_000_000;
pub const MAX_NOTETRACKS: usize = 65_536;
pub const MAX_KEYFRAMES: usize = 10_000_000;
pub const MAX_CSTRING_LEN: usize = 65_536;
pub const MAX_UV_LAYERS: usize = 32;

/// Bounds-checked little-endian binary reader that never panics on truncated or malformed streams.
#[derive(Debug, Clone)]
pub struct BinReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BinReader<'a> {
    #[inline]
    pub const fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    #[inline]
    pub const fn pos(&self) -> usize {
        self.pos
    }

    #[inline]
    pub const fn len(&self) -> usize {
        self.data.len()
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    #[inline]
    pub const fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    #[inline]
    pub fn set_pos(&mut self, new_pos: usize) -> AfResult<()> {
        if new_pos > self.data.len() {
            return Err(AfError::parse(format!(
                "seek position {new_pos} exceeds buffer length {}",
                self.data.len()
            )));
        }
        self.pos = new_pos;
        Ok(())
    }

    #[inline]
    pub fn read_bytes(&mut self, len: usize) -> AfResult<&'a [u8]> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| AfError::parse("binary reader offset overflow"))?;
        if end > self.data.len() {
            return Err(AfError::parse(format!(
                "unexpected EOF at offset 0x{:X}: need {len} bytes, only {} remaining",
                self.pos,
                self.remaining()
            )));
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    #[inline]
    pub fn skip(&mut self, len: usize) -> AfResult<()> {
        let _ = self.read_bytes(len)?;
        Ok(())
    }

    #[inline]
    pub fn read_u8(&mut self) -> AfResult<u8> {
        Ok(self.read_bytes(1)?[0])
    }

    #[inline]
    pub fn read_i8(&mut self) -> AfResult<i8> {
        Ok(self.read_u8()? as i8)
    }

    #[inline]
    pub fn read_u16(&mut self) -> AfResult<u16> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    #[inline]
    pub fn read_i16(&mut self) -> AfResult<i16> {
        let b = self.read_bytes(2)?;
        Ok(i16::from_le_bytes([b[0], b[1]]))
    }

    #[inline]
    pub fn read_u32(&mut self) -> AfResult<u32> {
        let b = self.read_bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    #[inline]
    pub fn read_i32(&mut self) -> AfResult<i32> {
        let b = self.read_bytes(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    #[inline]
    pub fn read_f32(&mut self) -> AfResult<f32> {
        let b = self.read_bytes(4)?;
        Ok(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    #[inline]
    pub fn read_f64(&mut self) -> AfResult<f64> {
        let b = self.read_bytes(8)?;
        Ok(f64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    #[inline]
    pub fn read_f32x3(&mut self) -> AfResult<[f32; 3]> {
        Ok([self.read_f32()?, self.read_f32()?, self.read_f32()?])
    }

    #[inline]
    pub fn read_f32x4(&mut self) -> AfResult<[f32; 4]> {
        Ok([
            self.read_f32()?,
            self.read_f32()?,
            self.read_f32()?,
            self.read_f32()?,
        ])
    }

    #[inline]
    pub fn read_i16x3(&mut self) -> AfResult<[i16; 3]> {
        Ok([self.read_i16()?, self.read_i16()?, self.read_i16()?])
    }

    /// Read a null-terminated UTF-8 (lossy) string with a safety cap.
    pub fn read_cstr(&mut self) -> AfResult<String> {
        let start = self.pos;
        let max_end = self.data.len().min(start.saturating_add(MAX_CSTRING_LEN));
        let rel_nul = self.data[start..max_end]
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| {
                AfError::parse(format!(
                    "unterminated null-terminated string at offset 0x{start:X}"
                ))
            })?;
        let s = String::from_utf8_lossy(&self.data[start..start + rel_nul]).into_owned();
        self.pos = start + rel_nul + 1;
        Ok(s)
    }

    /// Read a null-terminated string followed by 0..3 bytes of 4-byte alignment padding
    /// (matching CoD `.xmodel_bin` and `.xanim_bin` `WriteAlignedString`).
    pub fn read_aligned_cstr(&mut self) -> AfResult<String> {
        let start = self.pos;
        let s = self.read_cstr()?;
        let len_with_nul = self.pos - start;
        let pad = (4 - (len_with_nul % 4)) % 4;
        if pad > 0 {
            let _ = self.read_bytes(pad)?;
        }
        Ok(s)
    }

    /// Read a variable-width unsigned index (`u8` if `count <= 0xFF`, `u16` if `<= 0xFFFF`, else `u32`).
    #[inline]
    pub fn read_var_index(&mut self, count: usize) -> AfResult<u32> {
        if count <= 0xFF {
            Ok(self.read_u8()? as u32)
        } else if count <= 0xFFFF {
            Ok(self.read_u16()? as u32)
        } else {
            self.read_u32()
        }
    }
}

/// Write a null-terminated string padded to a 4-byte boundary.
pub fn write_aligned_cstr(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    for &b in bytes {
        if b != 0 {
            out.push(b);
        }
    }
    out.push(0);
    let len_with_nul = bytes.iter().filter(|&&b| b != 0).count() + 1;
    let pad = (4 - (len_with_nul % 4)) % 4;
    for _ in 0..pad {
        out.push(0);
    }
}

/// Write a null-terminated string with no interior NULs.
pub fn write_cstr(out: &mut Vec<u8>, s: &str) {
    for &b in s.as_bytes() {
        if b != 0 {
            out.push(b);
        }
    }
    out.push(0);
}

/// Write a variable-width unsigned index matching `BinReader::read_var_index`.
#[inline]
pub fn write_var_index(out: &mut Vec<u8>, value: u32, count: usize) {
    if count <= 0xFF {
        out.push(value as u8);
    } else if count <= 0xFFFF {
        out.extend_from_slice(&(value as u16).to_le_bytes());
    } else {
        out.extend_from_slice(&value.to_le_bytes());
    }
}

/// Quantize a normalized float in `[-1.0, 1.0]` to `i16` (`[-32767, 32767]`).
#[inline]
pub fn clamp_f32_to_i16(v: f32) -> i16 {
    if !v.is_finite() {
        return 0;
    }
    let clamped = v.clamp(-1.0, 1.0);
    (clamped * 32767.0).round().clamp(-32767.0, 32767.0) as i16
}

/// Quantize a normalized float in `[0.0, 1.0]` to `u8`.
#[inline]
pub fn clamp_f32_to_u8(v: f32) -> u8 {
    if !v.is_finite() {
        return 255;
    }
    (v.clamp(0.0, 1.0) * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Strip Blender numeric duplicate suffixes such as `.001`, `.002`, `.123`.
pub fn strip_blender_suffix(name: &str) -> &str {
    if let Some((prefix, suffix)) = name.rsplit_once('.') {
        if !prefix.is_empty() && !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()) {
            return prefix;
        }
    }
    name
}

/// Ensure a float is finite, replacing NaN/Inf with `fallback`.
#[inline]
pub fn finite_or(v: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        fallback
    }
}

/// Validate a count against a safety cap, returning `AfError::Parse` if exceeded.
#[inline]
pub fn check_cap(label: &str, count: usize, cap: usize) -> AfResult<()> {
    if count > cap {
        return Err(AfError::parse(format!(
            "{label} count {count} exceeds safety cap of {cap}"
        )));
    }
    Ok(())
}
