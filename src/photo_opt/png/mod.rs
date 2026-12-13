//! Exact (lossless, sample-preserving) PNG optimizer.
//!
//! Only the IDAT encoding changes; every other chunk is copied byte-for-byte
//! in its original order. The default path re-encodes the image data with
//! the existing `image` PNG encoder (single pass) and splices the resulting
//! zlib stream into the original chunk layout. Layouts that encoder cannot
//! reproduce exactly (palette, bit depth below 8, tRNS expansion) use the
//! in-house DEFLATE encoder on the original filters, within a small budget.
pub(crate) mod chunks;
pub(crate) mod deflate;
pub(crate) mod filters;
pub(crate) mod inflate;

use crate::photo_opt::{budget, verify, OptError};
use chunks::{Header, Parsed};
use filters::Strategy;

pub(crate) struct PngOptimized {
    pub bytes: Vec<u8>,
    pub header: Header,
    pub strategy: String,
    pub candidates: u32,
    pub chunk_names: Vec<String>,
    /// The source was Adam7-interlaced; the result is not.
    pub deinterlaced: bool,
}

/// Adam7 passes: (x0, y0, dx, dy).
const ADAM7: [(usize, usize, usize, usize); 7] = [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)];

/// Size of the filtered (pre-DEFLATE) image data as stored, interlaced or not.
fn stored_len(h: &Header) -> Option<usize> {
    if h.interlace == 0 { return h.stride()?.checked_add(1)?.checked_mul(h.height as usize); }
    let (w, ht) = (h.width as usize, h.height as usize);
    let mut n = 0usize;
    for (x0, y0, dx, dy) in ADAM7 {
        let (pw, ph) = (w.saturating_sub(x0).div_ceil(dx), ht.saturating_sub(y0).div_ceil(dy));
        if pw == 0 || ph == 0 { continue; }
        let stride = (pw as u64 * u64::from(h.bits_per_pixel())).div_ceil(8) as usize;
        n = n.checked_add(stride.checked_add(1)?.checked_mul(ph)?)?;
    }
    Some(n)
}

/// Unfilter `rows` filtered rows of `stride` bytes in place (filter byte
/// first); returns the filter types.
fn unfilter_rows(buf: &mut [u8], rows: usize, stride: usize, bpp: usize) -> Result<Vec<u8>, OptError> {
    let mut types = Vec::with_capacity(rows);
    let zero = vec![0u8; stride];
    for y in 0..rows {
        let base = y * (stride + 1);
        let kind = buf[base];
        types.push(kind);
        let (head, tail) = buf.split_at_mut(base + 1);
        let row = &mut tail[..stride];
        let prev = if y == 0 { &zero[..] } else { &head[base - stride..base] };
        if !filters::unfilter(kind, row, prev, bpp) { return Err(OptError::Corrupt(format!("PNG row {y} has invalid filter type {kind}"))); }
    }
    Ok(types)
}

