//! JPEG gain-map discovery and ISO 21496-1 base-direction parsing.
//! No codec, network, or platform-dependent decoder is used here.
//! ISO's primary APP2 can be version-only; full parameters are carried in
//! the auxiliary JPEG. See docs in the accompanying update README.

const ISO: &[u8] = b"urn:iso:std:iso:ts:21496:-1\0";
const MAX_AUX_IMAGES: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Direction {
    Sdr,
    Hdr,
}

#[derive(Default, Debug)]
pub(crate) struct JpegAux {
    pub gain_map: bool,
    pub multi_picture: bool,
    pub iso_gain_map: bool,
    pub iso_direction: Option<Direction>,
    pub xmp_direction: Option<Direction>,
}
impl JpegAux {
    pub fn direction(&self) -> Option<Direction> {
        self.iso_direction.or(self.xmp_direction)
    }
}

fn u32be(b: &[u8], p: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        b.get(p..p.checked_add(4)?)?.try_into().ok()?,
    ))
}

// Both rational encodings are supported. Header-only APP2 (4 bytes) has
// no direction. Compare fractions exactly with u64 to avoid float rounding.
fn iso_direction(b: &[u8]) -> Option<Direction> {
    if b.get(..2)? != [0, 0] {
        return None;
    }
    let flags = *b.get(4)?;
    let channels = if flags & 0x80 != 0 { 3 } else { 1 };
    let (bn, bd, an, ad) = if flags & 8 != 0 {
        let denom = u32be(b, 5)?;
        if b.len() < 17 + channels * 20 {
            return None;
        }
        (u32be(b, 9)?, denom, u32be(b, 13)?, denom)
    } else {
        if b.len() < 21 + channels * 40 {
            return None;
        }
        (u32be(b, 5)?, u32be(b, 9)?, u32be(b, 13)?, u32be(b, 17)?)
    };
    if bd == 0 || ad == 0 {
        return None;
    }
    let base = u64::from(bn) * u64::from(ad);
    let alternate = u64::from(an) * u64::from(bd);
    // Equal headroom provides no evidence of a reverse/HDR base. The explicit
    // backward direction bit (newer binary form) is considered on ties.
    if base > alternate || (base == alternate && flags & 4 != 0) {
        Some(Direction::Hdr)
    } else {
        Some(Direction::Sdr)
    }
}

fn has(b: &[u8], needle: &[u8]) -> bool {
    b.windows(needle.len()).any(|v| v == needle)
}
pub(crate) fn gain_map_metadata(b: &[u8]) -> bool {
    has(b, b"http://ns.adobe.com/hdr-gain-map/1.0/")
        || has(b, b"urn:com:apple:photo:2020:aux:hdrgainmap")
        || has(b, b"HDRGainMap")
        || has(b, b"Item:Semantic=\"GainMap\"")
        || has(b, b"urn:iso:std:iso:ts:21496:-1")
}

fn xmp_direction(b: &[u8]) -> Option<Direction> {
    let tag = b"BaseRenditionIsHDR";
    for (p, _) in b.windows(tag.len()).enumerate().filter(|(_, v)| *v == tag) {
        let remainder = b.get(p + tag.len()..)?;
        let remainder = trim_ascii(remainder);
        let value = match remainder.first()? {
            b'=' => {
                let r = trim_ascii(&remainder[1..]);
                let q = *r.first()?;
                if q != b'\'' && q != b'"' {
                    continue;
                }
                let r = &r[1..];
                let end = r.iter().position(|&x| x == q)?;
                trim_ascii(&r[..end])
            }
            b'>' => {
                let r = &remainder[1..];
                let end = r.iter().position(|&x| x == b'<')?;
                trim_ascii(&r[..end])
            }
            _ => continue,
        };
        if value.eq_ignore_ascii_case(b"true") || value == b"1" {
            return Some(Direction::Hdr);
        }
        if value.eq_ignore_ascii_case(b"false") || value == b"0" {
            return Some(Direction::Sdr);
        }
    }
    None
}
fn trim_ascii(mut b: &[u8]) -> &[u8] {
    while b.first().is_some_and(u8::is_ascii_whitespace) {
        b = &b[1..];
    }
    while b.last().is_some_and(u8::is_ascii_whitespace) {
        b = &b[..b.len() - 1];
    }
    b
}

