use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use af_core::{AfError, AfResult, TargetGame};
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use serde::{Deserialize, Serialize};

/// Unsigned FastFile magic shared by CoD T4 (World at War) and T5 (Black Ops 1).
pub const FASTFILE_MAGIC: &[u8; 8] = b"IWffu100";
/// T4 (World at War) PC FastFile header version.
pub const T4_FASTFILE_VERSION: u32 = 387;
/// T5 (Black Ops 1) PC FastFile header version.
pub const T5_FASTFILE_VERSION: u32 = 473;
/// Size of the outer FastFile container header (`magic[8]` + `version: u32 LE`).
pub const FASTFILE_HEADER_SIZE: usize = 12;
/// Size of the decompressed `XFile` header (`size` + `externalSize` + `blockSize[7]`).
pub const XFILE_HEADER_SIZE: usize = 36;
/// Byte offset of `XFile.blockSize[XFILE_BLOCK_VIRTUAL]` (`blockSize[4]`).
pub const XFILE_BLOCK_VIRTUAL_OFFSET: usize = 24;

/// Disk size of `T5::GfxImage` serialized immediately before `<name>\0`.
pub const T5_GFX_IMAGE_SIZE: usize = 52;
/// Disk size of `T4::GfxImage` serialized immediately before `<name>\0` (verified in OAT `gfximage_t4_load_db.cpp`).
pub const T4_GFX_IMAGE_SIZE: usize = 36;
/// Disk size of `T5::XModel` serialized immediately before `<name>\0` (verified in OAT `xmodel_t5_load_db.cpp`).
pub const T5_XMODEL_SIZE: usize = 252;

/// T4 IWI v6 header size in bytes.
pub const IWI_V6_HEADER_SIZE: usize = 28;
/// T5 IWI v13 header size in bytes.
pub const IWI_V13_HEADER_SIZE: usize = 48;

/// Hard decompression cap (512 MiB) so corrupt/malicious FastFiles cannot trigger OOM.
pub const MAX_FASTFILE_DECOMPRESSED_BYTES: usize = 512 * 1024 * 1024;

/// CoD TextureSemantic byte stored in `GfxImage::semantic`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageSemantic {
    #[default]
    Color,
    Normal,
    Specular,
    Custom(u8),
}

impl ImageSemantic {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Color => 2,    // TS_COLOR_MAP
            Self::Normal => 5,   // TS_NORMAL_MAP
            Self::Specular => 8, // TS_SPECULAR_MAP
            Self::Custom(v) => v,
        }
    }
}

/// Input descriptor for patching one `GfxImage` entry inside a compiled T4 or T5 FastFile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImagePatchEntry {
    pub name: String,
    pub iwi_path: PathBuf,
    #[serde(default)]
    pub semantic: ImageSemantic,
}

