use crate::error::{AfError, AfResult};

/// CoD binary asset container magic prefix used by `.xmodel_bin` and `.xanim_bin`.
pub const COD_LZ4_MAGIC: &[u8; 5] = b"*LZ4*";

/// Maximum permitted decompressed output size (512 MiB) to guard against malformed streams.
pub const MAX_LZ4_DECOMPRESSED_BYTES: usize = 512 * 1024 * 1024;

const MIN_MATCH: usize = 4;
const LAST_LITERALS: usize = 5;
const MFLIMIT: usize = 12;
const MAX_OFFSET: usize = 65535;
const HASH_LOG: usize = 16;
const HASH_TABLE_SIZE: usize = 1 << HASH_LOG;
const HASH_SHIFT: u32 = 32 - HASH_LOG as u32;
const HASH_MULT: u32 = 2_654_435_761;
const EMPTY_HASH_SLOT: u32 = u32::MAX;

#[inline]
fn read_u32_le(data: &[u8], pos: usize) -> u32 {
    u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]])
}

#[inline]
fn hash_u32(val: u32) -> usize {
    (val.wrapping_mul(HASH_MULT) >> HASH_SHIFT) as usize
}

/// Decompress a CoD `*LZ4*` container (5-byte magic + 4-byte LE uncompressed size + raw LZ4 block).
/// If the input does not begin with `*LZ4*`, returns a copy of the raw input bytes unchanged.
pub fn decompress_cod_lz4(input: &[u8]) -> AfResult<Vec<u8>> {
    if !input.starts_with(COD_LZ4_MAGIC) {
        return Ok(input.to_vec());
    }
    if input.len() < 9 {
        return Err(AfError::parse(format!(
            "truncated CoD *LZ4* header: need at least 9 bytes, got {}",
            input.len()
        )));
    }
    let expected_size = u32::from_le_bytes([input[5], input[6], input[7], input[8]]) as usize;
    if expected_size > MAX_LZ4_DECOMPRESSED_BYTES {
        return Err(AfError::parse(format!(
            "CoD *LZ4* declared size {expected_size} exceeds safety cap of {MAX_LZ4_DECOMPRESSED_BYTES} bytes"
        )));
    }
    let payload = &input[9..];
    if expected_size == 0 && payload.is_empty() {
        return Ok(Vec::new());
    }
    decompress_lz4_block(payload, expected_size)
}

/// Compress raw bytes into a CoD `*LZ4*` container (`*LZ4*` + LE u32 uncompressed size + LZ4 block).
pub fn compress_cod_lz4(input: &[u8]) -> Vec<u8> {
    let block = compress_lz4_block(input);
    let mut out = Vec::with_capacity(9 + block.len());
    out.extend_from_slice(COD_LZ4_MAGIC);
    let size_u32 = u32::try_from(input.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&size_u32.to_le_bytes());
    out.extend_from_slice(&block);
    out
}

/// Decompress a raw LZ4 block with strict bounds checks, overflow protection,
/// overlap-safe match copying, and a hard 512 MiB cap.
/// If `expected_size > 0`, enforces exact output size matching `expected_size`.
pub fn decompress_lz4_block(src: &[u8], expected_size: usize) -> AfResult<Vec<u8>> {
    if expected_size > MAX_LZ4_DECOMPRESSED_BYTES {
        return Err(AfError::parse(format!(
            "LZ4 expected size {expected_size} exceeds safety cap of {MAX_LZ4_DECOMPRESSED_BYTES} bytes"
        )));
    }
    if src.is_empty() {
        if expected_size == 0 {
            return Ok(Vec::new());
        }
        return Err(AfError::parse(format!(
            "empty LZ4 block but expected {expected_size} bytes"
        )));
    }

    let max_allowed = if expected_size > 0 {
        expected_size
    } else {
        MAX_LZ4_DECOMPRESSED_BYTES
    };
    // Cap eager pre-allocation so a corrupt header cannot cause an immediate huge OOM.
    let initial_cap = if expected_size > 0 {
        expected_size.min(src.len().saturating_mul(16).max(256)).min(16 * 1024 * 1024)
    } else {
        src.len().saturating_mul(2).min(16 * 1024 * 1024)
    };
    let mut out = Vec::with_capacity(initial_cap);
    let n = src.len();
    let mut pos = 0usize;

    while pos < n {
        let token = src[pos];
        pos += 1;

        let mut lit_len = (token >> 4) as usize;
        if lit_len == 15 {
            loop {
                if pos >= n {
                    return Err(AfError::parse("LZ4 truncated literal length extension"));
                }
                let ext = src[pos];
                pos += 1;
                lit_len = lit_len
                    .checked_add(ext as usize)
                    .ok_or_else(|| AfError::parse("LZ4 literal length overflow"))?;
                if lit_len > max_allowed {
                    return Err(AfError::parse(format!(
                        "LZ4 literal length {lit_len} exceeds limit {max_allowed}"
                    )));
                }
                if ext != 255 {
                    break;
                }
            }
        }

        if lit_len > 0 {
            let end_lit = pos
                .checked_add(lit_len)
                .ok_or_else(|| AfError::parse("LZ4 literal offset overflow"))?;
            if end_lit > n {
                return Err(AfError::parse(format!(
                    "LZ4 literal overrun: need {end_lit}, have {n}"
                )));
            }
            let next_out = out
                .len()
                .checked_add(lit_len)
                .ok_or_else(|| AfError::parse("LZ4 output size overflow"))?;
            if next_out > max_allowed {
                return Err(AfError::parse(format!(
                    "LZ4 output overflow on literals: {next_out} > {max_allowed}"
                )));
            }
            out.extend_from_slice(&src[pos..end_lit]);
            pos = end_lit;
        }

        if pos >= n {
            break;
        }

        if pos + 2 > n {
            return Err(AfError::parse("LZ4 truncated match offset"));
        }
        let offset = (src[pos] as usize) | ((src[pos + 1] as usize) << 8);
        pos += 2;

        if offset == 0 || offset > out.len() {
            return Err(AfError::parse(format!(
                "LZ4 invalid match offset {offset} at output length {}",
                out.len()
            )));
        }

        let mut match_len = ((token & 0x0F) as usize) + MIN_MATCH;
        if (token & 0x0F) == 15 {
            loop {
                if pos >= n {
                    return Err(AfError::parse("LZ4 truncated match length extension"));
                }
                let ext = src[pos];
                pos += 1;
                match_len = match_len
                    .checked_add(ext as usize)
                    .ok_or_else(|| AfError::parse("LZ4 match length overflow"))?;
                if match_len > max_allowed {
                    return Err(AfError::parse(format!(
                        "LZ4 match length {match_len} exceeds limit {max_allowed}"
                    )));
                }
                if ext != 255 {
                    break;
                }
            }
        }

        let next_out = out
            .len()
            .checked_add(match_len)
            .ok_or_else(|| AfError::parse("LZ4 output size overflow"))?;
        if next_out > max_allowed {
            return Err(AfError::parse(format!(
                "LZ4 output overflow on match: {next_out} > {max_allowed}"
            )));
        }

        let mut match_start = out.len() - offset;
        if offset >= match_len {
            out.extend_from_within(match_start..match_start + match_len);
        } else {
            // Overlap-safe copy for repeating patterns (offset < match_len).
            out.reserve(match_len);
            for _ in 0..match_len {
                let b = out[match_start];
                out.push(b);
                match_start += 1;
            }
        }
    }

    if expected_size > 0 && out.len() != expected_size {
        return Err(AfError::parse(format!(
            "LZ4 decompressed size mismatch: got {}, expected {expected_size}",
            out.len()
        )));
    }

    Ok(out)
}

