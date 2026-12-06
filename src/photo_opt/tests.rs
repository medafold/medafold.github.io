//! End-to-end policy tests through `crate::convert_native`.
use super::*;
use crate::convert_native;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{DynamicImage, ExtendedColorType, ImageEncoder};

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
            jpeg::verify_coefficients(&src, &o.bytes).unwrap();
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
    assert_eq!(audit(&again).reason_code, "already_efficient");
    assert_eq!((again.info.width, again.info.height, again.info.extension.as_str()), (70, 50, "png"));
}

#[test]
fn u04_unsupported_formats_are_retained_not_converted() {
    let im = DynamicImage::ImageRgb8(image::RgbImage::from_raw(40, 30, photo(40, 30)).unwrap());
    let mut webp = Vec::new();
    im.write_to(&mut Cursor::new(&mut webp), image::ImageFormat::WebP).unwrap();
    let mut tiff = Vec::new();
    im.write_to(&mut Cursor::new(&mut tiff), image::ImageFormat::Tiff).unwrap();
    for (b, name, ext) in [(&webp, "a.webp", "webp"), (&tiff, "a.tif", "tiff")] {
        for edge in [0u32, 1920] {
            let o = convert_native(b, name, &Settings { photo_max_edge: edge, ..auto() }).unwrap();
            assert!(o.info.skipped && o.bytes.is_empty(), "{name}");
            assert_eq!(o.info.extension, ext);
            assert_eq!(audit(&o).reason_code, "unsupported_format");
        }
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
    for (b, edge) in [(&mpf, 0), (&iso, 0), (&app9, 0), (&trailer, 0), (&mpf, 32), (&iso, 32)] {
        let o = convert_native(b, "x.jpg", &Settings { photo_max_edge: edge, ..auto() }).unwrap();
        assert!(o.info.skipped && o.bytes.is_empty(), "{:?}", o.info.notes);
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
fn auto_resize_refuses_to_drop_requested_metadata() {
    let j = insert_after_soi(&jpeg(600, 300, 90), &segment(0xed, b"Photoshop 3.0\0IPTC"));
    let o = convert_native(&j, "a.jpg", &Settings { photo_max_edge: 256, ..auto() }).unwrap();
    assert!(o.info.skipped);
    assert_eq!(audit(&o).reason_code, "metadata_not_transferable");
    // Explicitly allowing metadata removal authorizes the resize.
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
            jpeg::verify_coefficients(&j, &o.bytes).unwrap();
        }
        assert_eq!((o.info.width, o.info.height), (200, 120));
        assert!(audit(&o).actual_jpeg_quality.is_none() && audit(&o).trials.is_empty());
    }
}

#[test]
fn jpeg_quality_is_a_floor_for_explicit_and_resized_output() {
    let src = png_bytes(&DynamicImage::ImageRgb8(image::RgbImage::from_raw(96, 64, photo(96, 64)).unwrap()), CompressionType::Default, FilterType::Adaptive);
    for q in [60u8, 82, 94] {
        let o = convert_native(&src, "a.png", &Settings { photo_format: "jpg".into(), jpeg_quality: q, min_psnr: 0.0, ..auto() }).unwrap();
        let a = audit(&o);
        assert_eq!(a.actual_jpeg_quality, Some(q), "a passing selected quality is used as is");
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
fn auto_resize_never_discards_trailing_or_unknown_content() {
    let base = jpeg(600, 300, 95);
    let mut motion = base.clone(); motion.extend_from_slice(b"\0\0\0\x18ftypmp42 appended video");
    let unknown = insert_after_soi(&base, &segment(0xe9, b"VENDOR\0data"));
    let jumbf = insert_after_soi(&base, &segment(0xeb, b"JP\0\0jumb"));
    for preserve in [true, false] {
        let s = Settings { photo_max_edge: 256, preserve_metadata: preserve, ..auto() };
        for f in [&motion, &unknown, &jumbf] {
            let o = convert_native(f, "m.jpg", &s).unwrap();
            assert!(o.info.skipped && o.bytes.is_empty(), "{}", o.info.notes.join(" "));
            assert_eq!(audit(&o).reason_code, "unsupported_structure");
        }
        assert!(convert_native(&base[..base.len() - 40], "t.jpg", &s).is_err(), "truncated input is an error");
    }
    // PNG: data after IEND and unknown unsafe-to-copy chunks are retained.
    let im = DynamicImage::ImageRgb8(image::RgbImage::from_raw(600, 300, photo(600, 300)).unwrap());
    let mut p = png_bytes(&im, CompressionType::Default, FilterType::Adaptive); p.extend_from_slice(b"trailer");
    let o = convert_native(&p, "p.png", &Settings { photo_max_edge: 256, ..auto() }).unwrap();
    assert_eq!((o.info.skipped, audit(&o).reason_code.as_str()), (true, "unsupported_structure"));
}

#[test]
fn auto_resize_never_writes_a_larger_file() {
    // A heavily compressed small JPEG re-encoded at quality 95 is larger.
    let j = jpeg(600, 300, 8);
    let o = convert_native(&j, "s.jpg", &Settings { photo_max_edge: 590, jpeg_quality: 95, min_psnr: 0.0, ..auto() }).unwrap();
    assert!(o.info.skipped && o.bytes.is_empty());
    assert_eq!(audit(&o).reason_code, "no_size_benefit");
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
    // Transparent input refuses JPEG.
    let rgba = png_bytes(&DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(8, 8, image::Rgba([1, 2, 3, 100]))), CompressionType::Default, FilterType::Adaptive);
    assert!(convert_native(&rgba, "t.png", &Settings { photo_format: "jpg".into(), ..auto() }).is_err());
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
