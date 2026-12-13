//! End-to-end policy tests through `crate::convert_native`.
use super::*;
use crate::convert_native;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{DynamicImage, ExtendedColorType, ImageEncoder};
use std::io::Cursor;

fn photo(w: u32, h: u32) -> Vec<u8> {
    (0..w * h).flat_map(|i| {
        let (x, y) = ((i % w) as f64, (i / w) as f64);
        let v = 120.0 + 50.0 * (x / 23.0).sin() * (y / 17.0).cos() + 20.0 * ((x + y) / 5.0).sin();
        [v as u8, (v * 0.9 + 10.0) as u8, (230.0 - v * 0.7) as u8]
    }).collect()
}
fn jpeg(w: u32, h: u32, q: u8) -> Vec<u8> {
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, q).encode(&photo(w, h), w, h, ExtendedColorType::Rgb8).unwrap();
    out
}
fn segment(marker: u8, payload: &[u8]) -> Vec<u8> {
    let mut s = vec![0xff, marker];
    s.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
    s.extend_from_slice(payload);
    s
}
fn insert_after_soi(j: &[u8], seg: &[u8]) -> Vec<u8> { let mut o = j[..2].to_vec(); o.extend_from_slice(seg); o.extend_from_slice(&j[2..]); o }
/// EXIF with orientation 6 (rotate 90 CW).
fn exif_orientation6() -> Vec<u8> {
    let mut t = b"Exif\0\0MM\0*\0\0\0\x08\0\x01".to_vec();
    t.extend_from_slice(&[0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0]);
    t.extend_from_slice(&[0, 0, 0, 0]);
    t
}
fn png_bytes(im: &DynamicImage, compression: CompressionType, filter: FilterType) -> Vec<u8> {
    let mut out = Vec::new();
    PngEncoder::new_with_quality(&mut out, compression, filter).write_image(im.as_bytes(), im.width(), im.height(), im.color().into()).unwrap();
    out
}
fn audit(o: &Output) -> &PhotoAudit { o.info.photo_audit.as_ref().unwrap() }
fn auto() -> Settings { Settings::default() }

#[test]
fn u02_strict_auto_jpeg_is_coefficient_exact_for_every_slider_value() {
    let src = insert_after_soi(&jpeg(96, 64, 92), &segment(0xe1, &exif_orientation6()));
    let mut first: Option<Vec<u8>> = None;
    for q in [1u8, 94, 100] {
        for p in [0.0, 38.0, 60.0] {
            let o = convert_native(&src, "a.jpg", &Settings { jpeg_quality: q, min_psnr: p, ..auto() }).unwrap();
            let a = audit(&o);
            assert_eq!((a.decision.as_str(), a.quality_kind.as_str(), a.intent.as_str()), ("encoded", "exact_coefficients", "optimize_exact"));
            assert!(o.bytes.len() < src.len());
            // Stored (not rotated) dimensions, orientation tag untouched.
            assert_eq!((o.info.width, o.info.height), (96, 64));
            same_coefficients(&src, &o.bytes).unwrap();
            assert_eq!(image::load_from_memory(&src).unwrap().as_bytes(), image::load_from_memory(&o.bytes).unwrap().as_bytes());
            assert!(o.bytes.windows(exif_orientation6().len()).any(|w| w == exif_orientation6().as_slice()), "EXIF bytes kept");
            if let Some(f) = &first { assert_eq!(f, &o.bytes, "slider/PSNR must not change exact output"); } else { first = Some(o.bytes.clone()); }
        }
    }
}

#[test]
fn p05_p06_strict_auto_png_smaller_exact_then_retained() {
    let im = DynamicImage::ImageRgba16(image::ImageBuffer::from_fn(70, 50, |x, y| image::Rgba([(x * 900) as u16, (y * 1200) as u16, 65535 - (x * y) as u16, if x % 9 == 0 { 0 } else { 65534 }])));
    let src = png_bytes(&im, CompressionType::Fast, FilterType::NoFilter);
    let o = convert_native(&src, "a.png", &auto()).unwrap();
    assert_eq!(audit(&o).quality_kind, "exact_samples");
    assert!(o.bytes.len() < src.len());
    let back = image::load_from_memory(&o.bytes).unwrap();
    assert_eq!(back.color(), image::ColorType::Rgba16, "16-bit alpha kept");
    assert_eq!(back.as_bytes(), im.as_bytes());
    // Our own output is already efficient: retained, no duplicate bytes.
    let again = convert_native(&o.bytes, "b.png", &auto()).unwrap();
    assert!(again.info.skipped && again.bytes.is_empty());
    assert_eq!(audit(&again).decision, "retained_original");
    assert_eq!(audit(&again).reason_code, "no_gain_found");
    assert_eq!((again.info.width, again.info.height, again.info.extension.as_str()), (70, 50, "png"));
}

#[test]
fn u04_unsupported_formats_are_retained_not_converted() {
    let im = DynamicImage::ImageRgb8(image::RgbImage::from_raw(40, 30, photo(40, 30)).unwrap());
    let mut webp = Vec::new();
    im.write_to(&mut Cursor::new(&mut webp), image::ImageFormat::WebP).unwrap();
    for edge in [0u32, 1920] {
        let o = convert_native(&webp, "a.webp", &Settings { photo_max_edge: edge, ..auto() }).unwrap();
        assert!(o.info.skipped && o.bytes.is_empty());
        assert_eq!(o.info.extension, "webp");
        assert_eq!(audit(&o).reason_code, "unsupported_format");
    }
    // Extension lies: detected format wins.
    let src = jpeg(32, 32, 80);
    let o = convert_native(&src, "fake.png", &auto()).unwrap();
    assert_eq!(o.info.extension, "jpg");
}