/// Decompress and reverse the filters. Returns raw rows (height * stride,
/// never interlaced: Adam7 passes are reassembled), the original per-row
/// filter types (all None for an interlaced source), and the parsed container.
pub(crate) fn decode_raw(bytes: &[u8]) -> Result<(Parsed, Vec<u8>, Vec<u8>), OptError> {
    let parsed = chunks::parse(bytes)?;
    let h = parsed.header;
    budget::check_dimensions(h.width, h.height)?;
    let stride = h.stride().ok_or_else(|| OptError::Corrupt("PNG row size overflow".into()))?;
    let rows = h.height as usize;
    let filtered_len = stored_len(&h).ok_or_else(|| OptError::Corrupt("PNG image size overflow".into()))?;
    budget::check_png_raw(filtered_len)?;
    let mut z = Vec::new();
    for c in &parsed.chunks[parsed.first_idat..=parsed.last_idat] {
        z.try_reserve(c.data.1 - c.data.0).map_err(|_| OptError::Budget("IDAT allocation failed".into()))?;
        z.extend_from_slice(&bytes[c.data.0..c.data.1]);
    }
    let mut buf = inflate::inflate_zlib(&z, filtered_len)?;
    drop(z);
    let bpp = h.bpp();
    if h.interlace != 0 {
        let bits = h.bits_per_pixel() as usize;
        let mut raw = vec![0u8; rows * stride];
        let mut at = 0usize;
        for (x0, y0, dx, dy) in ADAM7 {
            let (pw, ph) = ((h.width as usize).saturating_sub(x0).div_ceil(dx), rows.saturating_sub(y0).div_ceil(dy));
            if pw == 0 || ph == 0 { continue; }
            let ps = (pw * bits).div_ceil(8);
            let pass = &mut buf[at..at + (ps + 1) * ph];
            unfilter_rows(pass, ph, ps, bpp)?;
            for py in 0..ph {
                let src = &pass[py * (ps + 1) + 1..(py + 1) * (ps + 1)];
                let dst = &mut raw[(y0 + py * dy) * stride..(y0 + py * dy + 1) * stride];
                for px in 0..pw {
                    let x = x0 + px * dx;
                    if bits >= 8 {
                        let n = bits / 8;
                        dst[x * n..(x + 1) * n].copy_from_slice(&src[px * n..(px + 1) * n]);
                    } else {
                        let mask = (1u8 << bits) - 1;
                        let v = (src[px * bits / 8] >> (8 - bits - px * bits % 8)) & mask;
                        dst[x * bits / 8] |= v << (8 - bits - x * bits % 8);
                    }
                }
            }
            at += (ps + 1) * ph;
        }
        return Ok((parsed, raw, vec![0; rows]));
    }
    let types = unfilter_rows(&mut buf, rows, stride, bpp)?;
    for y in 0..rows {
        let src = y * (stride + 1) + 1;
        buf.copy_within(src..src + stride, y * stride);
    }
    buf.truncate(rows * stride);
    Ok((parsed, buf, types))
}

/// The IHDR chunk with interlacing turned off (unchanged when not interlaced).
fn noninterlaced_ihdr(bytes: &[u8], parsed: &Parsed) -> Vec<u8> {
    let c = &parsed.chunks[0];
    if parsed.header.interlace == 0 { return bytes[c.start..c.end].to_vec(); }
    let mut data = bytes[c.data.0..c.data.1].to_vec();
    data[12] = 0;
    let mut out = Vec::new();
    chunks::write_chunk(&mut out, b"IHDR", &data);
    out
}

fn assemble(bytes: &[u8], parsed: &Parsed, zlib: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(chunks::SIGNATURE);
    for (i, c) in parsed.chunks.iter().enumerate() {
        // Adam7 is not reproduced: the new image data is written row by row.
        if i == 0 { out.extend_from_slice(&noninterlaced_ihdr(bytes, parsed)); continue; }
        if i == parsed.first_idat {
            for piece in zlib.chunks(1 << 20) { chunks::write_chunk(&mut out, b"IDAT", piece); }
            if zlib.is_empty() { chunks::write_chunk(&mut out, b"IDAT", &[]); }
        }
        if i >= parsed.first_idat && i <= parsed.last_idat { continue; }
        out.extend_from_slice(&bytes[c.start..c.end]);
    }
    out
}

/// Filtered-data budget for the in-house fallback encoder (palette and
/// low-bit-depth layouts). Larger files are retained.
pub(crate) const OWN_ENCODER_LIMIT: usize = 1 << 20;

/// Produce a strictly smaller, exactly equivalent PNG or explain why not.
pub(crate) fn optimize(bytes: &[u8], progress: &mut dyn FnMut(&str)) -> Result<PngOptimized, OptError> {
    progress("Inspecting PNG structure");
    let parsed = chunks::parse(bytes)?;
    let h = parsed.header;
    budget::check_dimensions(h.width, h.height)?;
    let stride = h.stride().ok_or_else(|| OptError::Corrupt("PNG row size overflow".into()))?;
    // Size of the new (never interlaced) filtered stream.
    let filtered_len = stride.checked_add(1).and_then(|s| s.checked_mul(h.height as usize)).ok_or_else(|| OptError::Corrupt("PNG image size overflow".into()))?;
    budget::check_png_raw(filtered_len)?;
    let idat_len: usize = parsed.chunks[parsed.first_idat..=parsed.last_idat].iter().map(|c| c.data.1 - c.data.0).sum();
    if h.color_type != 3 && h.bit_depth >= 8 {
        match existing_encoder(bytes, &parsed, filtered_len, idat_len, progress) {
            Err(OptError::Unsupported(_)) => {} // layout not reproducible: fall through
            r => return r,
        }
    }
    own_encoder(bytes, &parsed, filtered_len, idat_len, progress)
}