// Walk real JPEG marker boundaries. No search for ISO strings inside EXIF,
// compressed scan data, embedded thumbnails or arbitrary bytes.
fn walk_jpeg(
    bytes: &[u8],
    start: usize,
    full: bool,
    mut visit: impl FnMut(u8, usize, &[u8]),
) -> Option<usize> {
    if bytes.get(start..start.checked_add(2)?)? != [0xff, 0xd8] {
        return None;
    }
    let mut p = start + 2;
    let mut scan = false;
    while p < bytes.len() {
        // Entropy-coded data, and stray bytes between segments (which decoders
        // such as libjpeg tolerate), are skipped up to the next marker prefix.
        // Stopping there instead would let padding hide the frame header,
        // gain-map or MPF records from inspection.
        while p < bytes.len() && bytes[p] != 0xff {
            p += 1;
        }
        bytes.get(p)?;
        while bytes.get(p) == Some(&0xff) {
            p += 1;
        }
        let marker = *bytes.get(p)?;
        p += 1;
        if scan && (marker == 0x00 || (0xd0..=0xd7).contains(&marker)) {
            continue;
        }
        if marker == 0xd9 {
            return Some(p);
        }
        if marker == 0xda && !full {
            return Some(p);
        }
        if marker == 0x00 || marker == 0xd8 {
            return None;
        }
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        let n = u16::from_be_bytes(bytes.get(p..p.checked_add(2)?)?.try_into().ok()?) as usize;
        if n < 2 {
            return None;
        }
        let end = p.checked_add(n)?;
        let payload = bytes.get(p + 2..end)?;
        visit(marker, p + 2, payload);
        p = end;
        scan = marker == 0xda;
    }
    None
}

/// Component count from the first frame header (3 = YCbCr/RGB, 4 = CMYK/YCCK).
pub(crate) fn jpeg_components(bytes: &[u8]) -> Option<u8> {
    let mut components = None;
    walk_jpeg(bytes, 0, false, |marker, _, payload| {
        let sof = (0xc0..=0xcf).contains(&marker) && !matches!(marker, 0xc4 | 0xc8 | 0xcc);
        if sof && components.is_none() {
            components = payload.get(5).copied();
        }
    });
    components
}

// MPF uses a TIFF index: auxiliary offsets are relative to the TIFF header
// immediately after the MPF identifier. Validate sizes and offsets before use.
fn mpf_offsets(tiff: &[u8], origin: usize, bytes: &[u8]) -> Option<Vec<usize>> {
    let file_len = bytes.len();
    let le = match tiff.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let get16 = |p: usize| -> Option<u16> {
        let a = tiff.get(p..p.checked_add(2)?)?.try_into().ok()?;
        Some(if le {
            u16::from_le_bytes(a)
        } else {
            u16::from_be_bytes(a)
        })
    };
    let get32 = |p: usize| -> Option<u32> {
        let a = tiff.get(p..p.checked_add(4)?)?.try_into().ok()?;
        Some(if le {
            u32::from_le_bytes(a)
        } else {
            u32::from_be_bytes(a)
        })
    };
    if get16(2)? != 42 {
        return None;
    }
    let ifd = get32(4)? as usize;
    let count = usize::from(get16(ifd)?);
    if count > 256 {
        return None;
    }
    let mut entries = None;
    for i in 0..count {
        let p = ifd.checked_add(2 + 12 * i)?;
        if get16(p)? == 0xb002 {
            let size = get32(p + 4)? as usize;
            let offset = get32(p + 8)? as usize;
            if !size.is_multiple_of(16) || size / 16 > MAX_AUX_IMAGES + 1 {
                return None;
            }
            entries = Some((offset, size / 16));
            break;
        }
    }
    let (offset, count) = entries?;
    let mut result = Vec::new();
    for i in 1..count {
        let p = offset.checked_add(i * 16)?;
        let len = get32(p + 4)? as usize;
        let relative = get32(p + 8)? as usize;
        let start = origin.checked_add(relative)?;
        // Count only entries that point at a real JPEG (SOI followed by a marker).
        if relative != 0
            && len >= 4
            && start.checked_add(len)? <= file_len
            && bytes.get(start..start + 3) == Some(&[0xff, 0xd8, 0xff][..])
            && walk_jpeg(bytes, start, false, |_, _, _| {}).is_some()
        {
            result.push(start);
        }
    }
    Some(result)
}