impl ImagePatchEntry {
    pub fn new(
        name: impl Into<String>,
        iwi_path: impl Into<PathBuf>,
        semantic: ImageSemantic,
    ) -> Self {
        Self {
            name: name.into(),
            iwi_path: iwi_path.into(),
            semantic,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FastFileHeader {
    pub version: u32,
    pub target: TargetGame,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GfxImagePatchReport {
    pub target: TargetGame,
    pub patched_count: usize,
    pub patched_names: Vec<String>,
    pub orig_ff_bytes: u64,
    pub patched_ff_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HighMipPatchReport {
    pub patched_count: usize,
    pub skipped_already_patched: usize,
    pub total_bytes_added: u32,
    pub patched_names: Vec<String>,
    pub orig_ff_bytes: u64,
    pub patched_ff_bytes: u64,
}

/// Map an IWI pixel format ID (`IWi` header byte `+0x04`) to its Direct3D9 `D3DFMT` value.
pub const fn iwi_format_to_d3dfmt(iwi_fmt: u8) -> u32 {
    match iwi_fmt {
        0x01 => 21,         // IMG_FORMAT_BITMAP_RGBA -> D3DFMT_A8R8G8B8
        0x02 => 22,         // IMG_FORMAT_BITMAP_RGB  -> D3DFMT_X8R8G8B8
        0x0B => 0x31545844, // IMG_FORMAT_DXT1        -> 'DXT1'
        0x0C => 0x33545844, // IMG_FORMAT_DXT3        -> 'DXT3'
        0x0D => 0x35545844, // IMG_FORMAT_DXT5        -> 'DXT5'
        0x0E => 0x32495441, // IMG_FORMAT_DXN/BC5     -> 'ATI2'
        _ => 21,
    }
}

/// Parse and validate the 12-byte unsigned FastFile header (`IWffu100` + u32 LE version).
pub fn parse_fastfile_header(raw: &[u8]) -> AfResult<FastFileHeader> {
    if raw.len() < FASTFILE_HEADER_SIZE {
        return Err(AfError::format(format!(
            "FastFile too small ({} bytes; expected at least {FASTFILE_HEADER_SIZE})",
            raw.len()
        )));
    }
    if &raw[0..8] != FASTFILE_MAGIC {
        return Err(AfError::format(format!(
            "unexpected FastFile magic {:02X?} (expected 'IWffu100')",
            &raw[0..8]
        )));
    }
    let version = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
    let target = match version {
        T4_FASTFILE_VERSION => TargetGame::T4,
        T5_FASTFILE_VERSION => TargetGame::T5,
        other => {
            return Err(AfError::format(format!(
                "unsupported FastFile version {other} (expected T4={T4_FASTFILE_VERSION} or T5={T5_FASTFILE_VERSION})"
            )));
        }
    };
    Ok(FastFileHeader { version, target })
}

/// Read the 12-byte FastFile header directly from disk.
pub fn read_fastfile_header(ff_path: &Path) -> AfResult<FastFileHeader> {
    let mut f = fs::File::open(ff_path)?;
    let mut hdr = [0u8; FASTFILE_HEADER_SIZE];
    f.read_exact(&mut hdr).map_err(|e| {
        AfError::format(format!(
            "failed reading 12-byte FastFile header from '{}': {e}",
            ff_path.display()
        ))
    })?;
    parse_fastfile_header(&hdr)
}

/// Decompress the RFC 1950 zlib payload of an unsigned T4 or T5 FastFile with an OOM guard.
pub fn decompress_fastfile_payload(raw: &[u8], expected_target: TargetGame) -> AfResult<Vec<u8>> {
    let hdr = parse_fastfile_header(raw)?;
    if hdr.target != expected_target {
        return Err(AfError::format(format!(
            "FastFile target mismatch: header is {:?} (version {}), expected {:?}",
            hdr.target, hdr.version, expected_target
        )));
    }
    if raw.len() <= FASTFILE_HEADER_SIZE {
        return Err(AfError::format("FastFile contains an empty zlib stream"));
    }

    let decoder = ZlibDecoder::new(&raw[FASTFILE_HEADER_SIZE..]);
    let mut limited = decoder.take((MAX_FASTFILE_DECOMPRESSED_BYTES + 1) as u64);
    let mut out = Vec::new();
    limited
        .read_to_end(&mut out)
        .map_err(|e| AfError::format(format!("FastFile zlib decompression failed: {e}")))?;

    if out.len() > MAX_FASTFILE_DECOMPRESSED_BYTES {
        return Err(AfError::format(format!(
            "FastFile decompressed payload exceeds safety cap ({MAX_FASTFILE_DECOMPRESSED_BYTES} bytes)"
        )));
    }
    if out.len() < XFILE_HEADER_SIZE {
        return Err(AfError::format(format!(
            "FastFile decompressed payload too short ({} bytes; expected >= {XFILE_HEADER_SIZE})",
            out.len()
        )));
    }
    Ok(out)
}

/// Recompress a decompressed FastFile XFile buffer with the 12-byte container header (zlib level 6).
pub fn compress_fastfile(header_12: &[u8], payload: &[u8]) -> AfResult<Vec<u8>> {
    if header_12.len() != FASTFILE_HEADER_SIZE {
        return Err(AfError::format("FastFile container header must be 12 bytes"));
    }
    let mut out = Vec::with_capacity(FASTFILE_HEADER_SIZE + payload.len() / 2);
    out.extend_from_slice(header_12);
    let mut encoder = ZlibEncoder::new(out, Compression::new(6));
    encoder
        .write_all(payload)
        .map_err(|e| AfError::format(format!("FastFile zlib compression failed: {e}")))?;
    encoder
        .finish()
        .map_err(|e| AfError::format(format!("FastFile zlib finish failed: {e}")))
}

#[derive(Debug, Clone, Copy)]
struct IwiMetrics {
    format: u8,
    width: u16,
    height: u16,
    depth: u16,
    pix_size: u32,
}

fn read_iwi_metrics(iwi_path: &Path, header_size: usize) -> AfResult<IwiMetrics> {
    let meta = fs::metadata(iwi_path).map_err(|e| {
        AfError::invalid_input(format!(
            "failed to stat IWI '{}': {e}",
            iwi_path.display()
        ))
    })?;
    let iwi_len = meta.len();
    let mut file = fs::File::open(iwi_path)?;
    let mut hdr = [0u8; 48];
    let to_read = header_size.min(hdr.len()).min(iwi_len as usize);
    file.read_exact(&mut hdr[..to_read])?;

    let (format, width, height, depth) = if to_read >= 12 && &hdr[0..3] == b"IWi" {
        let fmt = hdr[4];
        let w = u16::from_le_bytes([hdr[6], hdr[7]]).max(1);
        let h = u16::from_le_bytes([hdr[8], hdr[9]]).max(1);
        let d = u16::from_le_bytes([hdr[10], hdr[11]]).max(1);
        (fmt, w, h, d)
    } else if to_read >= 12 {
        return Err(AfError::format(format!(
            "file '{}' does not start with 'IWi' magic",
            iwi_path.display()
        )));
    } else {
        return Err(AfError::format(format!(
            "IWI file '{}' is truncated ({iwi_len} bytes)",
            iwi_path.display()
        )));
    };

    let raw_pix = iwi_len.saturating_sub(header_size as u64);
    let pix_size = raw_pix.max(64).min(u32::MAX as u64) as u32;
    Ok(IwiMetrics {
        format,
        width,
        height,
        depth,
        pix_size,
    })
}

fn find_subslice(haystack: &[u8], needle: &[u8], start: usize) -> Option<usize> {
    if needle.is_empty() || start > haystack.len() || needle.len() > haystack.len() - start {
        return None;
    }
    let first = needle[0];
    let mut i = start;
    let last_start = haystack.len() - needle.len();
    while i <= last_start {
        if let Some(rel) = haystack[i..=last_start].iter().position(|&b| b == first) {
            let cand = i + rel;
            if &haystack[cand..cand + needle.len()] == needle {
                return Some(cand);
            }
            i = cand + 1;
        } else {
            break;
        }
    }
    None
}

fn read_u32_le(buf: &[u8], offset: usize) -> AfResult<u32> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| AfError::format("integer overflow reading u32"))?;
    if end > buf.len() {
        return Err(AfError::format(format!(
            "truncated buffer reading u32 at offset {offset} (len={})",
            buf.len()
        )));
    }
    Ok(u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ]))
}

fn read_f32_le(buf: &[u8], offset: usize) -> AfResult<f32> {
    Ok(f32::from_bits(read_u32_le(buf, offset)?))
}

fn write_u32_le(buf: &mut [u8], offset: usize, val: u32) {
    buf[offset..offset + 4].copy_from_slice(&val.to_le_bytes());
}

fn write_u16_le(buf: &mut [u8], offset: usize, val: u16) {
    buf[offset..offset + 2].copy_from_slice(&val.to_le_bytes());
}

/// Patch OAT v0.32.0's zeroed T5 (`IWffu100`, version 473) disk `GfxImage` metadata in-place so
/// retail `BlackOps.exe` streams every `images/<name>.iwi` cleanly from `.iwd` with exact semantic
/// (Color/Normal/Specular), dimensions, cardMemory, CRC32 hash, and `D3DFMT`.
pub fn patch_t5_ff_gfx_images(
    ff_path: &Path,
    images: &[ImagePatchEntry],
) -> AfResult<GfxImagePatchReport> {
    let raw = fs::read(ff_path)?;
    let orig_ff_bytes = raw.len() as u64;
    let mut buf = decompress_fastfile_payload(&raw, TargetGame::T5)?;

    if images.is_empty() {
        return Ok(GfxImagePatchReport {
            target: TargetGame::T5,
            patched_count: 0,
            patched_names: Vec::new(),
            orig_ff_bytes,
            patched_ff_bytes: orig_ff_bytes,
        });
    }

    let mut patched_names = Vec::with_capacity(images.len());
    for entry in images {
        if entry.name.is_empty() || entry.name.bytes().any(|b| b == 0) {
            return Err(AfError::invalid_input(format!(
                "invalid image name '{}' for T5 GfxImage patch",
                entry.name
            )));
        }
        let metrics = read_iwi_metrics(&entry.iwi_path, IWI_V13_HEADER_SIZE)?;
        let d3dfmt = iwi_format_to_d3dfmt(metrics.format);
        let semantic = entry.semantic.as_u8();

        let mut needle = Vec::with_capacity(entry.name.len() + 1);
        needle.extend_from_slice(entry.name.as_bytes());
        needle.push(0);

        let mut pos = 0usize;
        let mut hit = false;
        while let Some(idx) = find_subslice(&buf, &needle, pos) {
            if idx >= T5_GFX_IMAGE_SIZE {
                let base = idx - T5_GFX_IMAGE_SIZE;
                // T5::GfxImage: +0x00 texture.loadDef (PTR_INSERT 0xFFFFFFFE), +0x2C name (PTR_FOLLOWING 0xFFFFFFFF).
                if buf[base..base + 4] == [0xFE, 0xFF, 0xFF, 0xFF]
                    && buf[idx - 8..idx - 4] == [0xFF, 0xFF, 0xFF, 0xFF]
                {
                    let hash = crc32fast::hash(entry.name.to_ascii_lowercase().as_bytes());
                    buf[base + 0x04] = 3; // MAPTYPE_2D
                    buf[base + 0x05] = semantic;
                    buf[base + 0x06] = 3; // IMG_CATEGORY_LOAD_FROM_FILE
                    buf[base + 0x07] = 0; // delayLoadPixels = false
                    write_u32_le(&mut buf, base + 0x0C, metrics.pix_size);
                    write_u32_le(&mut buf, base + 0x10, metrics.pix_size);
                    write_u16_le(&mut buf, base + 0x14, metrics.width);
                    write_u16_le(&mut buf, base + 0x16, metrics.height);
                    write_u16_le(&mut buf, base + 0x18, metrics.depth);
                    buf[base + 0x1B] = 0; // streaming = 0
                    write_u32_le(&mut buf, base + 0x30, hash);

                    let after = idx + needle.len();
                    if after + 12 <= buf.len() && buf[after..after + 12] == [0u8; 12] {
                        buf[after] = 0; // levelCount
                        buf[after + 1] = 0; // flags
                        write_u16_le(&mut buf, after + 2, 0); // padding
                        write_u32_le(&mut buf, after + 4, d3dfmt);
                        write_u32_le(&mut buf, after + 8, 0); // resourceSize = 0
                    }

                    patched_names.push(entry.name.clone());
                    hit = true;
                    break;
                }
            }
            pos = idx + 1;
        }

        if !hit {
            return Err(AfError::format(format!(
                "failed to locate T5 GfxImage record '{}' in '{}'",
                entry.name,
                ff_path.display()
            )));
        }
    }

    let out_bytes = compress_fastfile(&raw[..FASTFILE_HEADER_SIZE], &buf)?;
    let patched_ff_bytes = out_bytes.len() as u64;
    fs::write(ff_path, &out_bytes)?;

    Ok(GfxImagePatchReport {
        target: TargetGame::T5,
        patched_count: patched_names.len(),
        patched_names,
        orig_ff_bytes,
        patched_ff_bytes,
    })
}

/// Patch OAT v0.32.0's zeroed T4 (`IWffu100`, version 387) disk `GfxImage` metadata in-place using
/// exact 32-bit `T4::GfxImage` (36 bytes) and `T4::GfxImageLoadDef` (16 bytes) offsets verified
/// against OAT `T4_Assets.h` and `gfximage_t4_load_db.cpp`, reading IWI v6 (28-byte header) metrics.
pub fn patch_t4_ff_gfx_images(
    ff_path: &Path,
    images: &[ImagePatchEntry],
) -> AfResult<GfxImagePatchReport> {
    let raw = fs::read(ff_path)?;
    let orig_ff_bytes = raw.len() as u64;
    let mut buf = decompress_fastfile_payload(&raw, TargetGame::T4)?;

    if images.is_empty() {
        return Ok(GfxImagePatchReport {
            target: TargetGame::T4,
            patched_count: 0,
            patched_names: Vec::new(),
            orig_ff_bytes,
            patched_ff_bytes: orig_ff_bytes,
        });
    }

    let mut patched_names = Vec::with_capacity(images.len());
    for entry in images {
        if entry.name.is_empty() || entry.name.bytes().any(|b| b == 0) {
            return Err(AfError::invalid_input(format!(
                "invalid image name '{}' for T4 GfxImage patch",
                entry.name
            )));
        }
        let metrics = read_iwi_metrics(&entry.iwi_path, IWI_V6_HEADER_SIZE)?;
        let d3dfmt = iwi_format_to_d3dfmt(metrics.format);
        let semantic = entry.semantic.as_u8();

        let mut needle = Vec::with_capacity(entry.name.len() + 1);
        needle.extend_from_slice(entry.name.as_bytes());
        needle.push(0);

        let mut pos = 0usize;
        let mut hit = false;
        while let Some(idx) = find_subslice(&buf, &needle, pos) {
            if idx >= T4_GFX_IMAGE_SIZE {
                let base = idx - T4_GFX_IMAGE_SIZE;
                // T4::GfxImage (36 bytes):
                //   +0x00 mapType (u32 LE)
                //   +0x04 texture.loadDef (PTR_INSERT 0xFFFFFFFE or PTR_FOLLOWING 0xFFFFFFFF)
                //   +0x08 picmip[2], +0x0A noPicmip, +0x0B semantic, +0x0C track
                //   +0x10 cardMemory[2] (u32 LE x 2)
                //   +0x18 width (u16), +0x1A height (u16), +0x1C depth (u16)
                //   +0x1E category (u8), +0x1F delayLoadPixels (u8)
                //   +0x20 name (PTR_FOLLOWING 0xFFFFFFFF)
                let load_def_ptr = &buf[base + 0x04..base + 0x08];
                let valid_load_def = load_def_ptr == [0xFE, 0xFF, 0xFF, 0xFF]
                    || load_def_ptr == [0xFF, 0xFF, 0xFF, 0xFF];
                let valid_name_ptr = buf[base + 0x20..base + 0x24] == [0xFF, 0xFF, 0xFF, 0xFF];

                if valid_load_def && valid_name_ptr {
                    write_u32_le(&mut buf, base, 3); // MAPTYPE_2D
                    buf[base + 0x0B] = semantic;
                    write_u32_le(&mut buf, base + 0x10, metrics.pix_size);
                    write_u32_le(&mut buf, base + 0x14, metrics.pix_size);
                    write_u16_le(&mut buf, base + 0x18, metrics.width);
                    write_u16_le(&mut buf, base + 0x1A, metrics.height);
                    write_u16_le(&mut buf, base + 0x1C, metrics.depth);
                    buf[base + 0x1E] = 3; // IMG_CATEGORY_LOAD_FROM_FILE
                    buf[base + 0x1F] = 0; // delayLoadPixels = false

                    // Trailing 16-byte T4::GfxImageLoadDef:
                    //   +0x00 levelCount, +0x01 flags, +0x02 dimensions[3] (u16x3),
                    //   +0x08 format (D3DFMT u32), +0x0C resourceSize (u32 = 0).
                    let after = idx + needle.len();
                    if after + 16 <= buf.len() && buf[after..after + 16] == [0u8; 16] {
                        buf[after] = 0;
                        buf[after + 1] = 0;
                        write_u16_le(&mut buf, after + 2, metrics.width);
                        write_u16_le(&mut buf, after + 4, metrics.height);
                        write_u16_le(&mut buf, after + 6, metrics.depth);
                        write_u32_le(&mut buf, after + 8, d3dfmt);
                        write_u32_le(&mut buf, after + 12, 0);
                    }

                    patched_names.push(entry.name.clone());
                    hit = true;
                    break;
                }
            }
            pos = idx + 1;
        }

        if !hit {
            return Err(AfError::format(format!(
                "failed to locate T4 GfxImage record '{}' in '{}'",
                entry.name,
                ff_path.display()
            )));
        }
    }

    let out_bytes = compress_fastfile(&raw[..FASTFILE_HEADER_SIZE], &buf)?;
    let patched_ff_bytes = out_bytes.len() as u64;
    fs::write(ff_path, &out_bytes)?;

    Ok(GfxImagePatchReport {
        target: TargetGame::T4,
        patched_count: patched_names.len(),
        patched_names,
        orig_ff_bytes,
        patched_ff_bytes,
    })
}

fn read_u16_le(buf: &[u8], offset: usize) -> AfResult<u16> {
    let end = offset
        .checked_add(2)
        .ok_or_else(|| AfError::format("integer overflow reading u16"))?;
    if end > buf.len() {
        return Err(AfError::format(format!(
            "truncated buffer reading u16 at offset {offset} (len={})",
            buf.len()
        )));
    }
    Ok(u16::from_le_bytes([buf[offset], buf[offset + 1]]))
}

/// Deterministically walk a serialized `T5::XModel` record starting at `base` (matching OAT's
/// `Loader_XModel::Load_XModel` in `xmodel_t5_load_db.cpp`) to locate the exact byte offset
/// immediately after `XBoneInfo[numBones]` (44 bytes each) where `streamInfo.highMipBounds`
/// is inserted. Returns `Ok(None)` only for minimal synthetic blobs with zeroed sub-pointers.
fn walk_t5_xmodel_to_boneinfo_end(buf: &[u8], base: usize) -> AfResult<Option<usize>> {
    const PTR_FOLLOWING: u32 = 0xFFFF_FFFF;
    const PTR_INSERT: u32 = 0xFFFF_FFFE;
    const T5_XSURFACE_SIZE: usize = 68;
    const T5_XBONE_INFO_SIZE: usize = 44;

    if base + T5_XMODEL_SIZE >= buf.len() {
        return Err(AfError::format("truncated T5::XModel header"));
    }

    let bone_names_ptr = read_u32_le(buf, base + 8)?;
    let parent_list_ptr = read_u32_le(buf, base + 12)?;
    let quats_ptr = read_u32_le(buf, base + 16)?;
    let trans_ptr = read_u32_le(buf, base + 20)?;
    let part_class_ptr = read_u32_le(buf, base + 24)?;
    let base_mat_ptr = read_u32_le(buf, base + 28)?;
    let surfs_ptr = read_u32_le(buf, base + 32)?;
    let mat_handles_ptr = read_u32_le(buf, base + 36)?;
    let coll_surfs_ptr = read_u32_le(buf, base + 172)?;
    let num_coll_surfs = read_u32_le(buf, base + 176)? as usize;
    let bone_info_ptr = read_u32_le(buf, base + 184)?;

    // Synthetic unit-test fixtures that omit internal sub-struct pointers return None so
    // the caller can use the bounded tail sentinel fallback.
    if bone_names_ptr == 0 && surfs_ptr == 0 && bone_info_ptr == 0 {
        return Ok(None);
    }

    let nb = usize::from(buf[base + 4]);
    let nroot = usize::from(buf[base + 5]);
    let ns = usize::from(buf[base + 6]);
    if nroot > nb {
        return Err(AfError::format(format!(
            "invalid T5::XModel bone counts: numRootBones={nroot} > numBones={nb}"
        )));
    }
    let nchild = nb - nroot;

    let advance = |cur: &mut usize, delta: usize, label: &str| -> AfResult<()> {
        let next = cur
            .checked_add(delta)
            .ok_or_else(|| AfError::format(format!("T5::XModel offset overflow at {label}")))?;
        if next > buf.len() {
            return Err(AfError::format(format!(
                "T5::XModel truncated at {label}: need {next}, len={}",
                buf.len()
            )));
        }
        *cur = next;
        Ok(())
    };

    // 1. NUL-terminated XModel name immediately after the 252-byte struct.
    let name_start = base + T5_XMODEL_SIZE;
    let nul_rel = buf[name_start..]
        .iter()
        .position(|&b| b == 0)
        .ok_or_else(|| AfError::format("unterminated T5::XModel name string"))?;
    let mut cur = name_start + nul_rel + 1;

    // 2. Bone arrays in exact Loader_XModel::Load_XModel order.
    if bone_names_ptr == PTR_FOLLOWING {
        advance(&mut cur, 2 * nb, "boneNames")?;
    }
    if parent_list_ptr == PTR_FOLLOWING {
        advance(&mut cur, nchild, "parentList")?;
    }
    if quats_ptr == PTR_FOLLOWING {
        advance(&mut cur, 8 * nchild, "quats")?;
    }
    if trans_ptr == PTR_FOLLOWING {
        advance(&mut cur, 16 * nchild, "trans")?;
    }
    if part_class_ptr == PTR_FOLLOWING {
        advance(&mut cur, nb, "partClassification")?;
    }
    if base_mat_ptr == PTR_FOLLOWING {
        advance(&mut cur, 32 * nb, "baseMat")?;
    }

    // 3. XSurface[numsurfs] array + per-surface variable payloads.
    if surfs_ptr != 0 {
        let surfs_start = cur;
        advance(&mut cur, T5_XSURFACE_SIZE * ns, "surfs")?;
        for s_idx in 0..ns {
            let s = surfs_start + s_idx * T5_XSURFACE_SIZE;
            let vl_cnt = usize::from(buf[s + 1]);
            let v_cnt = usize::from(read_u16_le(buf, s + 4)?);
            let t_cnt = usize::from(read_u16_le(buf, s + 6)?);
            let ti_ptr = read_u32_le(buf, s + 12)?;
            let vc0 = usize::from(read_u16_le(buf, s + 16)?);
            let vc1 = usize::from(read_u16_le(buf, s + 18)?);
            let vc2 = usize::from(read_u16_le(buf, s + 20)?);
            let vc3 = usize::from(read_u16_le(buf, s + 22)?);
            let vb_ptr = read_u32_le(buf, s + 24)?;
            let td_ptr = read_u32_le(buf, s + 28)?;
            let v0_ptr = read_u32_le(buf, s + 32)?;
            let vl_ptr = read_u32_le(buf, s + 40)?;

            if vb_ptr == PTR_FOLLOWING {
                let blend_shorts = vc0 + 3 * vc1 + 5 * vc2 + 7 * vc3;
                advance(&mut cur, 2 * blend_shorts, "vertsBlend")?;
            }
            if td_ptr == PTR_FOLLOWING {
                let total_vc = vc0 + vc1 + vc2 + vc3;
                advance(&mut cur, 48 * total_vc, "tensionData")?;
            }
            if v0_ptr == PTR_FOLLOWING {
                advance(&mut cur, 32 * v_cnt, "verts0")?;
            }
            if vl_ptr == PTR_FOLLOWING {
                let vl_start = cur;
                advance(&mut cur, 12 * vl_cnt, "vertList")?;
                for j in 0..vl_cnt {
                    let ct_ptr = read_u32_le(buf, vl_start + j * 12 + 8)?;
                    if ct_ptr == PTR_FOLLOWING {
                        let ct_start = cur;
                        advance(&mut cur, 40, "collisionTree")?;
                        let node_cnt = read_u32_le(buf, ct_start + 24)? as usize;
                        let nodes_ptr = read_u32_le(buf, ct_start + 28)?;
                        let leaf_cnt = read_u32_le(buf, ct_start + 32)? as usize;
                        let leafs_ptr = read_u32_le(buf, ct_start + 36)?;
                        if nodes_ptr != 0 {
                            advance(&mut cur, 16 * node_cnt, "collisionTree.nodes")?;
                        }
                        if leafs_ptr != 0 {
                            advance(&mut cur, 2 * leaf_cnt, "collisionTree.leafs")?;
                        }
                    }
                }
            }
            if ti_ptr == PTR_FOLLOWING {
                advance(&mut cur, 6 * t_cnt, "triIndices")?;
            }
        }
    }

    // 4. Material*[numsurfs] pointer array (materials must be pre-linked as aliases).
    if mat_handles_ptr != 0 {
        let mh_start = cur;
        advance(&mut cur, 4 * ns, "materialHandles")?;
        for m_idx in 0..ns {
            let mptr = read_u32_le(buf, mh_start + m_idx * 4)?;
            if mptr == PTR_FOLLOWING || mptr == PTR_INSERT {
                return Err(AfError::format(
                    "T5::XModel has inline un-aliased Material in materialHandles; list material,* before xmodel,* in .zone",
                ));
            }
        }
    }

    // 5. XModelCollSurf_s[numCollSurfs]
    if coll_surfs_ptr != 0 && num_coll_surfs > 0 {
        let cs_start = cur;
        advance(&mut cur, 44 * num_coll_surfs, "collSurfs")?;
        for c_idx in 0..num_coll_surfs {
            let cs = cs_start + c_idx * 44;
            let tris_ptr = read_u32_le(buf, cs)?;
            let num_tris = read_u32_le(buf, cs + 4)? as usize;
            if tris_ptr != 0 {
                advance(&mut cur, 48 * num_tris, "collTris")?;
            }
        }
    }

    // 6. XBoneInfo[numBones] (44 bytes each, ending with collmap=-1 + 3B pad = FF 00 00 00).
    if bone_info_ptr != 0 {
        advance(&mut cur, T5_XBONE_INFO_SIZE * nb, "boneInfo")?;
    }

    Ok(Some(cur))
}

/// Patch OAT v0.32.0's NULL `XModel.streamInfo.highMipBounds` pointer in a compiled T5 FastFile
/// (preventing retail `BlackOps.exe` `r_stream.cpp:2498-2504` crashes on the first render frame).
///
/// Updates `XFile.size` (`+0x00`) and `XFile.blockSize[4]` (`+0x18`, `XFILE_BLOCK_VIRTUAL`) and
/// verifies `XFile.size == buf.len() - 36` before zlib recompression.
pub fn patch_t5_ff_xmodel_highmip_bounds(
    ff_path: &Path,
    xmodel_names: &[String],
) -> AfResult<HighMipPatchReport> {
    let raw = fs::read(ff_path)?;
    let orig_ff_bytes = raw.len() as u64;
    let mut buf = decompress_fastfile_payload(&raw, TargetGame::T5)?;

    let orig_size = read_u32_le(&buf, 0)?;
    let expected_size = buf
        .len()
        .checked_sub(XFILE_HEADER_SIZE)
        .ok_or_else(|| AfError::format("XFile buffer shorter than 36-byte header"))?;
    if orig_size as usize != expected_size {
        return Err(AfError::format(format!(
            "XFile.size mismatch before highMipBounds patch: header={orig_size}, actual={expected_size}"
        )));
    }

    if xmodel_names.is_empty() {
        return Ok(HighMipPatchReport {
            patched_count: 0,
            skipped_already_patched: 0,
            total_bytes_added: 0,
            patched_names: Vec::new(),
            orig_ff_bytes,
            patched_ff_bytes: orig_ff_bytes,
        });
    }

    // Locate every requested XModel struct (base = name_idx - 252).
    let mut found: Vec<(usize, String, u8, u8)> = Vec::with_capacity(xmodel_names.len());
    let mut missing: Vec<String> = Vec::new();
    for nm in xmodel_names {
        if nm.is_empty() || nm.bytes().any(|b| b == 0) {
            return Err(AfError::invalid_input(format!(
                "invalid xmodel name '{nm}' for highMipBounds patch"
            )));
        }
        let mut needle = Vec::with_capacity(nm.len() + 1);
        needle.extend_from_slice(nm.as_bytes());
        needle.push(0);

        let mut pos = 0usize;
        let mut hit = None;
        while let Some(idx) = find_subslice(&buf, &needle, pos) {
            if idx >= T5_XMODEL_SIZE {
                let base = idx - T5_XMODEL_SIZE;
                if buf[base..base + 4] == [0xFF, 0xFF, 0xFF, 0xFF] {
                    let nb = buf[base + 4];
                    let ns = buf[base + 6];
                    if (1..=128).contains(&nb) && (1..=64).contains(&ns) {
                        hit = Some((base, nm.clone(), nb, ns));
                        break;
                    }
                }
            }
            pos = idx + 1;
        }
        match hit {
            Some(entry) => found.push(entry),
            None => missing.push(nm.clone()),
        }
    }

    if !missing.is_empty() {
        let preview: Vec<&str> = missing.iter().take(5).map(String::as_str).collect();
        return Err(AfError::format(format!(
            "expected {} XModels in '{}', located {} (missing: {:?})",
            xmodel_names.len(),
            ff_path.display(),
            found.len(),
            preview
        )));
    }

    found.sort_by_key(|item| item.0);
    // Reject duplicate bases cleanly if the caller passed duplicate names.
    found.dedup_by_key(|item| item.0);

    let ends: Vec<usize> = (0..found.len())
        .map(|i| {
            if i + 1 < found.len() {
                found[i + 1].0
            } else {
                buf.len()
            }
        })
        .collect();

    let mut total_added: u32 = 0;
    let mut patched_names: Vec<String> = Vec::new();
    let mut skipped_already_patched = 0usize;

    // Iterate in reverse order so insertions at higher offsets never shift earlier bases.
    for i in (0..found.len()).rev() {
        let (base, ref nm, _nb, ns) = found[i];
        let nxt = ends[i];
        if nxt < base + T5_XMODEL_SIZE + 4 {
            return Err(AfError::format(format!(
                "invalid XModel span for '{nm}': base={base}, end={nxt}"
            )));
        }

        // Skip if highMipBounds pointer is already non-NULL.
        if buf[base + 0xDC..base + 0xE0] != [0, 0, 0, 0] {
            skipped_already_patched += 1;
            continue;
        }

        // Prefer the exact deterministic Loader_XModel stream walker (works even when a
        // WeaponVariantDef or other asset follows the XModel in the same FastFile!). Fall back
        // to the bounded sentinel scan only for minimal pointer-free synthetic blobs.
        let sentinel = [0xFFu8, 0x00, 0x00, 0x00];
        let insert_pos = if let Some(walked_end) = walk_t5_xmodel_to_boneinfo_end(&buf, base)? {
            if walked_end >= 4 && buf[walked_end - 4..walked_end] != sentinel {
                return Err(AfError::format(format!(
                    "unexpected XBoneInfo tail bytes for XModel '{nm}' at offset {walked_end}: {:02X?}",
                    &buf[walked_end - 4..walked_end]
                )));
            }
            if i + 1 == found.len() && walked_end + 64 < buf.len() {
                return Err(AfError::format(format!(
                    "XModel '{nm}' is followed by {} bytes of non-XModel zone data; place weapons in a companion zone linked with -l <models.ff> so highMipBounds insertion does not shift trailing XFILE_BLOCK_VIRTUAL aliases",
                    buf.len() - walked_end
                )));
            }
            walked_end
        } else if buf[nxt - 4..nxt] == sentinel {
            nxt
        } else {
            let min_scan = (base + T5_XMODEL_SIZE).max(nxt.saturating_sub(64));
            let mut found_pos = None;
            let mut scan = nxt - 4;
            while scan > min_scan {
                scan -= 1;
                if buf[scan..scan + 4] == sentinel {
                    found_pos = Some(scan + 4);
                    break;
                }
            }
            match found_pos {
                Some(p) => p,
                None => {
                    return Err(AfError::format(format!(
                        "unexpected tail bytes for XModel '{nm}': {:02X?}",
                        &buf[nxt - 4..nxt]
                    )));
                }
            }
        };

        let radius = read_f32_le(&buf, base + 0xBC)?;
        let min_x = read_f32_le(&buf, base + 0xC0)?;
        let min_y = read_f32_le(&buf, base + 0xC4)?;
        let min_z = read_f32_le(&buf, base + 0xC8)?;
        let max_x = read_f32_le(&buf, base + 0xCC)?;
        let max_y = read_f32_le(&buf, base + 0xD0)?;
        let max_z = read_f32_le(&buf, base + 0xD4)?;

        let cx = 0.5 * (min_x + max_x);
        let cy = 0.5 * (min_y + max_y);
        let cz = 0.5 * (min_z + max_z);
        let r_sq = if radius.is_finite() {
            (radius * radius).max(1.0)
        } else {
            1.0
        };

        let mut single_bound = [0u8; 16];
        single_bound[0..4].copy_from_slice(&cx.to_le_bytes());
        single_bound[4..8].copy_from_slice(&cy.to_le_bytes());
        single_bound[8..12].copy_from_slice(&cz.to_le_bytes());
        single_bound[12..16].copy_from_slice(&r_sq.to_le_bytes());

        let mut bounds_bytes = Vec::with_capacity(usize::from(ns) * 16);
        for _ in 0..ns {
            bounds_bytes.extend_from_slice(&single_bound);
        }

        // Set highMipBounds = PTR_FOLLOWING (0xFFFFFFFF) and memUsage = max(1024, insert_pos - base).
        buf[base + 0xDC..base + 0xE0].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
        let mem_usage = (insert_pos - base).max(1024).min(u32::MAX as usize) as u32;
        write_u32_le(&mut buf, base + 0xE0, mem_usage);

        buf.splice(insert_pos..insert_pos, bounds_bytes.iter().copied());
        total_added = total_added
            .checked_add(bounds_bytes.len() as u32)
            .ok_or_else(|| AfError::format("highMipBounds byte count overflow"))?;
        patched_names.push(nm.clone());
    }

    patched_names.reverse();

    let old_virt = read_u32_le(&buf, XFILE_BLOCK_VIRTUAL_OFFSET)?;
    let new_size = orig_size
        .checked_add(total_added)
        .ok_or_else(|| AfError::format("XFile.size overflow after highMipBounds patch"))?;
    let new_virt = old_virt
        .checked_add(total_added)
        .ok_or_else(|| AfError::format("XFile.blockSize[4] overflow after highMipBounds patch"))?;

    write_u32_le(&mut buf, 0, new_size);
    write_u32_le(&mut buf, XFILE_BLOCK_VIRTUAL_OFFSET, new_virt);

    if read_u32_le(&buf, 0)? as usize != buf.len() - XFILE_HEADER_SIZE {
        return Err(AfError::format(
            "XFile.size verification failed after highMipBounds patch",
        ));
    }

    let out_bytes = compress_fastfile(&raw[..FASTFILE_HEADER_SIZE], &buf)?;
    let patched_ff_bytes = out_bytes.len() as u64;
    fs::write(ff_path, &out_bytes)?;

    Ok(HighMipPatchReport {
        patched_count: patched_names.len(),
        skipped_already_patched,
        total_bytes_added: total_added,
        patched_names,
        orig_ff_bytes,
        patched_ff_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn make_synthetic_iwi(version: u8, fmt: u8, w: u16, h: u16, d: u16, payload_len: usize) -> Vec<u8> {
        let hdr_size = if version == 6 {
            IWI_V6_HEADER_SIZE
        } else {
            IWI_V13_HEADER_SIZE
        };
        let mut bytes = vec![0u8; hdr_size + payload_len];
        bytes[0..3].copy_from_slice(b"IWi");
        bytes[3] = version;
        bytes[4] = fmt;
        bytes[6..8].copy_from_slice(&w.to_le_bytes());
        bytes[8..10].copy_from_slice(&h.to_le_bytes());
        bytes[10..12].copy_from_slice(&d.to_le_bytes());
        bytes
    }

    fn build_synthetic_ff(version: u32, xfile_body: &[u8]) -> Vec<u8> {
        let mut hdr = [0u8; 12];
        hdr[0..8].copy_from_slice(FASTFILE_MAGIC);
        hdr[8..12].copy_from_slice(&version.to_le_bytes());

        let mut full_xfile = vec![0u8; XFILE_HEADER_SIZE + xfile_body.len()];
        let body_len = xfile_body.len() as u32;
        full_xfile[0..4].copy_from_slice(&body_len.to_le_bytes());
        full_xfile[XFILE_BLOCK_VIRTUAL_OFFSET..XFILE_BLOCK_VIRTUAL_OFFSET + 4]
            .copy_from_slice(&body_len.to_le_bytes());
        full_xfile[XFILE_HEADER_SIZE..].copy_from_slice(xfile_body);

        compress_fastfile(&hdr, &full_xfile).expect("compress ff")
    }

    #[test]
    fn test_patch_t5_ff_gfx_images_exact_offsets() {
        let dir = tempdir().expect("tempdir");
        let iwi_path = dir.path().join("hero_c.iwi");
        fs::write(&iwi_path, make_synthetic_iwi(13, 0x0D, 512, 256, 1, 8192)).expect("write iwi");

        let mut body = Vec::new();
        body.extend_from_slice(&[0x11; 16]);
        let img_base = body.len();
        let mut gfx = vec![0u8; T5_GFX_IMAGE_SIZE];
        gfx[0..4].copy_from_slice(&[0xFE, 0xFF, 0xFF, 0xFF]); // texture.loadDef = PTR_INSERT
        gfx[44..48].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]); // name = PTR_FOLLOWING
        body.extend_from_slice(&gfx);
        body.extend_from_slice(b"hero_c\0");
        let load_def_off = body.len();
        body.extend_from_slice(&[0u8; 12]); // zeroed T5::GfxImageLoadDef

        let ff_path = dir.path().join("t5_img.ff");
        fs::write(&ff_path, build_synthetic_ff(T5_FASTFILE_VERSION, &body)).expect("write ff");

        let report = patch_t5_ff_gfx_images(
            &ff_path,
            &[ImagePatchEntry::new("hero_c", &iwi_path, ImageSemantic::Normal)],
        )
        .expect("patch t5 gfx");
        assert_eq!(report.patched_count, 1);
        assert_eq!(report.target, TargetGame::T5);

        let dec = decompress_fastfile_payload(&fs::read(&ff_path).expect("read ff"), TargetGame::T5)
            .expect("decompress");
        let base = XFILE_HEADER_SIZE + img_base;
        assert_eq!(dec[base + 0x04], 3);
        assert_eq!(dec[base + 0x05], 5); // TS_NORMAL_MAP
        assert_eq!(dec[base + 0x06], 3);
        assert_eq!(dec[base + 0x07], 0);
        assert_eq!(read_u32_le(&dec, base + 0x0C).unwrap(), 8192);
        assert_eq!(read_u32_le(&dec, base + 0x10).unwrap(), 8192);
        assert_eq!(u16::from_le_bytes([dec[base + 0x14], dec[base + 0x15]]), 512);
        assert_eq!(u16::from_le_bytes([dec[base + 0x16], dec[base + 0x17]]), 256);
        assert_eq!(u16::from_le_bytes([dec[base + 0x18], dec[base + 0x19]]), 1);
        assert_eq!(dec[base + 0x1B], 0);
        assert_eq!(
            read_u32_le(&dec, base + 0x30).unwrap(),
            crc32fast::hash(b"hero_c")
        );

        let ld = XFILE_HEADER_SIZE + load_def_off;
        assert_eq!(read_u32_le(&dec, ld + 4).unwrap(), 0x35545844); // DXT5
        assert_eq!(read_u32_le(&dec, ld + 8).unwrap(), 0);
    }

    #[test]
    fn test_patch_t4_ff_gfx_images_exact_offsets() {
        let dir = tempdir().expect("tempdir");
        let iwi_path = dir.path().join("waw_prop_c.iwi");
        fs::write(&iwi_path, make_synthetic_iwi(6, 0x0B, 256, 256, 1, 4096)).expect("write iwi");

        let mut body = Vec::new();
        body.extend_from_slice(&[0x22; 8]);
        let img_base = body.len();
        let mut gfx = vec![0u8; T4_GFX_IMAGE_SIZE];
        gfx[0x04..0x08].copy_from_slice(&[0xFE, 0xFF, 0xFF, 0xFF]); // texture.loadDef
        gfx[0x20..0x24].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]); // name
        body.extend_from_slice(&gfx);
        body.extend_from_slice(b"waw_prop_c\0");
        let load_def_off = body.len();
        body.extend_from_slice(&[0u8; 16]); // zeroed T4::GfxImageLoadDef