#[test]
fn u05_corrupt_and_hostile_inputs_error_without_output() {
    assert!(convert_native(&[1, 2, 3], "x.jpg", &auto()).is_err());
    assert!(convert_native(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR", "x.png", &auto()).is_err());
    let src = jpeg(64, 64, 85);
    assert!(convert_native(&src[..src.len() / 2], "half.jpg", &auto()).is_err());
    // Forged huge IHDR dimensions: product limit refusal.
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&50_000u32.to_be_bytes());
    ihdr.extend_from_slice(&50_000u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    let mut big = png::chunks::SIGNATURE.to_vec();
    png::chunks::write_chunk(&mut big, b"IHDR", &ihdr);
    png::chunks::write_chunk(&mut big, b"IDAT", &[0x78, 0x9c, 3, 0, 0, 0, 0, 1]);
    png::chunks::write_chunk(&mut big, b"IEND", &[]);
    assert!(convert_native(&big, "big.png", &auto()).is_err());
}

#[test]
fn j04_j07_unsupported_jpeg_features_are_retained() {
    let src = jpeg(48, 32, 85);
    let mpf = insert_after_soi(&src, &segment(0xe2, b"MPF\0MM\0*\0\0\0\x08\0\0"));
    let iso = insert_after_soi(&src, &segment(0xe2, b"urn:iso:std:iso:ts:21496:-1\0\0\0\0\0"));
    let app9 = insert_after_soi(&src, &segment(0xe9, b"vendor"));
    let mut trailer = src.clone();
    trailer.extend_from_slice(b"\0\0\0\x18ftypmp42");
    // Detail keeps every segment and trailer byte for byte around the
    // optimized scan. A malformed MPF index cannot be updated: retained.
    for b in [&iso, &app9, &trailer] {
        let o = convert_native(b, "x.jpg", &auto()).unwrap();
        if !o.info.skipped { same_coefficients(b, &o.bytes).unwrap(); }
        assert!(o.info.skipped || audit(&o).quality_kind == "exact_coefficients");
    }
    let o = convert_native(&mpf, "x.jpg", &auto()).unwrap();
    assert!(o.info.skipped && o.bytes.is_empty(), "{:?}", o.info.notes);
    // A resize re-encodes: the content it cannot carry is dropped and listed.
    for b in [&mpf, &iso] {
        let o = convert_native(b, "x.jpg", &Settings { photo_max_edge: 32, ..auto() }).unwrap();
        assert!(!o.info.skipped && o.info.width == 32, "{:?}", o.info.notes);
        assert!(!left_out(&o).is_empty(), "{:?}", o.info.notes);
    }
    // Explicit JPEG conversion keeps its existing behavior for the ISO version-only marker.
    let o = convert_native(&iso, "x.jpg", &Settings { photo_format: "jpg".into(), min_psnr: 0.0, ..auto() }).unwrap();
    assert!(!o.info.skipped);
}

#[test]
fn v05_auto_resize_preserves_format_alpha_and_records_reference() {
    let im = DynamicImage::ImageRgba8(image::RgbaImage::from_fn(600, 300, |x, y| image::Rgba([(x % 256) as u8, (y % 256) as u8, 90, if x < 50 { 0 } else { 255 }])));
    let src = png_bytes(&im, CompressionType::Default, FilterType::Adaptive);
    let o = convert_native(&src, "a.png", &Settings { photo_max_edge: 256, ..auto() }).unwrap();
    assert_eq!((o.info.width, o.info.height, o.info.extension.as_str()), (256, 128, "png"));
    let a = audit(&o);
    assert!(a.resized && a.quality_kind == "lossless_prepared" && a.intent == "optimize_adaptive");
    assert_eq!(image::load_from_memory(&o.bytes).unwrap().color(), image::ColorType::Rgba8);
    // JPEG resize uses the verified adaptive search against the prepared image.
    let j = jpeg(600, 300, 95);
    let o = convert_native(&j, "a.jpg", &Settings { photo_max_edge: 256, jpeg_quality: 90, min_psnr: 35.0, ..auto() }).unwrap();
    let a = audit(&o);
    assert_eq!((o.info.width, o.info.height, o.info.extension.as_str()), (256, 128, "jpg"));
    assert_eq!(a.quality_kind, "perceptual_checked");
    let q = a.actual_jpeg_quality.unwrap();
    assert!((90..=100).contains(&q), "selected quality is a floor");
    assert!(a.metrics.as_ref().unwrap().psnr.unwrap() >= 35.0);
    assert!(a.trials.iter().any(|t| t.passed && t.quality == q));
    assert!(a.source_width == Some(600) && a.resized);
}

#[test]
fn auto_resize_reports_metadata_it_cannot_carry() {
    let j = insert_after_soi(&jpeg(600, 300, 90), &segment(0xed, b"Photoshop 3.0\0IPTC"));
    // Resizing is the permission to re-encode: IPTC is dropped and reported.
    let o = convert_native(&j, "a.jpg", &Settings { photo_max_edge: 256, ..auto() }).unwrap();
    assert_eq!((o.info.width, o.info.skipped), (256, false));
    assert!(left_out(&o).contains("IPTC/Photoshop"), "{:?}", o.info.notes);
    assert!(audit(&o).limitations.iter().all(|l| !l.contains("IPTC")), "one short note, no warning list");
    let o = convert_native(&j, "a.jpg", &Settings { photo_max_edge: 256, preserve_metadata: false, ..auto() }).unwrap();
    assert_eq!((o.info.width, o.info.skipped), (256, false));
}

#[test]
fn auto_adaptive_unresized_is_exact_or_retained_never_lossy() {
    for q in [60u8, 95] {
        let j = jpeg(200, 120, q);
        let o = convert_native(&j, "a.jpg", &Settings { photo_max_edge: 2560, jpeg_quality: 84, min_psnr: 30.0, ..auto() }).unwrap();
        if o.info.skipped { assert!(o.bytes.is_empty()); } else {
            assert!(o.bytes.len() < j.len());
            assert_eq!(audit(&o).quality_kind, "exact_coefficients");
            same_coefficients(&j, &o.bytes).unwrap();
        }
        assert_eq!((o.info.width, o.info.height), (200, 120));
        assert!(audit(&o).actual_jpeg_quality.is_none() && audit(&o).trials.is_empty());
    }
}

#[test]
fn jpeg_quality_is_a_floor_for_explicit_and_resized_output() {
    let src = png_bytes(&DynamicImage::ImageRgb8(image::RgbImage::from_raw(96, 64, photo(96, 64)).unwrap()), CompressionType::Default, FilterType::Adaptive);
    for q in [70u8, 82, 94] {
        let o = convert_native(&src, "a.png", &Settings { photo_format: "jpg".into(), jpeg_quality: q, min_psnr: 0.0, ..auto() }).unwrap();
        let a = audit(&o);
        assert_eq!(a.actual_jpeg_quality, Some(q), "a passing selected quality is used as is: {:?}", a.trials);
        assert!(a.trials.iter().all(|t| t.quality >= q));
    }
    let j = jpeg(600, 300, 95);
    let o = convert_native(&j, "a.jpg", &Settings { photo_max_edge: 256, jpeg_quality: 84, min_psnr: 30.0, ..auto() }).unwrap();
    assert!(audit(&o).trials.iter().all(|t| t.quality >= 84));
}

#[test]
fn auto_resize_rotates_pixels_so_orientation_never_depends_on_metadata() {
    let j = insert_after_soi(&jpeg(600, 300, 95), &segment(0xe1, &exif_orientation6()));
    for preserve in [true, false] {
        let o = convert_native(&j, "r.jpg", &Settings { photo_max_edge: 256, preserve_metadata: preserve, ..auto() }).unwrap();
        assert_eq!((o.info.width, o.info.height), (128, 256), "physically upright");
        let mut d = image::ImageReader::new(std::io::Cursor::new(&o.bytes)).with_guessed_format().unwrap().into_decoder().unwrap();
        assert_eq!(d.orientation().unwrap(), image::metadata::Orientation::NoTransforms);
    }
}

#[test]
fn auto_resize_drops_and_reports_trailing_or_unknown_content() {
    let base = jpeg(600, 300, 95);
    let mut motion = base.clone(); motion.extend_from_slice(b"\0\0\0\x18ftypmp42 appended video");
    let unknown = insert_after_soi(&base, &segment(0xe9, b"VENDOR\0data"));
    let jumbf = insert_after_soi(&base, &segment(0xeb, b"JP\0\0jumb"));
    for preserve in [true, false] {
        let s = Settings { photo_max_edge: 256, preserve_metadata: preserve, ..auto() };
        for (f, what) in [(&motion, "after the JPEG end-of-image marker"), (&unknown, "unrecognized APP9"), (&jumbf, "JUMBF")] {
            let o = convert_native(f, "m.jpg", &s).unwrap();
            assert!(!o.info.skipped && o.info.width == 256, "{}", o.info.notes.join(" "));
            assert!(left_out(&o).contains(what), "{what}: {:?}", o.info.notes);
            assert!(jpeg::container_check(&o.bytes).unwrap().1.is_empty(), "nothing after EOI");
        }
        assert!(convert_native(&base[..base.len() - 40], "t.jpg", &s).is_err(), "truncated input is an error");
    }
    // PNG: data after IEND and unknown chunks are dropped and reported.
    let im = DynamicImage::ImageRgb8(image::RgbImage::from_raw(600, 300, photo(600, 300)).unwrap());
    let mut p = png_bytes(&im, CompressionType::Default, FilterType::Adaptive); p.extend_from_slice(b"trailer");
    let o = convert_native(&p, "p.png", &Settings { photo_max_edge: 256, ..auto() }).unwrap();
    assert!(!o.info.skipped && o.info.width == 256);
    assert!(left_out(&o).contains("after the PNG IEND chunk"), "{:?}", o.info.notes);
}

#[test]
fn exact_route_carries_position_independent_data_after_eoi() {
    let base = jpeg(200, 150, 92);
    let xmp = segment(0xe1, &[b"http://ns.adobe.com/xap/1.0/\0".as_slice(), br#"<x:xmpmeta><rdf:Description GCamera:MotionPhoto="1"/></x:xmpmeta>"#].concat());
    let video = b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom\0\0\0\x08free".to_vec();
    let cases = [
        ([base.clone(), vec![0; 2048]].concat(), vec![0u8; 2048], "padding after EOI"),
        ([base.clone(), jpeg::tests::sef_trailer()].concat(), jpeg::tests::sef_trailer(), "Samsung SEF trailer after EOI"),
        ([insert_after_soi(&base, &xmp), video.clone()].concat(), video.clone(), "motion-photo video after EOI"),
    ];
    for (src, trailer, kind) in &cases {
        let o = convert_native(src, "t.jpg", &auto()).unwrap();
        assert!(!o.info.skipped, "{kind}: {}", o.info.notes.join(" "));
        assert_eq!(audit(&o).quality_kind, "exact_coefficients");
        assert!(o.bytes.len() < src.len() && o.bytes.ends_with(trailer), "{kind}");
        assert!(o.info.notes.iter().any(|n| n.contains(kind)), "{kind}: {:?}", o.info.notes);
        same_coefficients(src, &o.bytes).unwrap();
    }
    // Metadata removal: padding is harmless; a SEF trailer (metadata) or a
    // motion-photo video (located through the removed XMP) is not removed or
    // kept consistent, so the exact result is delivered with its metadata and
    // the reason, instead of discarding the lossless gain.
    let off = Settings { preserve_metadata: false, ..auto() };
    assert!(!convert_native(&cases[0].0, "t.jpg", &off).unwrap().info.skipped);
    for (src, trailer, _) in &cases[1..] {
        let o = convert_native(src, "t.jpg", &off).unwrap();
        assert!(!o.info.skipped && o.bytes.ends_with(trailer), "{:?}", o.info.notes);
        assert_eq!(audit(&o).quality_kind, "exact_coefficients");
        assert!(o.info.notes.iter().any(|n| n.starts_with("Metadata preservation is off, but optional metadata was not removed") && n.contains("after the JPEG end-of-image marker")), "{:?}", o.info.notes);
    }
    // Resizing re-encodes: padding goes silently, anything else is dropped and reported.
    let big = |t: &[u8]| [jpeg(600, 300, 95), t.to_vec()].concat();
    let s = Settings { photo_max_edge: 256, ..auto() };
    let o = convert_native(&big(&[0; 64]), "t.jpg", &s).unwrap();
    assert!(!o.info.skipped && left_out(&o).is_empty());
    let o = convert_native(&big(&jpeg::tests::sef_trailer()), "t.jpg", &s).unwrap();
    assert!(!o.info.skipped && left_out(&o).contains("Samsung SEF trailer"), "{:?}", o.info.notes);
    // Motion-photo XMP that points at the dropped video is not written.
    let o = convert_native(&[insert_after_soi(&jpeg(600, 300, 95), &xmp), video.clone()].concat(), "t.jpg", &s).unwrap();
    assert!(!o.info.skipped && crate::photo::jpeg_xmp(&o.bytes).is_none(), "{:?}", o.info.notes);
    assert!(left_out(&o).contains("motion-photo video"), "{:?}", o.info.notes);
    // Unrecognized trailers are kept right after the image.
    let src = [base.clone(), b"appended".to_vec()].concat();
    let o = convert_native(&src, "t.jpg", &auto()).unwrap();
    assert!(!o.info.skipped && o.bytes.ends_with(b"appended"), "{:?}", o.info.notes);
    // MPF without a readable index cannot be updated: retained, with the reason.
    let mpf = [insert_after_soi(&base, &segment(0xe2, b"MPF\0MM\0*\0\0\0\x08\0\0")), base.clone()].concat();
    let o = convert_native(&mpf, "t.jpg", &auto()).unwrap();
    assert!(o.info.skipped && o.info.notes[0].contains("MPF"), "{:?}", o.info.notes);
}

/// A multi-picture JPEG as cameras and Ultra HDR phones write it: an APP2
/// MPF index (little-endian here) whose entries give the primary image's size
/// and the appended image's offset from the MPF TIFF header.
/// The single note listing what a re-encode left out ("" when none).
fn left_out(o: &Output) -> String { o.info.notes.iter().find(|n| n.starts_with("Left out of the new file:")).cloned().unwrap_or_default() }

/// Same quantized coefficients, frame and kept segments, whatever the coding process.
fn same_coefficients(a: &[u8], b: &[u8]) -> std::result::Result<(), OptError> { jpeg::coef::verify(a, &jpeg::coef::decode(a)?, b) }

fn with_mpf(primary: &[u8], aux: &[u8]) -> Vec<u8> {
    let mut t = b"II*\0\x08\0\0\0".to_vec();
    t.extend_from_slice(&3u16.to_le_bytes());
    for (tag, typ, count, val) in [(0xb000u16, 7u16, 4u32, u32::from_le_bytes(*b"0100")), (0xb001, 4, 1, 2), (0xb002, 7, 32, 50)] {
        t.extend_from_slice(&tag.to_le_bytes()); t.extend_from_slice(&typ.to_le_bytes());
        t.extend_from_slice(&count.to_le_bytes()); t.extend_from_slice(&val.to_le_bytes());
    }
    t.extend_from_slice(&[0; 4]);
    assert_eq!(t.len(), 50);
    let seg_len = 2 + 2 + 4 + t.len() + 32;
    let total = primary.len() + seg_len;
    for (attr, size, off) in [(0x2003_0000u32, total as u32, 0u32), (0, aux.len() as u32, (total - 10) as u32)] {
        t.extend_from_slice(&attr.to_le_bytes()); t.extend_from_slice(&size.to_le_bytes());
        t.extend_from_slice(&off.to_le_bytes()); t.extend_from_slice(&[0; 4]);
    }
    let seg = segment(0xe2, &[b"MPF\0".as_slice(), &t].concat());
    assert_eq!(seg.len(), seg_len);
    [insert_after_soi(primary, &seg), aux.to_vec()].concat()
}

#[test]
fn exact_route_updates_mpf_offsets_for_multi_picture_jpegs() {
    let aux = jpeg(64, 48, 80);
    let src = with_mpf(&jpeg(200, 150, 92), &aux);
    assert!(crate::gainmap::jpeg_aux(&src).multi_picture);
    let o = convert_native(&src, "m.jpg", &auto()).unwrap();
    assert!(!o.info.skipped, "{:?}", o.info.notes);
    assert_eq!(audit(&o).quality_kind, "exact_coefficients");
    assert!(o.bytes.len() < src.len() && o.bytes.ends_with(&aux));
    same_coefficients(&src, &o.bytes).unwrap();
    // Read the rewritten entries back: primary size and aux offset match the new layout.
    let at = o.bytes.windows(4).position(|w| w == b"MPF\0").unwrap();
    let e = at + 4 + 50;
    let rd = |p: usize| u32::from_le_bytes(o.bytes[p..p + 4].try_into().unwrap()) as usize;
    let primary = o.bytes.len() - aux.len();
    assert_eq!(rd(e + 4), primary);
    assert_eq!(at + 4 + rd(e + 16 + 8), primary, "aux offset points at the appended image");
    assert_eq!(rd(e + 16 + 4), aux.len());
}

#[test]
fn auto_converts_formats_without_a_format_preserving_path() {
    // TIFF (like HEIF) is converted, not retained: lossless PNG, at original
    // size and with a cap, even when the result is larger.
    let im = DynamicImage::ImageRgb8(image::RgbImage::from_raw(300, 200, photo(300, 200)).unwrap());
    let mut tiff = Vec::new();
    im.write_to(&mut Cursor::new(&mut tiff), image::ImageFormat::Tiff).unwrap();
    for (edge, size) in [(0u32, (300, 200)), (1920, (300, 200)), (150, (150, 100))] {
        let o = convert_native(&tiff, "a.tif", &Settings { photo_max_edge: edge, ..auto() }).unwrap();
        assert!(!o.info.skipped && !o.bytes.is_empty(), "{:?}", o.info.notes);
        assert_eq!((o.info.extension.as_str(), o.info.width, o.info.height), ("png", size.0, size.1));
        assert!(o.info.notes[0].starts_with("Auto converts TIFF to lossless PNG"));
        assert_eq!(audit(&o).source_format, "TIFF");
        if edge != 150 { assert_eq!(image::load_from_memory(&o.bytes).unwrap().to_rgb8().as_raw(), im.as_bytes()); }
    }
    // The HEIF target: JPEG through the guarded search, PNG when transparent.
    let plan = crate::photo::Plan { target: "auto", orient: true, intent: "optimize_exact" };
    let opaque = png_bytes(&im, CompressionType::Default, FilterType::Adaptive);
    let o = crate::photo::transform(&opaque, "png", &auto(), &plan, &mut |_| {}, None).unwrap();
    assert_eq!((o.info.extension.as_str(), audit(&o).quality_kind.as_str()), ("jpg", "perceptual_checked"));
    let mut rgba = im.to_rgba8();
    for (i, p) in rgba.pixels_mut().enumerate() { p[3] = (i % 256) as u8; }
    let alpha = png_bytes(&DynamicImage::ImageRgba8(rgba), CompressionType::Default, FilterType::Adaptive);
    let o = crate::photo::transform(&alpha, "png", &auto(), &plan, &mut |_| {}, None).unwrap();
    assert_eq!(o.info.extension, "png");
}

#[test]
fn auto_resize_never_writes_a_larger_file() {
    // A heavily compressed small JPEG re-encoded at quality 95 is larger.
    let j = jpeg(600, 300, 8);
    let o = convert_native(&j, "s.jpg", &Settings { photo_max_edge: 590, jpeg_quality: 95, min_psnr: 0.0, ..auto() }).unwrap();
    assert!(o.info.skipped && o.bytes.is_empty());
    assert_eq!(audit(&o).reason_code, "no_size_benefit");
    assert!(!audit(&o).trials.is_empty(), "the quality trials behind the rejected candidate stay in the audit");
}

#[test]
fn metadata_off_removes_optional_metadata_in_exact_mode() {
    let xmp = segment(0xe1, b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta/>");
    let com = segment(0xfe, b"camera serial 123");
    let j = insert_after_soi(&insert_after_soi(&insert_after_soi(&jpeg(96, 64, 92), &com), &xmp), &segment(0xe1, &exif_orientation6()));
    let on = convert_native(&j, "a.jpg", &auto()).unwrap();
    assert!(on.bytes.windows(17).any(|w| w == b"camera serial 123"), "kept when preservation is on");
    let off = convert_native(&j, "a.jpg", &Settings { preserve_metadata: false, ..auto() }).unwrap();
    let a = audit(&off);
    assert_eq!((a.quality_kind.as_str(), a.metadata_status.as_str()), ("exact_coefficients", "optional_metadata_removed"));
    assert!(!off.bytes.windows(17).any(|w| w == b"camera serial 123"));
    assert!(!off.bytes.windows(9).any(|w| w == b"xmpmeta/>"));
    assert!(off.bytes.len() < on.bytes.len());
    assert_eq!(image::load_from_memory(&j).unwrap().as_bytes(), image::load_from_memory(&off.bytes).unwrap().as_bytes());
    let mut d = image::ImageReader::new(std::io::Cursor::new(&off.bytes)).with_guessed_format().unwrap().into_decoder().unwrap();
    assert_eq!(d.orientation().unwrap().to_exif(), 6, "display orientation kept");
    // Metadata after the scan: the transcoder moves it into the header, where
    // it is removed like any other optional segment.
    let late = insert_before_eoi(&j, &segment(0xfe, b"late serial 456"));
    let off = convert_native(&late, "a.jpg", &Settings { preserve_metadata: false, ..auto() }).unwrap();
    assert!(!off.info.skipped, "{:?}", off.info.notes);
    assert!(!off.bytes.windows(15).any(|w| w == b"late serial 456"));
    assert_eq!(audit(&off).metadata_status, "optional_metadata_removed");
    // PNG text chunks are removed; samples stay identical. Works even when
    // the image data itself cannot be compressed further.
    let im = DynamicImage::ImageRgb8(image::RgbImage::from_raw(40, 30, photo(40, 30)).unwrap());
    let p = png::tests::make_png(40, 30, 8, 2, im.as_bytes(), &[(b"tEXt", b"GPS\0 51.5N 0.1W".to_vec())]);
    let once = convert_native(&p, "a.png", &auto()).unwrap();
    let base = if once.info.skipped { p.clone() } else { once.bytes.clone() };
    let off = convert_native(&base, "a.png", &Settings { preserve_metadata: false, ..auto() }).unwrap();
    assert!(!off.info.skipped);
    assert!(!off.bytes.windows(3).any(|w| w == b"GPS"));
    assert_eq!(image::load_from_memory(&off.bytes).unwrap().as_bytes(), im.as_bytes());
}

#[test]
fn explicit_png_uses_the_existing_single_pass_encoder() {
    let src = png_bytes(&DynamicImage::ImageRgb8(image::RgbImage::from_raw(64, 40, photo(64, 40)).unwrap()), CompressionType::Fast, FilterType::NoFilter);
    let o = convert_native(&src, "a.png", &Settings { photo_format: "png".into(), ..auto() }).unwrap();
    assert_eq!(audit(&o).method, "png_encoder");
}

#[test]
fn explicit_conversions_keep_existing_semantics() {
    // q=100 searches only 100.
    let src = png_bytes(&DynamicImage::ImageRgb8(image::RgbImage::from_raw(64, 40, photo(64, 40)).unwrap()), CompressionType::Default, FilterType::Adaptive);
    let o = convert_native(&src, "a.png", &Settings { photo_format: "jpg".into(), jpeg_quality: 100, ..auto() }).unwrap();
    let a = audit(&o);
    assert_eq!(a.actual_jpeg_quality, Some(100));
    assert!(a.trials.iter().all(|t| t.quality == 100));
    assert_eq!(a.intent, "explicit_transform");
    // Transparent input to JPEG is composited onto white, with a note.
    let rgba = png_bytes(&DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(8, 8, image::Rgba([1, 2, 3, 100]))), CompressionType::Default, FilterType::Adaptive);
    let o = convert_native(&rgba, "t.png", &Settings { photo_format: "jpg".into(), ..auto() }).unwrap();
    assert_eq!(o.info.extension, "jpg");
    assert!(o.info.notes.iter().any(|n| n.contains("composited onto white")));
    let px = image::load_from_memory(&o.bytes).unwrap().to_rgb8();
    assert!(px.pixels().all(|p| p.0.iter().all(|&c| c.abs_diff(156) <= 3)), "{:?}", px.get_pixel(0, 0));
    // 16-bit PNG stays 16-bit through explicit PNG and is losslessly optimized.
    let im16 = DynamicImage::ImageLuma16(image::ImageBuffer::from_fn(50, 40, |x, y| image::Luma([(x * 1000 + y * 7) as u16])));
    let s16 = png_bytes(&im16, CompressionType::Fast, FilterType::NoFilter);
    let o = convert_native(&s16, "g.png", &Settings { photo_format: "png".into(), ..auto() }).unwrap();
    let back = image::load_from_memory(&o.bytes).unwrap();
    assert_eq!(back.color(), image::ColorType::L16);
    assert_eq!(back.as_bytes(), im16.as_bytes());
    assert_eq!(audit(&o).quality_kind, "lossless_prepared");
    // Deterministic bytes.
    let o2 = convert_native(&s16, "g.png", &Settings { photo_format: "png".into(), ..auto() }).unwrap();
    assert_eq!(o.bytes, o2.bytes);
}

#[test]
fn v04_failed_guards_at_every_quality_return_an_error() {
    // minPsnr 60 is unreachable for a textured image even at q=100.
    let src = png_bytes(&DynamicImage::ImageRgb8(image::RgbImage::from_raw(64, 64, photo(64, 64).iter().enumerate().map(|(i, &v)| v ^ ((i * 7919) % 97) as u8).collect()).unwrap()), CompressionType::Default, FilterType::Adaptive);
    let e = convert_native(&src, "a.png", &Settings { photo_format: "jpg".into(), min_psnr: 60.0, jpeg_quality: 90, ..auto() }).err().unwrap();
    assert!(e.contains("Quality guard"), "{e}");
}

#[test]
fn independent_verifier_rejects_tampered_candidates() {
    let src = jpeg(64, 48, 90);
    let opt = jpeg::optimize(&src).unwrap().bytes;
    assert!(verify::independent_equal(&src, &opt).is_ok());
    // Re-encode at a different quality: valid JPEG, different pixels.
    let other = jpeg(64, 48, 89);
    assert!(verify::independent_equal(&src, &other).is_err());
    // Same pixels but an EXIF payload added: metadata mismatch is detected.
    let with_exif = insert_after_soi(&opt, &segment(0xe1, &exif_orientation6()));
    assert!(verify::independent_equal(&src, &with_exif).is_err());
}

fn with_jfif_density(mut j: Vec<u8>, units: u8, x: u16, y: u16) -> Vec<u8> {
    assert_eq!(&j[6..11], b"JFIF\0");
    j[13] = units; j[14..16].copy_from_slice(&x.to_be_bytes()); j[16..18].copy_from_slice(&y.to_be_bytes());
    j
}
fn insert_before_eoi(j: &[u8], seg: &[u8]) -> Vec<u8> { let mut o = j[..j.len() - 2].to_vec(); o.extend_from_slice(seg); o.extend_from_slice(&[0xff, 0xd9]); o }
fn png_with(w: u32, h: u32, extra: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    png::tests::make_png(w, h, 8, 2, &photo(w, h), extra)
}

#[test]
fn auto_resize_inspects_metadata_after_the_first_scan() {
    let base = jpeg(600, 300, 95);
    let xmp_late = insert_before_eoi(&base, &segment(0xe1, b"http://ns.adobe.com/xap/1.0/\0<x/>"));
    let o = convert_native(&xmp_late, "l.jpg", &Settings { photo_max_edge: 256, ..auto() }).unwrap();
    assert!(!o.info.skipped);
    assert!(left_out(&o).contains("XMP after the first scan"), "{:?}", o.info.notes);
    // Unknown segments between/after scans are reported even with preservation off.
    let unknown_late = insert_before_eoi(&base, &segment(0xe9, b"VENDOR\0x"));
    let o = convert_native(&unknown_late, "u.jpg", &Settings { photo_max_edge: 256, preserve_metadata: false, ..auto() }).unwrap();
    assert!(!o.info.skipped);
    assert!(left_out(&o).contains("APP9"), "{:?}", o.info.notes);
}

#[test]
fn auto_resize_png_uses_a_conservative_chunk_allowlist() {
    for (k, v) in [(b"sCAL", b"\x010.5\x000.5".to_vec()), (b"oFFs", vec![0; 9]), (b"bKGD", vec![0, 1, 0, 2, 0, 3]), (b"sBIT", vec![8, 8, 8]), (b"pHYs", [0, 0, 11, 196, 0, 0, 5, 226, 1].to_vec())] {
        let p = png_with(600, 300, &[(k, v)]);
        for preserve in [true, false] {
            let o = convert_native(&p, "c.png", &Settings { photo_max_edge: 256, preserve_metadata: preserve, ..auto() }).unwrap();
            let name = String::from_utf8_lossy(k).into_owned();
            if k == b"pHYs" {
                // Non-square pixels: both axes rescaled and carried.
                assert!(!o.info.skipped);
                let (c, _) = png_chunks(&o.bytes).unwrap();
                let (_, (a, b)) = c.into_iter().find(|(k, _)| k == b"pHYs").expect("pHYs carried");
                assert_eq!(&o.bytes[a..b], &[0, 0, 5, 5, 0, 0, 2, 131, 1], "3012×1506 px/m scaled by 256/600 → 1285×643");
            } else {
                assert!(!o.info.skipped, "{name}");
                assert!(left_out(&o).contains(&name), "{:?}", o.info.notes);
            }
        }
    }
    // Square pHYs (3780 px/m = 96 dpi) is rescaled so the physical size is
    // unchanged. (The fixture also has a tEXt chunk, so preservation is off.)
    let p = png_with(600, 300, &[(b"pHYs", [0, 0, 14, 196, 0, 0, 14, 196, 1].to_vec())]);
    let o = convert_native(&p, "d.png", &Settings { photo_max_edge: 256, preserve_metadata: false, ..auto() }).unwrap();
    assert_eq!((o.info.width, o.info.skipped), (256, false), "{:?}", o.info.notes);
    let parsed = png::chunks::parse(&o.bytes).unwrap();
    let c = parsed.chunks.iter().find(|c| &c.kind == b"pHYs").expect("pHYs carried");
    let d = &o.bytes[c.data.0..c.data.1];
    assert_eq!((u32::from_be_bytes([d[0], d[1], d[2], d[3]]), u32::from_be_bytes([d[4], d[5], d[6], d[7]]), d[8]), (1613, 1613, 1));
}

#[test]
fn auto_resize_jpeg_keeps_physical_density_and_refuses_lossy_metadata_cases() {
    let j = with_jfif_density(jpeg(600, 300, 95), 1, 300, 300);
    let o = convert_native(&j, "d.jpg", &Settings { photo_max_edge: 256, ..auto() }).unwrap();
    assert!(!o.info.skipped);
    let f = jfif(&o.bytes).unwrap();
    assert_eq!((f.units, f.x, f.y), (1, 128, 128));
    // Non-square pixel aspect and anisotropic density are carried per axis.
    for (u, x, y, ex, ey) in [(0u8, 1u16, 2u16, 1u16, 2u16), (1, 300, 200, 128, 85)] {
        let o = convert_native(&with_jfif_density(jpeg(600, 300, 95), u, x, y), "n.jpg", &Settings { photo_max_edge: 256, ..auto() }).unwrap();
        assert!(!o.info.skipped, "{:?}", o.info.notes);
        let f = jfif(&o.bytes).unwrap();
        assert_eq!((f.units, f.x, f.y), (u, ex, ey));
    }
    // XMP cannot be updated when pixels are rotated upright: omitted with a note.
    let j = insert_after_soi(&insert_after_soi(&jpeg(600, 300, 95), &segment(0xe1, b"http://ns.adobe.com/xap/1.0/\0<x/>")), &segment(0xe1, &exif_orientation6()));
    let o = convert_native(&j, "x.jpg", &Settings { photo_max_edge: 256, ..auto() }).unwrap();
    assert_eq!((o.info.width, o.info.height, o.info.skipped), (128, 256, false));
    assert!(crate::photo::jpeg_xmp(&o.bytes).is_none() && o.info.notes.iter().any(|n| n.starts_with("XMP omitted")), "{:?}", o.info.notes);
    let o = convert_native(&j, "x.jpg", &Settings { photo_max_edge: 256, preserve_metadata: false, ..auto() }).unwrap();
    assert_eq!((o.info.width, o.info.height, o.info.skipped), (128, 256, false));
}

fn exif_tiff_of(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut d = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().unwrap().into_decoder().unwrap();
    d.exif_metadata().unwrap().map(|mut v| { if v.starts_with(b"Exif\0\0") { v.drain(..6); } v })
}
fn with_exif(j: &[u8], tiff: &[u8]) -> Vec<u8> { insert_after_soi(j, &segment(0xe1, &[b"Exif\0\0".as_slice(), tiff].concat())) }

#[test]
fn resize_updates_exif_dimensions_resolution_and_subject_coordinates() {
    use exif::tests::{build, long, rational, short};
    let le = false;
    let tiff = build(le,
        &[(0x0112, 3, short(le, &[6])), (0x011a, 5, rational(le, 300, 1)), (0x011b, 5, rational(le, 300, 1))],
        &[(0xa002, 4, long(le, 600)), (0xa003, 3, short(le, &[300])), (0x9214, 3, short(le, &[300, 150, 60, 40]))]);
    let j = with_exif(&jpeg(600, 300, 95), &tiff);
    for fmt in ["auto", "jpg", "png"] {
        let o = convert_native(&j, "e.jpg", &Settings { photo_format: fmt.into(), photo_max_edge: 256, ..auto() }).unwrap();
        assert!(!o.info.skipped, "{fmt}: {:?}", o.info.notes);
        assert_eq!((o.info.width, o.info.height), (128, 256));
        let v = exif::tests::read(&exif_tiff_of(&o.bytes).expect("EXIF carried"));
        assert_eq!(v[&0x0112], vec![1], "{fmt}");
        assert_eq!((v[&0xa002][0], v[&0xa003][0]), (128, 256), "{fmt}");
        // 300 dpi over 600 px → 128 dpi over 256 px: same physical size.
        assert_eq!((v[&0x011a].clone(), v[&0x011b].clone()), (vec![128, 1], vec![128, 1]), "{fmt}");
        // Stored (300,150) under orientation 6 is upright (149,300); scaled by 128/300, 256/600.
        let sa = &v[&0x9214];
        assert!((sa[0] as i64 - 64).abs() <= 1 && (sa[1] as i64 - 128).abs() <= 1, "{fmt}: {sa:?}");
        assert_eq!((sa[2], sa[3]), (17, 26), "{fmt}: width/height swapped for the rotation");
        assert!(o.info.notes.iter().any(|n| n.starts_with("EXIF geometry updated")), "{fmt}");
    }
}

#[test]
fn exif_or_xmp_geometry_that_cannot_be_updated_is_never_written() {
    use exif::tests::{build, short};
    let le = true;
    // XResolution stored as SHORT: not a layout the updater accepts.
    let j = with_exif(&jpeg(600, 300, 95), &build(le, &[(0x011a, 3, short(le, &[300]))], &[]));
    let o = convert_native(&j, "e.jpg", &Settings { photo_max_edge: 256, ..auto() }).unwrap();
    assert!(!o.info.skipped && exif_tiff_of(&o.bytes).is_none(), "Auto omits EXIF it cannot update, like an explicit conversion");
    assert!(o.info.notes.iter().any(|n| n.starts_with("EXIF omitted")));
    let o = convert_native(&j, "e.jpg", &Settings { photo_max_edge: 256, preserve_metadata: false, ..auto() }).unwrap();
    assert!(!o.info.skipped && exif_tiff_of(&o.bytes).is_none());
    let o = convert_native(&j, "e.jpg", &Settings { photo_format: "jpg".into(), photo_max_edge: 256, ..auto() }).unwrap();
    assert!(exif_tiff_of(&o.bytes).is_none(), "explicit conversion omits EXIF it cannot update");
    assert!(o.info.notes.iter().any(|n| n.starts_with("EXIF omitted")));
    // XMP carrying dimensions.
    let x = insert_after_soi(&jpeg(600, 300, 95), &segment(0xe1, b"http://ns.adobe.com/xap/1.0/\0<x tiff:ImageWidth=\"600\"/>"));
    let o = convert_native(&x, "x.jpg", &Settings { photo_max_edge: 256, ..auto() }).unwrap();
    assert!(!o.info.skipped && crate::photo::jpeg_xmp(&o.bytes).is_none());
    let o = convert_native(&x, "x.jpg", &Settings { photo_format: "jpg".into(), photo_max_edge: 256, ..auto() }).unwrap();
    assert!(crate::photo::jpeg_xmp(&o.bytes).is_none());
    assert!(o.info.notes.iter().any(|n| n.starts_with("XMP omitted")));
    // Unresized explicit conversion keeps such XMP.
    let o = convert_native(&x, "x.jpg", &Settings { photo_format: "jpg".into(), ..auto() }).unwrap();
    assert!(crate::photo::jpeg_xmp(&o.bytes).is_some());
}

fn webp(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut out).write_image(&photo(w, h), w, h, ExtendedColorType::Rgb8).unwrap();
    out
}
fn add_riff_chunk(b: &[u8], k: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut o = b.to_vec();
    o.extend_from_slice(k);
    o.extend_from_slice(&(data.len() as u32).to_le_bytes());
    o.extend_from_slice(data);
    if data.len() % 2 == 1 { o.push(0); }
    let n = (o.len() - 8) as u32;
    o[4..8].copy_from_slice(&n.to_le_bytes());
    o
}

#[test]
fn auto_resize_webp_uses_a_strict_chunk_allowlist() {
    let s = Settings { photo_max_edge: 128, ..auto() };
    let base = webp(300, 200);
    let o = convert_native(&base, "a.webp", &s).unwrap();
    assert!(!o.info.skipped, "{:?}", o.info.notes);
    assert_eq!(o.info.extension, "webp");
    // An application-specific chunk cannot be carried: dropped and reported.
    let app = add_riff_chunk(&base, b"ABCD", b"app");
    let o = convert_native(&app, "a.webp", &s).unwrap();
    assert!(!o.info.skipped);
    assert!(left_out(&o).contains("ABCD"), "{:?}", o.info.notes);
    // XMP is reported only while preservation is on.
    let xmp = add_riff_chunk(&base, b"XMP ", b"<x/>");
    let o = convert_native(&xmp, "a.webp", &s).unwrap();
    assert!(!o.info.skipped && left_out(&o).contains("XMP"));
    let o = convert_native(&xmp, "a.webp", &Settings { preserve_metadata: false, ..s.clone() }).unwrap();
    assert!(!o.info.skipped && left_out(&o).is_empty(), "{:?}", o.info.notes);
    // Animation is a different image: retained.
    let anim = add_riff_chunk(&base, b"ANIM", &[0; 6]);
    assert_eq!(audit(&convert_native(&anim, "a.webp", &s).unwrap()).reason_code, "animated");
    // Data after the container is dropped; a chunk running past it is an error.
    let mut tail = base.clone();
    tail.extend_from_slice(b"trailer");
    let o = convert_native(&tail, "a.webp", &s).unwrap();
    assert!(!o.info.skipped && left_out(&o).contains("after the WebP container"), "{:?}", o.info.notes);
    let mut bad = add_riff_chunk(&base, b"ABCD", b"app");
    let at = base.len() + 4;
    bad[at..at + 4].copy_from_slice(&1000u32.to_le_bytes());
    assert!(convert_native(&bad, "a.webp", &s).is_err());
}

fn fix_png_crcs(m: &mut [u8]) {
    let mut p = 8usize;
    while p + 12 <= m.len() {
        let n = u32::from_be_bytes([m[p], m[p + 1], m[p + 2], m[p + 3]]) as usize;
        let Some(end) = (p + 8).checked_add(n).filter(|&e| e + 4 <= m.len()) else { break };
        let c = png::chunks::crc32(&[&m[p + 4..end]]);
        m[end..end + 4].copy_from_slice(&c.to_be_bytes());
        p = end + 4;
    }
}

/// Deterministic mutation testing of every in-house parser: corrupted,
/// truncated and spliced inputs must produce Ok or Err, never a panic (a
/// panic aborts the WASM worker). Not a substitute for coverage-guided
/// fuzzing, which remains a follow-up.
#[test]
fn mutated_inputs_never_panic() {
    use exif::tests::{build, long, rational, short};
    let mut s = 0x9e3779b97f4a7c15u64;
    let mut next = move || { s ^= s << 13; s ^= s >> 7; s ^= s << 17; s };
    let le = true;
    let tiff = build(le, &[(0x0112, 3, short(le, &[6])), (0x011a, 5, rational(le, 72, 1)), (0x011b, 5, rational(le, 72, 1))],
        &[(0xa002, 4, long(le, 64)), (0xa003, 3, short(le, &[48])), (0x9214, 3, short(le, &[3, 4, 5, 6]))]);
    let j = with_exif(&insert_after_soi(&jpeg(64, 48, 90), &segment(0xe1, b"http://ns.adobe.com/xap/1.0/\0<x/>")), &tiff);
    let p = png_with(40, 30, &[(b"pHYs", [2835u32.to_be_bytes(), 2835u32.to_be_bytes()].concat().into_iter().chain([1u8]).collect()), (b"tEXt", b"k\0v".to_vec())]);
    let w = add_riff_chunk(&webp(40, 30), b"EXIF", &tiff);
    let settings = [auto(), Settings { photo_max_edge: 24, ..auto() }, Settings { photo_max_edge: 24, preserve_metadata: false, ..auto() },
        Settings { preserve_metadata: false, ..compact() }];
    for (name, base) in [("a.jpg", &j), ("a.png", &p), ("a.webp", &w)] {
        let mut outcomes = [0u32; 3];
        for round in 0..400 {
            let mut m = base.clone();
            match next() % 4 {
                0 => for _ in 0..1 + next() % 8 { let i = (next() as usize) % m.len(); m[i] = next() as u8; },
                1 => { let n = (next() as usize) % m.len(); m.truncate(n.max(1)); }
                2 => { let i = (next() as usize) % m.len(); let n = 1 + (next() as usize) % 16; let ins: Vec<u8> = (0..n).map(|_| next() as u8).collect(); m.splice(i..i, ins); }
                _ => { let i = (next() as usize) % m.len(); let n = 1 + (next() as usize) % 32; m.drain(i..(i + n).min(m.len())); }
            }
            // PNG: repair chunk CRCs half of the time so that corrupted
            // payloads reach the inflater, filters and chunk policy.
            if name == "a.png" && round % 2 == 0 { fix_png_crcs(&mut m); }
            let _ = jpeg::container_check(&m);
            let _ = jpeg::parse(&m);
            let _ = png::chunks::parse(&m);
            let _ = webp_chunks(&m);
            let _ = strip::jpeg(&m, 6);
            let _ = strip::png(&m, 6);
            match convert_native(&m, name, &settings[round % settings.len()]) {
                Ok(o) if o.info.skipped => outcomes[1] += 1,
                Ok(_) => outcomes[0] += 1,
                Err(_) => outcomes[2] += 1,
            }
        }
        println!("{name}: encoded {} / retained {} / error {}", outcomes[0], outcomes[1], outcomes[2]);
        // The mutations must reach the deeper paths, not only the front door.
        assert!(outcomes[0] + outcomes[1] >= 25, "{name}: {outcomes:?}");
    }
    for _ in 0..5000 {
        let mut t = tiff.clone();
        for _ in 0..1 + next() % 6 { let i = (next() as usize) % t.len(); t[i] = next() as u8; }
        if next() % 3 == 0 { let n = (next() as usize) % t.len(); t.truncate(n); }
        let g = exif::Geometry { stored_w: 1 + (next() % 9000) as u32, stored_h: 1 + (next() % 9000) as u32, transform: if next() % 5 == 0 { None } else { Some((next() % 9) as u8) }, out_w: 1 + (next() % 3000) as u32, out_h: 1 + (next() % 3000) as u32 };
        let _ = exif::update(&mut t, &g);
    }
}

/// Resize-then-orient (what `Source::prepare` does) against the previous
/// orient-then-resize, for every EXIF orientation and 8/16-bit, opaque and
/// transparent layouts. Orientation 1 is bit-identical; other orientations
/// run the separable passes in a different order or direction relative to
/// the upright image and may differ by at most one code value per sample.
#[test]
fn resize_then_orient_matches_orient_then_resize_within_one_code_value() {
    use image::metadata::Orientation;
    let (w, h) = (61u32, 37u32);
    let p8 = photo(w, h);
    let rgba8: Vec<u8> = p8.chunks(3).enumerate().flat_map(|(i, c)| [c[0], c[1], c[2], if i % 7 == 0 { 0 } else { (i * 37 % 256) as u8 }]).collect();
    let rgba16: Vec<u16> = rgba8.iter().enumerate().map(|(i, &v)| u16::from(v) * 257 ^ (i as u16 & 0x3f)).collect();
    let la16: Vec<u16> = rgba16.chunks(4).flat_map(|c| [c[0], c[3]]).collect();
    let images = [
        DynamicImage::ImageRgb8(image::RgbImage::from_raw(w, h, p8.clone()).unwrap()),
        DynamicImage::ImageRgba8(image::RgbaImage::from_raw(w, h, rgba8).unwrap()),
        DynamicImage::ImageRgba16(image::ImageBuffer::from_raw(w, h, rgba16).unwrap()),
        DynamicImage::ImageLumaA16(image::ImageBuffer::from_raw(w, h, la16).unwrap()),
    ];
    let mut differing = 0usize;
    let mut total = 0usize;
    for im in &images {
        for o in 1..=8u8 {
            let orientation = Orientation::from_exif(o).unwrap();
            let upright = if o >= 5 { (h, w) } else { (w, h) };
            let (nw, nh) = crate::dimensions(upright.0, upright.1, 23);
            let mut src = crate::photo::Source { image: im.clone(), exif: None, icc: None, xmp: None, notes: vec![], losses: vec![], heic: false, transform: Some(o), pending: orientation };
            src.prepare(nw, nh);
            let mut reference = im.clone();
            reference.apply_orientation(orientation);
            let reference = reference.resize_exact(nw, nh, image::imageops::FilterType::Lanczos3);
            assert_eq!((src.image.width(), src.image.height()), (nw, nh));
            assert_eq!(src.image.color(), reference.color());
            let (a, b): (Vec<i64>, Vec<i64>) = match (&src.image, &reference) {
                (DynamicImage::ImageRgba16(_) | DynamicImage::ImageLumaA16(_), _) => (
                    src.image.as_bytes().chunks(2).map(|c| i64::from(u16::from_ne_bytes([c[0], c[1]]))).collect(),
                    reference.as_bytes().chunks(2).map(|c| i64::from(u16::from_ne_bytes([c[0], c[1]]))).collect()),
                _ => (src.image.as_bytes().iter().map(|&v| i64::from(v)).collect(), reference.as_bytes().iter().map(|&v| i64::from(v)).collect()),
            };
            let max = a.iter().zip(&b).map(|(x, y)| (x - y).abs()).max().unwrap();
            if o == 1 { assert_eq!(a, b, "orientation 1 is bit-identical ({:?})", im.color()); }
            assert!(max <= 1, "{:?} orientation {o}: max difference {max}", im.color());
            differing += a.iter().zip(&b).filter(|(x, y)| x != y).count();
            total += a.len();
        }
    }
    println!("resize-then-orient: {differing} of {total} samples differ by one code value");
}

fn balanced() -> Settings { Settings { jpeg_quality: 85, photo_max_edge: 2560, min_psnr: 35.0, photo_fidelity: "balanced".into(), jpeg_search: "adaptive".into(), jpeg_reencode: true, ..auto() } }
fn compact() -> Settings { Settings { jpeg_quality: 75, photo_max_edge: 1920, min_psnr: 30.0, photo_fidelity: "compact".into(), jpeg_search: "adaptive".into(), jpeg_reencode: true, ..auto() } }

#[test]
fn guarded_reencode_compresses_a_jpeg_that_needs_no_resize() {
    let j = jpeg(320, 200, 97);
    let exact_len = convert_native(&j, "a.jpg", &auto()).unwrap().bytes.len();
    for (s, version) in [(balanced(), "medafold-guard-3-balanced"), (compact(), "medafold-guard-3-compact")] {
        let o = convert_native(&j, "a.jpg", &s).unwrap();
        let a = audit(&o);
        assert!(!o.info.skipped, "{:?}", o.info.notes);
        assert_eq!((o.info.width, o.info.height, o.info.extension.as_str()), (320, 200, "jpg"));
        assert_eq!((a.intent.as_str(), a.quality_kind.as_str(), a.reason_code.as_str()), ("optimize_adaptive", "perceptual_checked", "guarded_reencode_smaller"));
        assert_eq!((a.policy_version.as_deref(), a.jpeg_search.as_deref(), a.resized), (Some(version), Some("adaptive"), false));
        assert!(o.bytes.len() as f64 <= exact_len as f64 * (1.0 - policy::MIN_LOSSY_GAIN), "{} vs exact {exact_len}", o.bytes.len());
        // The accepted quality passed, every tried quality is in bounds, and
        // the metrics meet the requested PSNR.
        let q = a.actual_jpeg_quality.unwrap();
        assert!(a.trials.iter().any(|t| t.passed && t.quality == q));
        assert!(a.metrics.as_ref().unwrap().psnr.unwrap() >= s.min_psnr);
        assert!(a.trials.iter().all(|t| t.quality >= quality::Fidelity::parse(&s.photo_fidelity).unwrap().search_floor()));
        // Smallest tested passing candidate (trial bytes of passing candidates are after Huffman optimization).
        let min_pass = a.trials.iter().filter(|t| t.passed).map(|t| t.bytes).min().unwrap();
        assert_eq!(a.trials.iter().find(|t| t.quality == q).unwrap().bytes, min_pass);
        assert!(image::load_from_memory(&o.bytes).is_ok());
        // Deterministic.
        assert_eq!(convert_native(&j, "a.jpg", &s).unwrap().bytes, o.bytes);
    }
}

#[test]
fn adaptive_search_goes_below_the_starting_estimate() {
    let j = jpeg(320, 200, 97);
    let o = convert_native(&j, "a.jpg", &Settings { jpeg_quality: 95, ..compact() }).unwrap();
    let a = audit(&o);
    assert!(a.actual_jpeg_quality.unwrap() < 95, "{:?}", a.trials);
    assert!(a.trials.iter().any(|t| t.quality < 95));
    // Explicit JPEG output uses the same modes.
    let src = png_bytes(&DynamicImage::ImageRgb8(image::RgbImage::from_raw(96, 64, photo(96, 64)).unwrap()), CompressionType::Default, FilterType::Adaptive);
    let o = convert_native(&src, "a.png", &Settings { photo_format: "jpg".into(), jpeg_quality: 95, min_psnr: 30.0, photo_fidelity: "compact".into(), jpeg_search: "adaptive".into(), ..auto() }).unwrap();
    assert!(audit(&o).actual_jpeg_quality.unwrap() < 95);
    assert_eq!(audit(&o).intent, "explicit_transform");
}

#[test]
fn guarded_reencode_keeps_the_exact_result_without_a_meaningful_gain() {
    // A heavily compressed JPEG: a re-encode that passes the guards is not
    // 5 % smaller than the exact (Huffman-optimized) result.
    let j = jpeg(320, 200, 20);
    let exact = convert_native(&j, "a.jpg", &auto()).unwrap();
    let o = convert_native(&j, "a.jpg", &balanced()).unwrap();
    assert_eq!(o.bytes, exact.bytes, "{:?}", o.info.notes);
    assert_eq!(audit(&o).quality_kind, exact_kind(&exact));
    assert!(o.info.notes.iter().any(|n| n.starts_with("Guarded re-encode")), "{:?}", o.info.notes);
}
fn exact_kind(o: &Output) -> String { audit(o).quality_kind.clone() }

#[test]
fn guarded_reencode_respects_the_container_gate_and_other_formats() {
    // IPTC cannot be carried: the re-encode proceeds and reports it.
    let j = insert_after_soi(&jpeg(320, 200, 97), &segment(0xed, b"Photoshop 3.0\0IPTC"));
    let o = convert_native(&j, "a.jpg", &balanced()).unwrap();
    assert_eq!(audit(&o).reason_code, "guarded_reencode_smaller");
    assert!(left_out(&o).contains("IPTC/Photoshop"), "{:?}", o.info.notes);
    // Appended data (motion photo) is dropped and reported too.
    let mut motion = jpeg(320, 200, 97); motion.extend_from_slice(b"\0\0\0\x18ftypmp42 appended video");
    let o = convert_native(&motion, "m.jpg", &balanced()).unwrap();
    assert_eq!(audit(&o).reason_code, "guarded_reencode_smaller");
    assert!(left_out(&o).contains("after the JPEG end-of-image marker"), "{:?}", o.info.notes);
    // Non-square pixels are carried, not a reason to skip.
    let n = with_jfif_density(jpeg(320, 200, 97), 0, 1, 2);
    let o = convert_native(&n, "n.jpg", &balanced()).unwrap();
    assert_eq!(audit(&o).reason_code, "guarded_reencode_smaller");
    assert_eq!(jfif(&o.bytes).map(|f| (f.x, f.y)), Some((1, 2)));
    // PNG within the limit stays exact (no lossy path for PNG).
    let im = DynamicImage::ImageRgb8(image::RgbImage::from_raw(200, 120, photo(200, 120)).unwrap());
    let p = png_bytes(&im, CompressionType::Fast, FilterType::NoFilter);
    let o = convert_native(&p, "p.png", &compact()).unwrap();
    assert_eq!(audit(&o).quality_kind, "exact_samples");
    // Orientation is applied physically, as for a resize.
    let r = insert_after_soi(&jpeg(320, 200, 97), &segment(0xe1, &exif_orientation6()));
    let o = convert_native(&r, "r.jpg", &balanced()).unwrap();
    assert_eq!((o.info.width, o.info.height), (200, 320));
}

#[test]
fn invalid_policy_settings_are_rejected() {
    let j = jpeg(64, 48, 90);
    assert!(convert_native(&j, "a.jpg", &Settings { photo_fidelity: "lossless".into(), ..auto() }).is_err());
    assert!(convert_native(&j, "a.jpg", &Settings { jpeg_search: "fast".into(), ..auto() }).is_err());
}

#[test]
fn failed_searches_keep_the_full_report() {
    // Unreachable PSNR: every candidate fails. File size no longer ends the
    // search, so the whole bounded plan runs and every trial is reported.
    let j = jpeg(600, 300, 8);
    let s = Settings { photo_max_edge: 590, jpeg_quality: 95, min_psnr: 60.0, ..auto() };
    let o = convert_native(&j, "s.jpg", &s).unwrap();
    assert!(o.info.skipped && o.bytes.is_empty(), "retained, not an error");
    let a = audit(&o);
    assert_eq!(a.reason_code, "quality_guards_failed");
    let r = a.search.as_ref().expect("search report on a retained original");
    assert_eq!(r.outcome, "no_candidate_passed");
    assert_eq!((r.requested_min_psnr, r.policy_version.as_str(), r.jpeg_search.as_str()), (60.0, "medafold-guard-1", "floor"));
    assert!(r.trials.len() > 1 && r.trials.iter().all(|t| !t.passed && t.psnr.is_some() && t.detail.contains("PSNR")), "{:?}", r.trials);
    assert_eq!(r.trials.last().unwrap().quality, 100);
    // Same-size re-encode: the exact result stands, with the full report.
    let o = convert_native(&j, "s.jpg", &Settings { min_psnr: 60.0, ..balanced() }).unwrap();
    let a = audit(&o);
    assert_eq!(a.quality_kind, "exact_coefficients");
    let r = a.search.as_ref().unwrap();
    // At q100 the blocky q8 source can reach 60 dB, but that candidate is far
    // larger than the exact result.
    assert_eq!((r.outcome.as_str(), r.baseline.as_deref(), r.baseline_bytes), ("below_minimum_gain", Some("exact result"), Some(o.bytes.len() as u64)));
    assert!(r.best_bytes.unwrap() > o.bytes.len() as u64 && r.best_metrics.as_ref().unwrap().psnr.unwrap() >= 60.0, "{r:?}");
    assert_eq!((r.policy_version.as_str(), r.requested_min_psnr, r.quality_floor), ("medafold-guard-3-balanced", 60.0, 60));
    assert_eq!(r.required_saving_pct, Some(5.0));
    assert!(r.trials.iter().all(|t| t.ssim > 0.0 && t.ssim <= 1.0), "{:?}", r.trials);
    // Explicit conversions report failure as an error that lists the trials.
    let e = convert_native(&j, "s.jpg", &Settings { photo_format: "jpg".into(), photo_max_edge: 590, jpeg_quality: 95, min_psnr: 60.0, ..auto() }).err().unwrap();
    assert!(e.contains("Trials: q95") && e.contains("dB failed"), "{e}");
}

#[test]
fn search_reports_final_sizes_and_selects_the_smallest_optimized_candidate() {
    let j = jpeg(480, 320, 97);
    let o = convert_native(&j, "a.jpg", &compact()).unwrap();
    let a = audit(&o);
    assert_eq!(a.reason_code, "guarded_reencode_smaller");
    let r = a.search.as_ref().unwrap();
    assert_eq!(r.outcome, "accepted");
    let passed: Vec<_> = r.trials.iter().filter(|t| t.passed).collect();
    assert!(passed.len() > 1, "{:?}", r.trials);
    // Each passing size is the Huffman-optimized size; the output is the
    // smallest of them.
    assert!(passed.iter().all(|t| t.bytes <= t.encoder_bytes));
    assert!(passed.iter().any(|t| t.bytes < t.encoder_bytes));
    assert_eq!(o.bytes.len() as u64, passed.iter().map(|t| t.bytes).min().unwrap());
    assert_eq!(r.best_bytes, Some(o.bytes.len() as u64));
    assert_eq!((r.baseline.as_deref(), r.required_saving_pct), (Some("exact result"), Some(5.0)));
    assert_eq!(Some(r.best_quality.unwrap()), a.actual_jpeg_quality);
}

#[test]
fn adaptive_starting_estimates_below_the_policy_floor_start_at_the_floor() {
    let j = jpeg(320, 200, 97);
    let o = convert_native(&j, "a.jpg", &Settings { jpeg_quality: 10, ..compact() }).unwrap();
    let r = audit(&o).search.as_ref().unwrap();
    assert_eq!((r.selected_quality, r.start_quality, r.quality_floor), (10, 40, 40));
    assert!(r.trials.iter().all(|t| t.quality >= 40), "{:?}", r.trials);
    assert_eq!(r.trials[0].quality, 40);
    assert!(o.info.notes.iter().any(|n| n.contains("below the medafold-guard-3-compact search floor")) || audit(&o).reason_code != "guarded_reencode_smaller", "{:?}", o.info.notes);
}

/// Camera-like content (photo pattern plus deterministic sensor-like noise).
fn noisy_photo(w: u32, h: u32) -> Vec<u8> {
    let mut seed = 0x2545_f491u32;
    photo(w, h).into_iter().map(|v| {
        seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5;
        (i32::from(v) + (seed % 9) as i32 - 4).clamp(0, 255) as u8
    }).collect()
}
/// A phone-style JPEG: 4:2:0, q92, standard tables.
fn phone_jpeg(w: u32, h: u32) -> Vec<u8> {
    jpeg::encoder::encode(&noisy_photo(w, h), w, h, 3, 92, jpeg::encoder::Sampling::S420, &jpeg::encoder::Meta::default()).unwrap()
}
/// Red text-like strokes (1–2 px) on a light blue background.
fn coloured_text(w: u32, h: u32) -> Vec<u8> {
    (0..w * h).flat_map(|i| {
        let (x, y) = (i % w, i / w);
        let glyph = (y % 12 < 9) && ((x % 7 == 1) || (x % 7 == 2 && y % 12 < 3) || (y % 12 == 4 && x % 7 < 5) || ((x + y) % 11 == 0 && x % 7 < 5));
        if glyph { [200u8, 30, 30] } else { [235, 240, 255] }
    }).collect()
}
fn png_rgb(w: u32, h: u32, px: Vec<u8>) -> Vec<u8> {
    png_bytes(&DynamicImage::ImageRgb8(image::RgbImage::from_raw(w, h, px).unwrap()), CompressionType::Default, FilterType::Adaptive)
}

#[test]
fn same_size_reencode_of_a_420_phone_jpeg_uses_420_candidates() {
    let j = phone_jpeg(480, 320);
    assert_eq!(jpeg::parse(&j).unwrap().sampling(), "4:2:0");
    let exact_len = convert_native(&j, "a.jpg", &auto()).unwrap().bytes.len();
    for s in [balanced(), compact()] {
        let o = convert_native(&j, "a.jpg", &s).unwrap();
        let a = audit(&o);
        assert_eq!(a.reason_code, "guarded_reencode_smaller", "{:?} {:?}", o.info.notes, a.trials);
        assert_eq!(a.jpeg_sampling.as_deref(), Some("4:2:0"));
        assert_eq!(a.search.as_ref().unwrap().best_sampling.as_deref(), Some("4:2:0"));
        assert_eq!(jpeg::coef::decode(&o.bytes).unwrap().sampling(), "4:2:0");
        assert!(o.bytes.len() as f64 <= exact_len as f64 * (1.0 - policy::MIN_LOSSY_GAIN), "{} vs exact {exact_len}", o.bytes.len());
        assert!(a.trials.iter().all(|t| t.sampling.is_some()));
        assert!(o.info.notes.iter().any(|n| n.starts_with("Chroma subsampled 4:2:0;")), "{:?}", o.info.notes);
        assert_eq!(image::load_from_memory(&o.bytes).unwrap().to_rgb8().dimensions(), (480, 320));
    }
}

#[test]
fn coloured_text_keeps_full_resolution_chroma_and_records_the_failed_420_trials() {
    let (w, h) = (224, 144);
    let src = png_rgb(w, h, coloured_text(w, h));
    for (fid, q, psnr) in [("balanced", 85u8, 35.0), ("compact", 75, 30.0), ("strict", 90, 0.0)] {
        let s = Settings { photo_format: "jpg".into(), jpeg_quality: q, min_psnr: psnr, photo_fidelity: fid.into(), jpeg_search: "adaptive".into(), ..auto() };
        let o = convert_native(&src, "t.png", &s).unwrap();
        let a = audit(&o);
        let accepted = a.actual_jpeg_quality.unwrap();
        assert_eq!(a.jpeg_sampling.as_deref(), Some("4:4:4"), "{fid}: {:?}", a.trials);
        assert_eq!(jpeg::coef::decode(&o.bytes).unwrap().sampling(), "4:4:4");
        // A 4:2:0 candidate at or above the accepted quality failed a guard.
        assert!(a.trials.iter().any(|t| t.sampling.as_deref() == Some("4:2:0") && !t.passed && t.quality >= accepted), "{fid}: {:?}", a.trials);
        assert!(o.info.notes.iter().any(|n| n.starts_with("Chroma kept at full resolution (4:4:4)")), "{:?}", o.info.notes);
        assert!(image::load_from_memory(&o.bytes).is_ok());
    }
}

#[test]
fn grey_input_is_written_as_grayscale_without_a_sampling_choice() {
    let (w, h) = (96u32, 64u32);
    let grey: Vec<u8> = photo(w, h).chunks(3).map(|p| p[0]).collect();
    let src = png_bytes(&DynamicImage::ImageLuma8(image::GrayImage::from_raw(w, h, grey).unwrap()), CompressionType::Default, FilterType::Adaptive);
    let o = convert_native(&src, "g.png", &Settings { photo_format: "jpg".into(), min_psnr: 0.0, ..auto() }).unwrap();
    let a = audit(&o);
    assert_eq!(a.jpeg_sampling.as_deref(), Some("grayscale"));
    assert_eq!(jpeg::coef::decode(&o.bytes).unwrap().sampling(), "grayscale");
    assert!(a.trials.iter().all(|t| t.sampling.as_deref() == Some("grayscale")));
}

#[test]
fn noisy_chroma_falls_back_to_444_when_420_cannot_pass() {
    // Pixel-scale chroma noise under the strict policy at quality 100:
    // subsampling alone fails the guards, 4:4:4 near-lossless passes.
    let (w, h) = (64u32, 64u32);
    let px: Vec<u8> = (0..w * h * 3).map(|i| ((i * 47 + i / 17) % 256) as u8).collect();
    let o = convert_native(&png_rgb(w, h, px), "n.png", &Settings { photo_format: "jpg".into(), jpeg_quality: 100, min_psnr: 0.0, ..auto() }).unwrap();
    let a = audit(&o);
    assert_eq!((a.actual_jpeg_quality, a.jpeg_sampling.as_deref()), (Some(100), Some("4:4:4")), "{:?}", a.trials);
    assert!(a.trials.iter().any(|t| t.quality == 100 && t.sampling.as_deref() == Some("4:2:0") && !t.passed));
}

#[test]
fn auto_resize_keeps_animation_and_reports_undecodable_png() {
    // An unknown critical chunk makes the PNG undecodable (per the spec): an error, never a silent retain.
    let p = png_with(600, 300, &[(b"ZZZZ", b"vendor".to_vec())]);
    assert!(convert_native(&p, "c.png", &Settings { photo_max_edge: 256, ..auto() }).err().is_some_and(|e| e.contains("critical chunk")));
    // Re-encoding an animation would turn it into a still image: retained.
    let a = png_with(600, 300, &[(b"acTL", vec![0, 0, 0, 1, 0, 0, 0, 0])]);
    let o = convert_native(&a, "a.png", &Settings { photo_max_edge: 256, ..auto() }).unwrap();
    assert_eq!((o.info.skipped, audit(&o).reason_code.as_str()), (true, "animated"));
}

#[test]
fn detail_optimizes_progressive_jpegs_losslessly() {
    let base = jpeg(320, 200, 90);
    for i in [1, 2] {
        // Progressive sources with deliberately poor Huffman tables, an APP
        // segment and a trailer.
        let prog = [insert_after_soi(&jpeg::coef::tests::reencode(&base, i, true), &segment(0xe9, b"VENDOR\0data")), b"tail".to_vec()].concat();
        let o = convert_native(&prog, "p.jpg", &auto()).unwrap();
        assert!(!o.info.skipped, "{:?}", o.info.notes);
        let a = audit(&o);
        assert_eq!(a.quality_kind, "exact_coefficients");
        assert!(a.method.starts_with("jpeg_exact_transcode (progressive"), "{}", a.method);
        assert!(o.bytes.len() < prog.len() && o.bytes.ends_with(b"tail"));
        same_coefficients(&prog, &o.bytes).unwrap();
        assert_eq!(image::load_from_memory(&prog).unwrap().into_bytes(), image::load_from_memory(&o.bytes).unwrap().into_bytes());
    }
    // Baseline sources may come out progressive when that is smaller; either
    // way the coefficients are identical.
    let o = convert_native(&base, "b.jpg", &auto()).unwrap();
    if !o.info.skipped { same_coefficients(&base, &o.bytes).unwrap(); }
}


#[test]
fn files_are_routed_by_content_not_by_name() {
    // A JPEG saved as .png, and one without an extension, take the JPEG path.
    let jpg = convert_native(&png_bytes(&DynamicImage::ImageRgb8(image::RgbImage::from_raw(64, 40, photo(64, 40)).unwrap()), CompressionType::Default, FilterType::Adaptive), "a.png", &Settings { photo_format: "jpg".into(), ..auto() }).unwrap().bytes;
    for name in ["photo.png", "IMG_0001", "scan.jfif"] {
        let o = convert_native(&jpg, name, &auto()).unwrap();
        assert_eq!(o.info.extension, "jpg", "{name}");
        assert_eq!(audit(&o).source_format, "JPEG");
    }
    // Unknown content is an error that names what is supported.
    let e = convert_native(b"not an image at all", "x.jpg", &auto()).unwrap_err();
    assert!(e.contains("Supported") || e.contains("not a supported"), "{e}");
}

fn gif(frames: usize) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = image::codecs::gif::GifEncoder::new(&mut out);
        enc.set_repeat(image::codecs::gif::Repeat::Infinite).unwrap();
        for i in 0..frames {
            let im = image::RgbaImage::from_fn(16, 12, |x, y| image::Rgba([(x * 15) as u8, (y * 20) as u8, (i * 90) as u8, 255]));
            enc.encode_frame(image::Frame::new(im)).unwrap();
        }
    }
    out
}

#[test]
fn gif_and_bmp_are_converted_losslessly_in_auto_and_animation_is_kept() {
    let o = convert_native(&gif(1), "still.gif", &auto()).unwrap();
    assert_eq!((o.info.extension.as_str(), o.info.width, o.info.height), ("png", 16, 12));
    assert!(!o.info.skipped);
    let src = image::load_from_memory(&gif(1)).unwrap().to_rgba8();
    assert_eq!(image::load_from_memory(&o.bytes).unwrap().to_rgba8(), src);
    // Auto keeps an animation; an explicit format converts its first frame.
    let a = convert_native(&gif(3), "anim.gif", &auto()).unwrap();
    assert!(a.info.skipped && audit(&a).reason_code == "animated");
    let f = convert_native(&gif(3), "anim.gif", &Settings { photo_format: "png".into(), ..auto() }).unwrap();
    assert!(f.info.notes.iter().any(|n| n.contains("first frame")));
    // BMP.
    let mut bmp = Vec::new();
    DynamicImage::ImageRgb8(image::RgbImage::from_raw(64, 40, photo(64, 40)).unwrap()).write_to(&mut Cursor::new(&mut bmp), image::ImageFormat::Bmp).unwrap();
    let o = convert_native(&bmp, "scan.bmp", &auto()).unwrap();
    assert_eq!(o.info.extension, "png");
    assert_eq!(image::load_from_memory(&o.bytes).unwrap().to_rgb8().into_raw(), photo(64, 40));
    let j = convert_native(&bmp, "scan.bmp", &Settings { photo_format: "jpg".into(), ..auto() }).unwrap();
    assert_eq!(j.info.extension, "jpg");
}

#[test]
fn explicit_jpeg_from_16_bit_quantizes_with_a_note() {
    let im16 = DynamicImage::ImageRgb16(image::ImageBuffer::from_fn(48, 32, |x, y| image::Rgb([(x * 1300) as u16, (y * 2000) as u16, 30000])));
    let s16 = png_bytes(&im16, CompressionType::Fast, FilterType::NoFilter);
    let o = convert_native(&s16, "deep.png", &Settings { photo_format: "jpg".into(), ..auto() }).unwrap();
    assert_eq!(o.info.extension, "jpg");
    assert!(o.info.notes.iter().any(|n| n.contains("quantized to 8 bits")));
}

/// RGB PNG carrying a profile whose colour space is `space`.
fn png_with_profile(space: &[u8; 4]) -> Vec<u8> {
    let mut icc = vec![0u8; 132];
    icc[..4].copy_from_slice(&132u32.to_be_bytes());
    icc[16..20].copy_from_slice(space);
    icc[36..40].copy_from_slice(b"acsp");
    let mut out = Vec::new();
    let mut enc = PngEncoder::new(&mut out);
    enc.set_icc_profile(icc).unwrap();
    enc.write_image(&photo(64, 40), 64, 40, ExtendedColorType::Rgb8).unwrap();
    out
}

#[test]
fn mismatched_profile_needs_color_approximation_permission() {
    let src = png_with_profile(b"GRAY");
    // Choosing an output format is not consent to a different colour interpretation.
    for f in ["jpg", "png", "webp"] {
        let e = convert_native(&src, "p.png", &Settings { photo_format: f.into(), ..auto() }).unwrap_err();
        assert!(e.contains("Allow color approximation"), "{f}: {e}");
    }
    let o = convert_native(&src, "p.png", &Settings { photo_format: "png".into(), allow_color_loss: true, ..auto() }).unwrap();
    assert!(o.info.notes.iter().any(|n| n.contains("was not attached")));
    // Auto keeps the original with the reason rather than failing.
    let r = convert_native(&src, "p.png", &Settings { photo_max_edge: 32, ..auto() }).unwrap();
    assert!(r.info.skipped);
    assert_eq!(audit(&r).reason_code, "conversion_not_possible");
}

#[test]
fn damaged_pixel_data_with_a_valid_header_is_an_error_not_a_retained_original() {
    let mut bmp = Vec::new();
    DynamicImage::ImageRgb8(image::RgbImage::from_raw(64, 40, photo(64, 40)).unwrap()).write_to(&mut Cursor::new(&mut bmp), image::ImageFormat::Bmp).unwrap();
    bmp.truncate(bmp.len() - 3000);
    let e = convert_native(&bmp, "cut.bmp", &auto()).unwrap_err();
    assert!(e.contains("damaged"), "{e}");
}

#[test]
fn lost_content_is_reported_machine_readably() {
    let f = convert_native(&gif(3), "anim.gif", &Settings { photo_format: "png".into(), ..auto() }).unwrap();
    assert_eq!(f.info.losses, vec!["animation".to_string()]);
    let s = convert_native(&gif(1), "still.gif", &auto()).unwrap();
    assert!(s.info.losses.is_empty());
}