fn record(aux: &mut JpegAux, marker: u8, payload: &[u8]) {
    if marker == 0xe2 {
        if let Some(bin) = payload.strip_prefix(ISO) {
            aux.gain_map = true;
            aux.iso_gain_map = true;
            if let Some(dir) = iso_direction(bin) {
                // Prefer valid binary parameters over any XMP representation.
                aux.iso_direction = Some(dir);
            }
        }
    } else if marker == 0xe1 && gain_map_metadata(payload) {
        aux.gain_map = true;
        if let Some(dir) = xmp_direction(payload) {
            aux.xmp_direction = Some(dir);
        }
    }
}

pub(crate) fn jpeg_aux(bytes: &[u8]) -> JpegAux {
    let mut aux = JpegAux::default();
    let mut offsets = Vec::new();
    let mut has_mpf = false;
    let _ = walk_jpeg(bytes, 0, false, |marker, pos, payload| {
        if marker == 0xe2 {
            if let Some(tiff) = payload.strip_prefix(b"MPF\0") {
                has_mpf = true;
                if let Some(v) = mpf_offsets(tiff, pos + 4, bytes) {
                    let remaining = MAX_AUX_IMAGES.saturating_sub(offsets.len());
                    offsets.extend(v.into_iter().take(remaining));
                }
            }
        }
        record(&mut aux, marker, payload);
    });
    // Ordinary JPEGs need no entropy scan. For gain maps and multi-picture
    // JPEGs, check the MPF index and the physically appended JPEGs (GContainer).
    if !aux.gain_map && !has_mpf {
        return aux;
    }
    let primary_end = walk_jpeg(bytes, 0, true, |marker, _, payload| {
        record(&mut aux, marker, payload)
    });
    if let Some(first_end) = primary_end {
        let mut end = first_end;
        // Use actual EOI boundaries. Padding between JPEGs is allowed.
        for _ in 0..MAX_AUX_IMAGES {
            let Some(delta) = bytes[end..].windows(2).position(|v| v == [0xff, 0xd8]) else {
                break;
            };
            let start = end + delta;
            let Some(next) = walk_jpeg(bytes, start, true, |_, _, _| {}) else {
                break;
            };
            if !offsets.contains(&start) {
                offsets.push(start);
            }
            end = next;
        }
        offsets.retain(|p| *p >= first_end);
    }
    offsets.sort_unstable();
    offsets.dedup();
    // Many cameras write an MPF index describing only the primary image. Only a
    // secondary image that actually exists makes this a multi-picture file.
    aux.multi_picture = !offsets.is_empty();
    for start in offsets.into_iter().take(MAX_AUX_IMAGES) {
        // Record each secondary image independently; only genuine gain-map
        // metadata can contribute direction. Ignore unrelated MPO images.
        let mut secondary = JpegAux::default();
        let _ = walk_jpeg(bytes, start, false, |marker, _, payload| {
            record(&mut secondary, marker, payload)
        });
        if secondary.gain_map {
            aux.gain_map = true;
            aux.iso_gain_map |= secondary.iso_gain_map;
            if secondary.iso_direction.is_some() {
                aux.iso_direction = secondary.iso_direction;
            }
            if secondary.xmp_direction.is_some() {
                aux.xmp_direction = secondary.xmp_direction;
            }
            if aux.iso_direction.is_some() {
                break;
            }
        }
    }
    aux
}

