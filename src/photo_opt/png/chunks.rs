//! Strict PNG container parsing and validation (W3C PNG 3rd edition).
use crate::photo_opt::OptError;

pub(crate) const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

const fn crc_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 { c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 }; k += 1; }
        t[n] = c;
        n += 1;
    }
    t
}
static CRC: [u32; 256] = crc_table();
pub(crate) fn crc32(parts: &[&[u8]]) -> u32 {
    let mut c = 0xffff_ffffu32;
    for p in parts { for &b in *p { c = CRC[((c ^ u32::from(b)) & 0xff) as usize] ^ (c >> 8); } }
    c ^ 0xffff_ffff
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Header { pub width: u32, pub height: u32, pub bit_depth: u8, pub color_type: u8, pub interlace: u8 }
impl Header {
    pub fn channels(&self) -> u32 { match self.color_type { 0 | 3 => 1, 2 => 3, 4 => 2, _ => 4 } }
    pub fn bits_per_pixel(&self) -> u32 { self.channels() * u32::from(self.bit_depth) }
    /// Filter byte distance.
    pub fn bpp(&self) -> usize { (self.bits_per_pixel() as usize).div_ceil(8).max(1) }
    pub fn stride(&self) -> Option<usize> {
        let bits = u64::from(self.width).checked_mul(u64::from(self.bits_per_pixel()))?;
        usize::try_from(bits.div_ceil(8)).ok()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Chunk { pub kind: [u8; 4], pub start: usize, pub data: (usize, usize), pub end: usize }
impl Chunk {
    pub fn name(&self) -> String { String::from_utf8_lossy(&self.kind).into_owned() }
}

pub(crate) struct Parsed { pub header: Header, pub chunks: Vec<Chunk>, pub first_idat: usize, pub last_idat: usize }

/// Ancillary chunks whose semantics are defined by the PNG specification and
/// do not depend on the compressed IDAT byte layout. Everything here is
/// copied byte-for-byte by the exact optimizer.
const KNOWN_ANCILLARY: &[&[u8; 4]] = &[
    b"tRNS", b"gAMA", b"cHRM", b"sRGB", b"iCCP", b"cICP", b"mDCV", b"cLLI", b"sBIT",
    b"tEXt", b"zTXt", b"iTXt", b"bKGD", b"hIST", b"pHYs", b"sPLT", b"eXIf", b"tIME",
    b"oFFs", b"pCAL", b"sCAL", b"sTER", b"gIFg", b"gIFx",
];

fn bad(msg: impl Into<String>) -> OptError { OptError::Corrupt(format!("PNG: {}", msg.into())) }
fn unsupported(msg: impl Into<String>) -> OptError { OptError::Unsupported(msg.into()) }

pub(crate) fn parse(bytes: &[u8]) -> Result<Parsed, OptError> {
    if bytes.get(..8) != Some(&SIGNATURE[..]) { return Err(bad("missing signature")); }
    let mut chunks = Vec::new();
    let mut p = 8usize;
    let mut header: Option<Header> = None;
    let (mut first_idat, mut last_idat) = (None::<usize>, None::<usize>);
    let mut palette_len = 0usize;
    let mut seen_iend = false;
    while p < bytes.len() {
        if seen_iend { return Err(unsupported("data after the IEND chunk")); }
        if chunks.len() >= 1_000_000 { return Err(unsupported("more than one million PNG chunks")); }
        let head = bytes.get(p..p + 8).ok_or_else(|| bad("truncated chunk header"))?;
        let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
        if len > 0x7fff_ffff { return Err(bad("chunk length above 2^31-1")); }
        let kind: [u8; 4] = [head[4], head[5], head[6], head[7]];
        if !kind.iter().all(u8::is_ascii_alphabetic) { return Err(bad("invalid chunk type")); }
        let data_start = p + 8;
        let data_end = data_start.checked_add(len as usize).ok_or_else(|| bad("chunk length overflow"))?;
        let end = data_end.checked_add(4).ok_or_else(|| bad("chunk length overflow"))?;
        let crc_bytes = bytes.get(data_end..end).ok_or_else(|| bad(format!("truncated {} chunk", String::from_utf8_lossy(&kind))))?;
        let crc = u32::from_be_bytes([crc_bytes[0], crc_bytes[1], crc_bytes[2], crc_bytes[3]]);
        let data = &bytes[data_start..data_end];
        if crc32(&[&kind, data]) != crc { return Err(bad(format!("{} chunk CRC mismatch", String::from_utf8_lossy(&kind)))); }
        let idx = chunks.len();
        let chunk = Chunk { kind, start: p, data: (data_start, data_end), end };
        match &kind {
            b"IHDR" => {
                if idx != 0 || len != 13 { return Err(bad("IHDR must be the first chunk and 13 bytes")); }
                let w = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                let h = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
                let (depth, color, comp, filt, inter) = (data[8], data[9], data[10], data[11], data[12]);
                if w == 0 || h == 0 || w > 0x7fff_ffff || h > 0x7fff_ffff { return Err(bad("invalid dimensions")); }
                let legal = match color { 0 => matches!(depth, 1 | 2 | 4 | 8 | 16), 3 => matches!(depth, 1 | 2 | 4 | 8), 2 | 4 | 6 => matches!(depth, 8 | 16), _ => false };
                if !legal { return Err(bad("illegal color type / bit depth")); }
                if comp != 0 || filt != 0 || inter > 1 { return Err(bad("invalid compression, filter or interlace method")); }
                header = Some(Header { width: w, height: h, bit_depth: depth, color_type: color, interlace: inter });
            }
            _ if idx == 0 => return Err(bad("IHDR must be the first chunk")),
            b"PLTE" => {
                let hd = header.as_ref().ok_or_else(|| bad("PLTE before IHDR"))?;
                if palette_len != 0 { return Err(bad("multiple PLTE chunks")); }
                if first_idat.is_some() { return Err(bad("PLTE after IDAT")); }
                if matches!(hd.color_type, 0 | 4) { return Err(bad("PLTE in a grayscale image")); }
                if len == 0 || len % 3 != 0 || len / 3 > 256 { return Err(bad("invalid palette length")); }
                if hd.color_type == 3 && (len / 3) as u64 > 1u64 << hd.bit_depth { return Err(bad("palette larger than bit depth allows")); }
                palette_len = (len / 3) as usize;
            }
            b"IDAT" => {
                if let Some(last) = last_idat { if last + 1 != idx { return Err(bad("IDAT chunks are not consecutive")); } }
                first_idat.get_or_insert(idx);
                last_idat = Some(idx);
            }
            b"IEND" => {
                if len != 0 { return Err(bad("IEND has data")); }
                seen_iend = true;
            }
            b"acTL" | b"fcTL" | b"fdAT" => return Err(unsupported("animated PNG (APNG)")),
            b"dSIG" => return Err(unsupported("digitally signed PNG (dSIG)")),
            k if k[0].is_ascii_uppercase() => return Err(unsupported(format!("unknown critical PNG chunk {}", String::from_utf8_lossy(k)))),
            k => {
                if KNOWN_ANCILLARY.iter().any(|x| *x == k) {
                    if k == b"tRNS" {
                        let hd = header.as_ref().ok_or_else(|| bad("tRNS before IHDR"))?;
                        let ok = match hd.color_type { 0 => len == 2, 2 => len == 6, 3 => palette_len > 0 && (len as usize) <= palette_len, _ => false };
                        if !ok || first_idat.is_some() { return Err(bad("invalid tRNS chunk")); }
                    }
                } else if k[3].is_ascii_uppercase() {
                    return Err(unsupported(format!("unknown unsafe-to-copy chunk {}", String::from_utf8_lossy(k))));
                }
            }
        }
        chunks.push(chunk);
        p = end;
    }
    if !seen_iend { return Err(bad("missing IEND")); }
    let header = header.ok_or_else(|| bad("missing IHDR"))?;
    let (Some(first_idat), Some(last_idat)) = (first_idat, last_idat) else { return Err(bad("missing IDAT")) };
    if header.color_type == 3 && palette_len == 0 { return Err(bad("indexed PNG without PLTE")); }
    Ok(Parsed { header, chunks, first_idat, last_idat })
}

pub(crate) fn write_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(&[kind, data]).to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crc_known_vector() {
        assert_eq!(crc32(&[b"123456789"]), 0xCBF4_3926);
        assert_eq!(crc32(&[b"IEND"]), 0xAE42_6082);
    }
}