#[inline]
fn write_extended_len(out: &mut Vec<u8>, mut extra: usize) {
    while extra >= 255 {
        out.push(255);
        extra -= 255;
    }
    out.push(extra as u8);
}

/// Compress a raw byte slice into a standard LZ4 block using a 64K hash table.
pub fn compress_lz4_block(src: &[u8]) -> Vec<u8> {
    let n = src.len();
    if n == 0 {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(n + (n / 255) + 16);

    if n < MFLIMIT {
        emit_last_literals(&mut out, src);
        return out;
    }

    let mut hash_table = vec![EMPTY_HASH_SLOT; HASH_TABLE_SIZE];
    let match_limit = n - LAST_LITERALS;
    let mflimit = n - MFLIMIT;

    let mut anchor = 0usize;
    let mut ip = 0usize;

    // Seed first position in hash table and start searching at byte 1.
    hash_table[hash_u32(read_u32_le(src, 0))] = 0;
    ip += 1;

    while ip <= mflimit {
        let mut step = 1usize;
        let mut search_match_nb = 1usize << 6;
        let mut found_match: Option<usize> = None;

        while ip <= mflimit {
            let h = hash_u32(read_u32_le(src, ip));
            let ref_pos = hash_table[h];
            hash_table[h] = ip as u32;

            if ref_pos != EMPTY_HASH_SLOT {
                let cand = ref_pos as usize;
                let offset = ip - cand;
                if offset > 0
                    && offset <= MAX_OFFSET
                    && read_u32_le(src, cand) == read_u32_le(src, ip)
                {
                    found_match = Some(cand);
                    break;
                }
            }

            ip += step;
            search_match_nb += 1;
            step = search_match_nb >> 6;
        }

        let Some(mut match_ref) = found_match else {
            break;
        };

        // Back-extend match while possible within the current literal anchor.
        while ip > anchor && match_ref > 0 && src[ip - 1] == src[match_ref - 1] {
            ip -= 1;
            match_ref -= 1;
        }

        let lit_len = ip - anchor;
        let offset = ip - match_ref;

        // Forward-extend match up to match_limit.
        let mut match_end = ip + MIN_MATCH;
        let mut ref_end = match_ref + MIN_MATCH;
        while match_end < match_limit && src[match_end] == src[ref_end] {
            match_end += 1;
            ref_end += 1;
        }
        let match_len = match_end - ip;
        let ml_code = match_len - MIN_MATCH;

        // Write sequence token.
        let tok_lit = lit_len.min(15) as u8;
        let tok_ml = ml_code.min(15) as u8;
        out.push((tok_lit << 4) | tok_ml);

        if lit_len >= 15 {
            write_extended_len(&mut out, lit_len - 15);
        }
        out.extend_from_slice(&src[anchor..ip]);

        // Write 16-bit LE match offset.
        out.push((offset & 0xFF) as u8);
        out.push(((offset >> 8) & 0xFF) as u8);

        if ml_code >= 15 {
            write_extended_len(&mut out, ml_code - 15);
        }

        ip = match_end;
        anchor = ip;

        if ip <= mflimit {
            // Update hash table just before the new anchor for better ratio.
            let prev = ip.saturating_sub(2);
            hash_table[hash_u32(read_u32_le(src, prev))] = prev as u32;
        }
    }

    emit_last_literals(&mut out, &src[anchor..]);
    out
}

fn emit_last_literals(out: &mut Vec<u8>, lits: &[u8]) {
    let lit_len = lits.len();
    let tok_lit = lit_len.min(15) as u8;
    out.push(tok_lit << 4);
    if lit_len >= 15 {
        write_extended_len(out, lit_len - 15);
    }
    out.extend_from_slice(lits);
}