#[cfg(test)]
mod tests {
    use super::*;
    fn segment(marker: u8, payload: &[u8]) -> Vec<u8> {
        let mut v = vec![255, marker];
        v.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
        v.extend_from_slice(payload);
        v
    }
    fn jpeg(payload: &[u8]) -> Vec<u8> {
        let mut v = vec![255, 216];
        v.extend(segment(226, payload));
        v.extend([255, 217]);
        v
    }
    fn full_iso(reverse: bool, common: bool, rgb: bool) -> Vec<u8> {
        let mut v = ISO.to_vec();
        v.extend([
            0,
            0,
            0,
            0,
            0x40 | if reverse { 4 } else { 0 }
                | if common { 8 } else { 0 }
                | if rgb { 128 } else { 0 },
        ]);
        let (base, alt) = if reverse { (3u32, 0u32) } else { (0, 3) };
        let words = if common {
            vec![1, base, alt]
        } else {
            vec![base, 1, alt, 1]
        };
        for x in words {
            v.extend(x.to_be_bytes());
        }
        for _ in 0..(if rgb { 3 } else { 1 }) {
            for x in [0u32, 3, 1, 0, 0] {
                v.extend(x.to_be_bytes());
                if !common {
                    v.extend(1u32.to_be_bytes());
                }
            }
        }
        v
    }
    #[test]
    fn primary_version_is_not_a_direction() {
        let mut b = ISO.to_vec();
        b.extend([0, 0, 0, 0]);
        let a = jpeg_aux(&jpeg(&b));
        assert!(a.iso_gain_map);
        assert_eq!(a.direction(), None);
    }
    #[test]
    fn all_binary_direction_forms() {
        for common in [false, true] {
            for rgb in [false, true] {
                for reverse in [false, true] {
                    let mut version = ISO.to_vec();
                    version.extend([0, 0, 0, 0]);
                    let mut bytes = jpeg(&version);
                    bytes.extend([0, 0, 0]);
                    bytes.extend(jpeg(&full_iso(reverse, common, rgb)));
                    assert_eq!(
                        jpeg_aux(&bytes).direction(),
                        Some(if reverse {
                            Direction::Hdr
                        } else {
                            Direction::Sdr
                        })
                    );
                }
            }
        }
    }
    #[test]
    fn mpf_index_uses_tiff_relative_offsets() {
        // TIFF header + one MPEntry tag + two 16-byte MP entries.
        let mut index = b"MM\0*\0\0\0\x08".to_vec();
        index.extend(1u16.to_be_bytes()); // one IFD entry
        index.extend(0xb002u16.to_be_bytes());
        index.extend(7u16.to_be_bytes());
        index.extend(32u32.to_be_bytes());
        index.extend(26u32.to_be_bytes());
        index.extend(0u32.to_be_bytes()); // next IFD
        index.extend([0u8; 16]); // primary entry
        index.extend(0u32.to_be_bytes());
        index.extend(80u32.to_be_bytes());
        index.extend(100u32.to_be_bytes());
        index.extend(0u32.to_be_bytes());
        let mut file = vec![0u8; 200];
        // Entry pointing at zero bytes is not an image.
        assert_eq!(mpf_offsets(&index, 10, &file), Some(vec![]));
        file[110..114].copy_from_slice(&[0xff, 0xd8, 0xff, 0xd9]);
        assert_eq!(mpf_offsets(&index, 10, &file), Some(vec![110]));
        assert_eq!(mpf_offsets(&index, 10, &file[..150]), Some(vec![]));
    }
    #[test]
    fn malformed_rationals_are_not_classified() {
        let mut b = full_iso(false, true, false);
        b[ISO.len() + 5..ISO.len() + 9].fill(0);
        assert_eq!(iso_direction(&b[ISO.len()..]), None);
        for cut in 0..b.len() {
            let _ = jpeg_aux(&b[..cut]);
        }
    }
    #[test]
    fn xmp_spacing_single_quotes_and_elements() {
        assert_eq!(
            xmp_direction(b"hdrgm:BaseRenditionIsHDR = 'true'"),
            Some(Direction::Hdr)
        );
        assert_eq!(
            xmp_direction(b"<hdrgm:BaseRenditionIsHDR> False </hdrgm:BaseRenditionIsHDR>"),
            Some(Direction::Sdr)
        );
    }
    #[test]
    fn scan_stuffing_restart_and_progressive_markers() {
        let mut b = vec![255, 216];
        b.extend(segment(218, &[0, 0]));
        b.extend([8, 255, 0, 216, 255, 208, 9]);
        b.extend(segment(196, &[0]));
        b.extend(segment(218, &[0, 0]));
        b.extend([11, 255, 217]);
        assert_eq!(walk_jpeg(&b, 0, true, |_, _, _| {}), Some(b.len()));
    }
}