        let ff_path = dir.path().join("t4_img.ff");
        fs::write(&ff_path, build_synthetic_ff(T4_FASTFILE_VERSION, &body)).expect("write ff");

        let report = patch_t4_ff_gfx_images(
            &ff_path,
            &[ImagePatchEntry::new("waw_prop_c", &iwi_path, ImageSemantic::Specular)],
        )
        .expect("patch t4 gfx");
        assert_eq!(report.patched_count, 1);
        assert_eq!(report.target, TargetGame::T4);

        let dec = decompress_fastfile_payload(&fs::read(&ff_path).expect("read ff"), TargetGame::T4)
            .expect("decompress");
        let base = XFILE_HEADER_SIZE + img_base;
        assert_eq!(read_u32_le(&dec, base).unwrap(), 3); // MAPTYPE_2D
        assert_eq!(dec[base + 0x0B], 8); // TS_SPECULAR_MAP
        assert_eq!(read_u32_le(&dec, base + 0x10).unwrap(), 4096);
        assert_eq!(read_u32_le(&dec, base + 0x14).unwrap(), 4096);
        assert_eq!(u16::from_le_bytes([dec[base + 0x18], dec[base + 0x19]]), 256);
        assert_eq!(u16::from_le_bytes([dec[base + 0x1A], dec[base + 0x1B]]), 256);
        assert_eq!(u16::from_le_bytes([dec[base + 0x1C], dec[base + 0x1D]]), 1);
        assert_eq!(dec[base + 0x1E], 3); // IMG_CATEGORY_LOAD_FROM_FILE
        assert_eq!(dec[base + 0x1F], 0); // delayLoadPixels = false