/// Default path: decode with the established decoder, re-encode once with the
/// existing encoder, splice the zlib stream, then verify.
fn existing_encoder(bytes: &[u8], parsed: &Parsed, filtered_len: usize, idat_len: usize, progress: &mut dyn FnMut(&str)) -> Result<PngOptimized, OptError> {
    use image::{codecs::png::{CompressionType, FilterType, PngEncoder}, ImageDecoder, ImageEncoder};
    progress("Decoding PNG samples");
    let mut d = image::codecs::png::PngDecoder::new(std::io::Cursor::new(bytes)).map_err(|e| OptError::Corrupt(format!("PNG: {e}")))?;
    let icc = d.icc_profile().ok().flatten().map(|v| verify::sha256(&v));
    let exif = d.exif_metadata().ok().flatten().map(|v| verify::sha256(&v));
    let (w, hgt) = d.dimensions();
    let color = d.color_type();
    let mut buf = Vec::new();
    buf.try_reserve_exact(d.total_bytes() as usize).map_err(|_| OptError::Budget("decode allocation failed".into()))?;
    buf.resize(d.total_bytes() as usize, 0);
    d.read_image(&mut buf).map_err(|e| OptError::Corrupt(format!("PNG: {e}")))?;
    progress("Re-encoding PNG image data (single pass)");
    let mut enc_out = Vec::new();
    PngEncoder::new_with_quality(&mut enc_out, CompressionType::Default, FilterType::Adaptive)
        .write_image(&buf, w, hgt, color.into()).map_err(|e| OptError::Unsupported(format!("encoder: {e}")))?;
    let enc = chunks::parse(&enc_out).map_err(|e| OptError::Verify(format!("encoder output: {e}")))?;
    let ihdr = |p: &Parsed, b: &[u8]| { let c = &p.chunks[0]; let mut v = b[c.data.0..c.data.1].to_vec(); v[12] = 0; v };
    if ihdr(&enc, &enc_out) != ihdr(parsed, bytes) { return Err(OptError::Unsupported("decoder expands this sample layout".into())); }
    let mut zlib = Vec::new();
    for c in &enc.chunks[enc.first_idat..=enc.last_idat] { zlib.extend_from_slice(&enc_out[c.data.0..c.data.1]); }
    drop(enc_out);
    if zlib.len() >= idat_len { return Err(OptError::NoGain); }
    // Strict structural check of the new stream (exact length, Adler-32).
    inflate::inflate_zlib(&zlib, filtered_len).map_err(|e| OptError::Verify(format!("new zlib stream: {e}")))?;
    let out = assemble(bytes, parsed, &zlib);
    progress("Independently decoding optimized PNG");
    let cand = verify::independent_digest(&out)?;
    let orig = verify::DecodedDigest { width: w, height: hgt, color: format!("{color:?}"), digest: verify::sha256(&buf), icc, exif };
    if cand != orig { return Err(OptError::Verify("independent decoder disagrees on samples or metadata".into())); }
    verify_chunks(parsed, bytes, &out)?;
    Ok(PngOptimized { bytes: out, header: parsed.header, strategy: "existing encoder, adaptive filters".into(), candidates: 1, chunk_names: parsed.chunks.iter().map(|c| c.name()).collect(), deinterlaced: parsed.header.interlace != 0 })
}

