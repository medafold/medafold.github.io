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
}

/// Decompress and reverse the filters. Returns raw rows (height * stride),
/// the original per-row filter types, and the parsed container.
pub(crate) fn decode_raw(bytes: &[u8]) -> Result<(Parsed, Vec<u8>, Vec<u8>), OptError> {
    let parsed = chunks::parse(bytes)?;
    let h = parsed.header;
    if h.interlace != 0 { return Err(OptError::Unsupported("interlaced (Adam7) PNG".into())); }
    budget::check_dimensions(h.width, h.height)?;
    let stride = h.stride().ok_or_else(|| OptError::Corrupt("PNG row size overflow".into()))?;
    let rows = h.height as usize;
    let filtered_len = stride.checked_add(1).and_then(|s| s.checked_mul(rows)).ok_or_else(|| OptError::Corrupt("PNG image size overflow".into()))?;
    budget::check_png_raw(filtered_len)?;
    let mut z = Vec::new();
    for c in &parsed.chunks[parsed.first_idat..=parsed.last_idat] {
        z.try_reserve(c.data.1 - c.data.0).map_err(|_| OptError::Budget("IDAT allocation failed".into()))?;
        z.extend_from_slice(&bytes[c.data.0..c.data.1]);
    }
    let mut buf = inflate::inflate_zlib(&z, filtered_len)?;
    drop(z);
    let bpp = h.bpp();
    let mut types = Vec::with_capacity(rows);
    // Unfilter in place, then compact by dropping the filter bytes.
    for y in 0..rows {
        let base = y * (stride + 1);
        let kind = buf[base];
        types.push(kind);
        let (head, tail) = buf.split_at_mut(base + 1);
        let row = &mut tail[..stride];
        let ok = if y == 0 {
            filters::unfilter(kind, row, &vec![0u8; stride], bpp)
        } else {
            let prev = &head[base - stride..base];
            filters::unfilter(kind, row, prev, bpp)
        };
        if !ok { return Err(OptError::Corrupt(format!("PNG row {y} has invalid filter type {kind}"))); }
    }
    for y in 0..rows {
        let src = y * (stride + 1) + 1;
        buf.copy_within(src..src + stride, y * stride);
    }
    buf.truncate(rows * stride);
    Ok((parsed, buf, types))
}

fn assemble(bytes: &[u8], parsed: &Parsed, zlib: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(chunks::SIGNATURE);
    for (i, c) in parsed.chunks.iter().enumerate() {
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
    if h.interlace != 0 { return Err(OptError::Unsupported("interlaced (Adam7) PNG".into())); }
    budget::check_dimensions(h.width, h.height)?;
    let stride = h.stride().ok_or_else(|| OptError::Corrupt("PNG row size overflow".into()))?;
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
    let ihdr = |p: &Parsed, b: &[u8]| { let c = &p.chunks[0]; b[c.data.0..c.data.1].to_vec() };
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
    Ok(PngOptimized { bytes: out, header: parsed.header, strategy: "existing encoder, adaptive filters".into(), candidates: 1, chunk_names: parsed.chunks.iter().map(|c| c.name()).collect() })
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
    Ok(PngOptimized { bytes: out, header: h, strategy: format!("in-house deflate, {}", strategy.name()), candidates: list.len() as u32, chunk_names: parsed.chunks.iter().map(|c| c.name()).collect() })
}

fn verify_chunks(orig: &Parsed, orig_bytes: &[u8], cand: &[u8]) -> Result<(), OptError> {
    let p = chunks::parse(cand).map_err(|e| OptError::Verify(format!("candidate does not parse: {e}")))?;
    if p.header != orig.header { return Err(OptError::Verify("IHDR differs".into())); }
    let keep = |ps: &Parsed, b: &[u8]| -> Vec<Vec<u8>> {
        ps.chunks.iter().enumerate().filter(|(i, _)| *i < ps.first_idat || *i > ps.last_idat).map(|(_, c)| b[c.start..c.end].to_vec()).collect()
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
        assert!(matches!(optimize(&interlaced, &mut |_| {}), Err(OptError::Unsupported(_))));
        let mut damaged = ok.clone(); let n = damaged.len(); damaged[n - 30] ^= 1;
        assert!(matches!(optimize(&damaged, &mut |_| {}), Err(OptError::Corrupt(_))));
        assert!(matches!(optimize(&ok[..ok.len() - 5], &mut |_| {}), Err(OptError::Corrupt(_))));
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
