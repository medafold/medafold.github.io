//! Optional-metadata removal for exact results when "Preserve embedded
//! metadata" is off. Only container metadata changes: JPEG coefficients and
//! PNG image data are copied unchanged, and display-essential information is
//! kept (ICC/colour chunks, JFIF/Adobe, and the EXIF orientation as a minimal
//! one-entry EXIF so that the image is not displayed sideways).
use super::{jpeg, png::chunks, OptError};

/// Big-endian TIFF structure holding only the Orientation tag (0x0112).
pub(crate) fn orientation_tiff(o: u8) -> Vec<u8> {
    let mut t = b"MM\0*\0\0\0\x08\0\x01".to_vec();
    t.extend_from_slice(&[0x01, 0x12, 0x00, 0x03, 0, 0, 0, 1, 0, o, 0, 0]);
    t.extend_from_slice(&[0, 0, 0, 0]);
    t
}

pub(crate) struct Stripped { pub bytes: Vec<u8>, pub removed: Vec<String> }

fn note(removed: &mut Vec<String>, k: &str) { if !removed.iter().any(|r| r == k) { removed.push(k.to_string()); } }

/// Remove EXIF (except orientation), XMP, IPTC and comments from an exact
/// JPEG. Segments are walked by real marker boundaries up to the first scan.
pub(crate) fn jpeg(b: &[u8], orientation: u8) -> Result<Stripped, OptError> {
    let bad = |m: &str| OptError::Corrupt(format!("JPEG: {m}"));
    if b.get(..2) != Some(&[0xff, 0xd8][..]) { return Err(bad("missing SOI")); }
    // Metadata can also sit after the first scan (between progressive scans or
    // before EOI). It is never silently left in a file reported as reduced:
    // such files are refused, and the caller retains the untouched original.
    let (segments, trailer) = jpeg::container_check(b)?;
    // Data after EOI (a Samsung trailer, a motion-photo video located through
    // the XMP that is removed here) is neither removed nor kept consistent.
    jpeg::appended(trailer)?;
    for (m, payload, after_scan) in segments {
        if after_scan && !matches!(jpeg::classify(m, payload), Ok("JFIF" | "ICC" | "Adobe")) {
            return Err(OptError::Unsupported(format!("optional metadata (APP{}/COM) found after the first scan cannot be removed safely", m.wrapping_sub(0xe0))));
        }
    }
    let mut out = b[..2].to_vec();
    let mut removed = Vec::new();
    let mut orientation_written = false;
    let mut p = 2usize;
    loop {
        if b.get(p) != Some(&0xff) { return Err(bad("expected a marker")); }
        let m = *b.get(p + 1).ok_or_else(|| bad("truncated marker"))?;
        if m == 0xda || m == 0xd9 { out.extend_from_slice(&b[p..]); break; }
        let len = usize::from(u16::from_be_bytes([*b.get(p + 2).ok_or_else(|| bad("truncated"))?, *b.get(p + 3).ok_or_else(|| bad("truncated"))?]));
        let end = p + 2 + len;
        let payload = b.get(p + 4..end).ok_or_else(|| bad("truncated segment"))?;
        let keep = if (0xe0..=0xef).contains(&m) || m == 0xfe {
            match jpeg::classify(m, payload).map_err(OptError::Unsupported)? {
                "JFIF" | "ICC" | "Adobe" => true,
                "EXIF" => {
                    note(&mut removed, "EXIF (orientation kept)");
                    if orientation > 1 && !orientation_written {
                        let mut seg = b"Exif\0\0".to_vec();
                        seg.extend_from_slice(&orientation_tiff(orientation));
                        out.extend_from_slice(&[0xff, 0xe1]);
                        out.extend_from_slice(&((seg.len() + 2) as u16).to_be_bytes());
                        out.extend_from_slice(&seg);
                        orientation_written = true;
                    }
                    false
                }
                k => { note(&mut removed, k); false }
            }
        } else { true };
        if keep { out.extend_from_slice(&b[p..end]); }
        p = end;
    }
    Ok(Stripped { bytes: out, removed })
}

/// Remove text, time and EXIF chunks (EXIF replaced by an orientation-only
/// eXIf when needed) from an exact PNG; all other chunks are copied unchanged.
pub(crate) fn png(b: &[u8], orientation: u8) -> Result<Stripped, OptError> {
    let parsed = chunks::parse(b)?;
    let mut out = chunks::SIGNATURE.to_vec();
    let mut removed = Vec::new();
    for c in &parsed.chunks {
        match &c.kind {
            b"tEXt" | b"zTXt" | b"iTXt" | b"tIME" => note(&mut removed, std::str::from_utf8(&c.kind).unwrap_or("text")),
            b"eXIf" => {
                note(&mut removed, "eXIf (orientation kept)");
                if orientation > 1 { chunks::write_chunk(&mut out, b"eXIf", &orientation_tiff(orientation)); }
            }
            _ => out.extend_from_slice(&b[c.start..c.end]),
        }
    }
    Ok(Stripped { bytes: out, removed })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn orientation_tiff_is_readable() {
        let t = orientation_tiff(6);
        let mut seg = b"Exif\0\0".to_vec(); seg.extend_from_slice(&t);
        assert_eq!(image::metadata::Orientation::from_exif_chunk(&t).map(|o| o.to_exif()), Some(6));
        assert_eq!(t.len(), 26);
    }
}