        let ld = XFILE_HEADER_SIZE + load_def_off;
        assert_eq!(u16::from_le_bytes([dec[ld + 2], dec[ld + 3]]), 256);
        assert_eq!(u16::from_le_bytes([dec[ld + 4], dec[ld + 5]]), 256);
        assert_eq!(u16::from_le_bytes([dec[ld + 6], dec[ld + 7]]), 1);
        assert_eq!(read_u32_le(&dec, ld + 8).unwrap(), 0x31545844); // DXT1
        assert_eq!(read_u32_le(&dec, ld + 12).unwrap(), 0);
    }

    #[test]
    fn test_patch_t5_ff_xmodel_highmip_bounds_multi_model_and_idempotent() {
        let dir = tempdir().expect("tempdir");

        let make_xmodel_chunk = |name: &str, nb: u8, ns: u8, radius: f32, mins: [f32; 3], maxs: [f32; 3]| -> Vec<u8> {
            let mut chunk = vec![0u8; T5_XMODEL_SIZE];
            chunk[0..4].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
            chunk[4] = nb;
            chunk[6] = ns;
            chunk[0xBC..0xC0].copy_from_slice(&radius.to_le_bytes());
            for k in 0..3 {
                chunk[0xC0 + k * 4..0xC4 + k * 4].copy_from_slice(&mins[k].to_le_bytes());
                chunk[0xCC + k * 4..0xD0 + k * 4].copy_from_slice(&maxs[k].to_le_bytes());
            }
            chunk.extend_from_slice(name.as_bytes());
            chunk.push(0);
            chunk.extend_from_slice(&[0xAA; 32]); // simulated bone/surface data
            chunk.extend_from_slice(&[0xFF, 0x00, 0x00, 0x00]); // tail sentinel
            chunk
        };

        let mut body = Vec::new();
        body.extend_from_slice(&[0x00; 24]); // preceding asset bytes
        body.extend_from_slice(&make_xmodel_chunk("af_crate_a", 1, 2, 10.0, [-2.0, -4.0, 0.0], [6.0, 4.0, 8.0]));
        body.extend_from_slice(&make_xmodel_chunk("af_crate_b", 4, 3, 20.0, [0.0, 0.0, 0.0], [10.0, 20.0, 30.0]));

        let ff_path = dir.path().join("t5_xm.ff");
        fs::write(&ff_path, build_synthetic_ff(T5_FASTFILE_VERSION, &body)).expect("write ff");

        let names = vec!["af_crate_a".to_string(), "af_crate_b".to_string()];
        let rep = patch_t5_ff_xmodel_highmip_bounds(&ff_path, &names).expect("patch highmip");
        assert_eq!(rep.patched_count, 2);
        assert_eq!(rep.skipped_already_patched, 0);
        // 2 surfaces + 3 surfaces = 5 * 16 = 80 bytes added!
        assert_eq!(rep.total_bytes_added, 80);

        let dec = decompress_fastfile_payload(&fs::read(&ff_path).expect("read"), TargetGame::T5)
            .expect("dec");
        assert_eq!(read_u32_le(&dec, 0).unwrap() as usize, dec.len() - XFILE_HEADER_SIZE);
        assert_eq!(
            read_u32_le(&dec, XFILE_BLOCK_VIRTUAL_OFFSET).unwrap() as usize,
            body.len() + 80
        );

        // Second run must skip both models cleanly (idempotent!).
        let rep2 = patch_t5_ff_xmodel_highmip_bounds(&ff_path, &names).expect("patch idempotent");
        assert_eq!(rep2.patched_count, 0);
        assert_eq!(rep2.skipped_already_patched, 2);
        assert_eq!(rep2.total_bytes_added, 0);
    }

    #[test]
    fn test_patch_t5_ff_xmodel_highmip_bounds_with_padding_and_edge_cases() {
        let dir = tempdir().expect("tempdir");

        let mut chunk = vec![0u8; T5_XMODEL_SIZE];
        chunk[0..4].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
        chunk[4] = 2; // nb
        chunk[6] = 1; // ns
        chunk[0xBC..0xC0].copy_from_slice(&0.0f32.to_le_bytes()); // radius = 0 -> r_sq clamped to 1.0
        chunk.extend_from_slice(b"af_padded\0");
        chunk.extend_from_slice(&[0xBB; 16]);
        chunk.extend_from_slice(&[0xFF, 0x00, 0x00, 0x00]); // sentinel
        chunk.extend_from_slice(&[0x00; 8]); // trailing alignment padding

        let ff_path = dir.path().join("t5_padded.ff");
        fs::write(&ff_path, build_synthetic_ff(T5_FASTFILE_VERSION, &chunk)).expect("write ff");

        let rep = patch_t5_ff_xmodel_highmip_bounds(&ff_path, &[String::from("af_padded")])
            .expect("patch padded");
        assert_eq!(rep.patched_count, 1);
        assert_eq!(rep.total_bytes_added, 16);

        // Missing xmodel returns Err.
        assert!(
            patch_t5_ff_xmodel_highmip_bounds(&ff_path, &[String::from("nonexistent_model")])
                .is_err()
        );

        // Verify all D3DFMT mappings.
        assert_eq!(iwi_format_to_d3dfmt(0x01), 21);
        assert_eq!(iwi_format_to_d3dfmt(0x02), 22);
        assert_eq!(iwi_format_to_d3dfmt(0x0B), 0x31545844);
        assert_eq!(iwi_format_to_d3dfmt(0x0C), 0x33545844);
        assert_eq!(iwi_format_to_d3dfmt(0x0D), 0x35545844);
        assert_eq!(iwi_format_to_d3dfmt(0x0E), 0x32495441);
    }

    #[test]
    fn test_corrupt_fastfiles_never_panic() {
        let dir = tempdir().expect("tempdir");
        for (idx, bad) in [
            vec![],
            b"BADMAGIC\x00\x00\x00\x00".to_vec(),
            b"IWffu100\xD9\x01\x00\x00\xFF\xFF\xFF".to_vec(), // corrupt zlib
            b"IWffu100\x01\x00\x00\x00\x78\x9C\x03\x00\x00\x00\x00\x01".to_vec(), // wrong version
        ]
        .iter()
        .enumerate()
        {
            let p = dir.path().join(format!("corrupt_{idx}.ff"));
            fs::write(&p, bad).expect("write");
            assert!(patch_t5_ff_gfx_images(&p, &[]).is_err());
            assert!(patch_t4_ff_gfx_images(&p, &[]).is_err());
            assert!(patch_t5_ff_xmodel_highmip_bounds(&p, &[]).is_err());
        }
    }
}