/// Fallback for palette / low-bit layouts: in-house DEFLATE on the original
/// filters and on filter None, bounded by `OWN_ENCODER_LIMIT`.
fn own_encoder(bytes: &[u8], parsed: &Parsed, filtered_len: usize, idat_len: usize, progress: &mut dyn FnMut(&str)) -> Result<PngOptimized, OptError> {
    if filtered_len > OWN_ENCODER_LIMIT {
        return Err(OptError::Budget(format!("no improvement attempted: palette / low-bit-depth PNG data above the {} KiB fast-path budget", OWN_ENCODER_LIMIT >> 10)));
    }
    let (_, raw, types) = decode_raw(bytes)?;
    let h = parsed.header;
    let stride = h.stride().unwrap_or(0);
    let rows = h.height as usize;
    let mut list = vec![Strategy::Original];
    if types.iter().any(|&t| t != 0) { list.push(Strategy::Fixed(0)); }
    let effort = deflate::Effort::FALLBACK;
    let mut best: Option<(Vec<u8>, Strategy)> = None;
    let mut stream = Vec::new();
    for (i, s) in list.iter().enumerate() {
        progress(&format!("Exact optimizer pass · PNG candidate {}/{} ({})", i + 1, list.len(), s.name()));
        filters::build_stream(&raw, rows, stride, h.bpp(), *s, &types, &mut stream);
        let z = deflate::zlib_compress(&stream, effort);
        if best.as_ref().is_none_or(|(b, _)| z.len() < b.len()) { best = Some((z, *s)); }
    }
    let (zlib, strategy) = best.ok_or(OptError::NoGain)?;
    if zlib.len() >= idat_len { return Err(OptError::NoGain); }
    let out = assemble(bytes, parsed, &zlib);
    progress("Verifying exact PNG samples and chunks");
    verify_exact(parsed, bytes, &raw, &out)?;
    verify::independent_equal(bytes, &out)?;
    Ok(PngOptimized { bytes: out, header: h, strategy: format!("in-house deflate, {}", strategy.name()), candidates: list.len() as u32, chunk_names: parsed.chunks.iter().map(|c| c.name()).collect(), deinterlaced: h.interlace != 0 })
}

fn verify_chunks(orig: &Parsed, orig_bytes: &[u8], cand: &[u8]) -> Result<(), OptError> {
    let p = chunks::parse(cand).map_err(|e| OptError::Verify(format!("candidate does not parse: {e}")))?;
    // Only the interlace method may differ (Adam7 → none).
    if p.header != (Header { interlace: 0, ..orig.header }) { return Err(OptError::Verify("IHDR differs".into())); }
    let keep = |ps: &Parsed, b: &[u8]| -> Vec<Vec<u8>> {
        ps.chunks.iter().enumerate().filter(|(i, _)| *i != 0 && (*i < ps.first_idat || *i > ps.last_idat)).map(|(_, c)| b[c.start..c.end].to_vec()).collect()
    };
    if keep(orig, orig_bytes) != keep(&p, cand) || orig.first_idat != p.first_idat {
        return Err(OptError::Verify("non-IDAT chunks or their order differ".into()));
    }
    Ok(())
}

/// Re-parse the candidate from scratch and prove: identical header, identical
/// non-IDAT chunks in identical order, identical unfiltered native samples.
pub(crate) fn verify_exact(orig: &Parsed, orig_bytes: &[u8], raw: &[u8], cand: &[u8]) -> Result<(), OptError> {
    verify_chunks(orig, orig_bytes, cand)?;
    let (_, craw, _) = decode_raw(cand).map_err(|e| OptError::Verify(format!("candidate does not parse: {e}")))?;
    if craw != raw { return Err(OptError::Verify("unfiltered samples differ".into())); }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use chunks::write_chunk;
    pub(crate) fn stored_zlib(data: &[u8]) -> Vec<u8> {
        let mut z = vec![0x78, 0x01];
        let pieces: Vec<&[u8]> = data.chunks(65535).collect();
        for (i, p) in pieces.iter().enumerate() {
            z.push(u8::from(i + 1 == pieces.len()));
            z.extend_from_slice(&(p.len() as u16).to_le_bytes());
            z.extend_from_slice(&(!(p.len() as u16)).to_le_bytes());
            z.extend_from_slice(p);
        }
        z.extend_from_slice(&inflate::adler32(data).to_be_bytes());
        z
    }
    /// Deliberately inefficient PNG: filter None, stored DEFLATE.
    pub(crate) fn make_png(w: u32, h: u32, depth: u8, color: u8, raw: &[u8], extra: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let hd = Header { width: w, height: h, bit_depth: depth, color_type: color, interlace: 0 };
        let stride = hd.stride().unwrap();
        let mut f = Vec::new();
        for y in 0..h as usize { f.push(0); f.extend_from_slice(&raw[y * stride..(y + 1) * stride]); }
        let mut out = chunks::SIGNATURE.to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[depth, color, 0, 0, 0]);
        write_chunk(&mut out, b"IHDR", &ihdr);
        for (k, v) in extra { write_chunk(&mut out, k, v); }
        let z = stored_zlib(&f);
        for piece in z.chunks(5000) { write_chunk(&mut out, b"IDAT", piece); }
        write_chunk(&mut out, b"tEXt", b"Comment\0after IDAT");
        write_chunk(&mut out, b"IEND", &[]);
        out
    }
    fn rng(seed: u64) -> impl FnMut() -> u8 { let mut s = seed; move || { s ^= s << 13; s ^= s >> 7; s ^= s << 17; s as u8 } }

    fn image_decode(b: &[u8]) -> image::DynamicImage { image::load_from_memory(b).unwrap() }

    #[test]
    fn all_color_types_and_depths_stay_exact() {
        let mut r = rng(5);
        let cases: &[(u8, u8)] = &[(0, 1), (0, 2), (0, 4), (0, 8), (0, 16), (2, 8), (2, 16), (3, 1), (3, 2), (3, 4), (3, 8), (4, 8), (4, 16), (6, 8), (6, 16)];
        for &(color, depth) in cases {
            let (w, h) = (37u32, 23u32);
            let hd = Header { width: w, height: h, bit_depth: depth, color_type: color, interlace: 0 };
            let stride = hd.stride().unwrap();
            let raw: Vec<u8> = (0..stride * h as usize).map(|i| if i % 7 < 4 { (i / 11) as u8 } else { r() }).collect();
            let mut extra: Vec<(&[u8; 4], Vec<u8>)> = vec![(b"pHYs", vec![0, 0, 11, 19, 0, 0, 11, 19, 1])];
            if color == 3 {
                let entries = 1usize << depth;
                extra.push((b"PLTE", (0..entries * 3).map(|i| (i * 37) as u8).collect()));
                extra.push((b"tRNS", (0..entries.min(3)).map(|i| (i * 100) as u8).collect()));
            }
            let png = make_png(w, h, depth, color, &raw, &extra);
            let out = optimize(&png, &mut |_| {}).unwrap_or_else(|e| panic!("{color}/{depth}: {e:?}"));
            assert!(out.bytes.len() < png.len());
            let (_, got, _) = decode_raw(&out.bytes).unwrap();
            assert_eq!(got, raw, "native samples {color}/{depth}");
            // Independent decoder agrees with the original rendering.
            assert_eq!(image_decode(&png).as_bytes(), image_decode(&out.bytes).as_bytes());
            assert_eq!(image_decode(&png).color(), image_decode(&out.bytes).color());
        }
    }

    #[test]
    fn hidden_rgb_under_transparent_alpha_is_preserved() {
        let (w, h) = (16u32, 16u32);
        let raw: Vec<u8> = (0..w * h * 4).map(|i| if i % 4 == 3 { 0 } else { (i * 13 % 251) as u8 }).collect();
        let png = make_png(w, h, 8, 6, &raw, &[]);
        let out = optimize(&png, &mut |_| {}).unwrap();
        assert_eq!(decode_raw(&out.bytes).unwrap().1, raw);
    }

    #[test]
    fn metadata_chunks_survive_in_order() {
        let raw = vec![7u8; 30 * 30 * 3];
        let icc = (0..300).map(|i| i as u8).collect::<Vec<_>>();
        let extra: Vec<(&[u8; 4], Vec<u8>)> = vec![(b"gAMA", 45455u32.to_be_bytes().to_vec()), (b"iCCP", icc), (b"vpAg", b"safe-to-copy".to_vec())];
        let png = make_png(30, 30, 8, 2, &raw, &extra);
        let out = optimize(&png, &mut |_| {}).unwrap();
        let names: Vec<String> = chunks::parse(&out.bytes).unwrap().chunks.iter().map(|c| c.name()).collect();
        assert_eq!(names, ["IHDR", "gAMA", "iCCP", "vpAg", "IDAT", "tEXt", "IEND"]);
    }

    #[test]
    fn refuses_unsupported_and_corrupt() {
        let raw = vec![1u8; 8 * 8 * 3];
        let ok = make_png(8, 8, 8, 2, &raw, &[]);
        for (k, v, unsupported) in [(b"acTL", vec![0u8; 8], true), (b"vpAG", vec![1], true), (b"XXXX", vec![1], true), (b"dSIG", vec![1], true)] {
            let png = make_png(8, 8, 8, 2, &raw, &[(k, v)]);
            let e = optimize(&png, &mut |_| {}).err().unwrap();
            assert_eq!(matches!(e, OptError::Unsupported(_)), unsupported, "{e:?}");
        }
        // Trailing data, Adam7, CRC damage, truncated.
        let mut trailing = ok.clone(); trailing.extend_from_slice(b"junk");
        assert!(matches!(optimize(&trailing, &mut |_| {}), Err(OptError::Unsupported(_))));
        let mut interlaced = ok.clone(); interlaced[8 + 8 + 12] = 1;
        let crc = chunks::crc32(&[&interlaced[12..29]]);
        interlaced[29..33].copy_from_slice(&crc.to_be_bytes());
        // Flagged as Adam7 but stored as plain rows: the data length is wrong.
        assert!(matches!(optimize(&interlaced, &mut |_| {}), Err(OptError::Corrupt(_))));
        let mut damaged = ok.clone(); let n = damaged.len(); damaged[n - 30] ^= 1;
        assert!(matches!(optimize(&damaged, &mut |_| {}), Err(OptError::Corrupt(_))));
        assert!(matches!(optimize(&ok[..ok.len() - 5], &mut |_| {}), Err(OptError::Corrupt(_))));
    }

    /// Deliberately inefficient Adam7 PNG (filter None, stored DEFLATE).
    pub(crate) fn make_interlaced(w: u32, h: u32, depth: u8, color: u8, raw: &[u8], extra: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let hd = Header { width: w, height: h, bit_depth: depth, color_type: color, interlace: 1 };
        let (stride, bits) = (hd.stride().unwrap(), hd.bits_per_pixel() as usize);
        let get = |x: usize, y: usize| -> Vec<u8> {
            let row = &raw[y * stride..(y + 1) * stride];
            if bits >= 8 { row[x * bits / 8..(x + 1) * bits / 8].to_vec() } else { vec![(row[x * bits / 8] >> (8 - bits - x * bits % 8)) & ((1 << bits) - 1)] }
        };
        let mut f = Vec::new();
        for (x0, y0, dx, dy) in ADAM7 {
            let (pw, ph) = ((w as usize).saturating_sub(x0).div_ceil(dx), (h as usize).saturating_sub(y0).div_ceil(dy));
            if pw == 0 || ph == 0 { continue; }
            for py in 0..ph {
                f.push(0);
                let mut row = vec![0u8; (pw * bits).div_ceil(8)];
                for px in 0..pw {
                    let v = get(x0 + px * dx, y0 + py * dy);
                    if bits >= 8 { row[px * bits / 8..(px + 1) * bits / 8].copy_from_slice(&v); }
                    else { row[px * bits / 8] |= v[0] << (8 - bits - px * bits % 8); }
                }
                f.extend_from_slice(&row);
            }
        }
        let mut out = chunks::SIGNATURE.to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[depth, color, 0, 0, 1]);
        write_chunk(&mut out, b"IHDR", &ihdr);
        for (k, v) in extra { write_chunk(&mut out, k, v); }
        write_chunk(&mut out, b"IDAT", &stored_zlib(&f));
        write_chunk(&mut out, b"IEND", &[]);
        out
    }

    #[test]
    fn interlaced_pngs_are_deinterlaced_with_identical_samples() {
        let mut r = rng(7);
        // (w, h, depth, color, palette entries)
        for (w, h, depth, color) in [(13u32, 7u32, 8u8, 2u8), (1, 1, 8, 6), (3, 2, 16, 6), (37, 21, 1, 0), (19, 9, 4, 3), (64, 40, 8, 0)] {
            let hd = Header { width: w, height: h, bit_depth: depth, color_type: color, interlace: 0 };
            let stride = hd.stride().unwrap();
            let bits = hd.bits_per_pixel() as usize;
            // Smooth-ish samples so that compression can gain; padding bits stay zero.
            let mut raw = vec![0u8; stride * h as usize];
            for y in 0..h as usize { for x in 0..(w as usize * bits).div_ceil(8) { raw[y * stride + x] = ((x / 3 + y) as u8).wrapping_mul(17) ^ (r() & 1); } }
            if bits < 8 { let pad = (w as usize * bits) % 8; if pad > 0 { for y in 0..h as usize { raw[y * stride + stride - 1] &= !((1u8 << (8 - pad)) - 1); } } }
            let extra: Vec<(&[u8; 4], Vec<u8>)> = if color == 3 { vec![(b"PLTE", (0..48u8).collect())] } else { vec![] };
            let png = make_interlaced(w, h, depth, color, &raw, &extra);
            let (_, got, _) = decode_raw(&png).unwrap();
            assert_eq!(got, raw, "{w}x{h} depth {depth} color {color}: Adam7 reassembly");
            match optimize(&png, &mut |_| {}) {
                Ok(o) => {
                    assert!(o.deinterlaced && o.bytes.len() < png.len());
                    let p = chunks::parse(&o.bytes).unwrap();
                    assert_eq!(p.header.interlace, 0);
                    assert_eq!(decode_raw(&o.bytes).unwrap().1, raw);
                    assert_eq!(image_decode(&png).as_bytes(), image_decode(&o.bytes).as_bytes());
                }
                Err(e) => assert!(matches!(e, OptError::NoGain), "{w}x{h} depth {depth} color {color}: {e:?}"),
            }
        }
    }

    #[test]
    fn efficient_input_reports_no_gain() {
        let mut r = rng(9);
        let raw: Vec<u8> = (0..64 * 64 * 3).map(|_| r()).collect();
        let png = make_png(64, 64, 8, 2, &raw, &[]);
        // Random data: only container overhead can be saved once; a second
        // pass over our own output must find nothing and report NoGain.
        let once = match optimize(&png, &mut |_| {}) {
            Ok(o) => o.bytes,
            Err(e) => { assert!(matches!(e, OptError::NoGain), "{e:?}"); return; }
        };
        let second = optimize(&once, &mut |_| {});
        assert!(matches!(second, Err(OptError::NoGain)), "{:?}", second.err());
    }

    #[test]
    fn verifier_rejects_tampering() {
        let raw: Vec<u8> = (0..40 * 40 * 3).map(|i| (i % 200) as u8).collect();
        let png = make_png(40, 40, 8, 2, &raw, &[]);
        let out = optimize(&png, &mut |_| {}).unwrap().bytes;
        let (parsed, raw0, _) = decode_raw(&png).unwrap();
        assert!(verify_exact(&parsed, &png, &raw0, &out).is_ok());
        // Change one sample and rebuild a valid PNG: must fail on samples.
        let mut raw2 = raw.clone(); raw2[100] ^= 1;
        let altered = make_png(40, 40, 8, 2, &raw2, &[]);
        assert!(verify_exact(&parsed, &png, &raw0, &altered).is_err());
        // Drop a metadata chunk: must fail on chunks.
        let p2 = chunks::parse(&out).unwrap();
        let text = p2.chunks.iter().find(|c| &c.kind == b"tEXt").unwrap();
        let mut stripped = out[..text.start].to_vec(); stripped.extend_from_slice(&out[text.end..]);
        assert!(verify_exact(&parsed, &png, &raw0, &stripped).is_err());
    }
}
