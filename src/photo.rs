use crate::{Result,Settings,Info,Output,MetadataSummary,dimensions};
use image::{DynamicImage,ImageDecoder,ImageEncoder,ImageReader,ExtendedColorType,GenericImageView};
use image::codecs::{jpeg::JpegEncoder,png::{PngEncoder,CompressionType,FilterType},webp::WebPEncoder};
use std::io::Cursor;
const MAX_PIXELS:u64=48_000_000;
fn err(e:impl std::fmt::Display)->String{e.to_string()}
struct Source { image:DynamicImage, exif:Option<Vec<u8>>, icc:Option<Vec<u8>>, xmp:Option<Vec<u8>>, notes:Vec<String>, heic:bool }
fn decode(bytes:&[u8],ext:&str,s:&Settings)->Result<Source>{
    let is_heic=matches!(ext,"heic"|"heif"|"hif");
    if is_heic {
        let info=heic_rs::probe(bytes).map_err(err)?;
        if u64::from(info.width)*u64::from(info.height)>MAX_PIXELS {return Err("HEIC exceeds 48 megapixels.".into());}
        let ctx=heic_rs::context::Context::open(bytes).map_err(err)?;
        let mut notes=vec!["HEIC primary image only; auxiliary depth, gain maps and motion assets are not carried.".into()];
        if ctx.images().len()>1 {return Err("Multi-image HEIF: refusing to discard other images.".into());}
        let id=info.primary_item;
        let mut icc=ctx.declared_icc(id).map_err(err)?.map(|x|x.to_vec());
        let color=ctx.declared_nclx(id).map_err(err)?;
        if let Some(c)=color {
            if matches!(c.transfer,16|18) && !s.allow_color_loss {return Err("HDR HEIC requires tone mapping; strict color protection stopped conversion.".into());}
            if icc.is_none() {
                if matches!(c.primaries,1|12)&&matches!(c.transfer,1|13) {
                    icc=Some(sdr_icc(c.primaries==12,c.transfer==1));
                    notes.push("Embedded a color profile derived from HEIF SDR primaries and transfer.".into());
                }else if !(c.primaries==1&&c.transfer==2)&&!s.allow_color_loss {return Err("HEIC has an unprofiled wide-gamut or nonstandard color space. Enable color approximation only if acceptable.".into());}
            }
        }
        if info.bit_depth>8 && color.is_none() && icc.is_none() && !s.allow_color_loss {return Err("High-bit-depth HEIC with unknown transfer; original retained.".into());}
        if info.bit_depth>8 {notes.push("High-bit-depth source quantized to 8-bit; keep original for precision work.".into());} if s.allow_color_loss {notes.push("Color approximation is enabled; appearance may differ.".into());}
        let opts=heic_rs::DecodeOptions::default().with_layout(heic_rs::PixelLayout::Rgba8).with_max_pixels(Some(MAX_PIXELS));
        let dec=heic_rs::decode(bytes,&opts).map_err(err)?;
        let image=DynamicImage::ImageRgba8(image::RgbaImage::from_raw(dec.width,dec.height,dec.data).ok_or("Invalid HEIC pixel length")?);
        let mut exif=ctx.exif(id).map_err(err)?.map(|x|x.to_vec());
        if let Some(ref mut e)=exif { normalize_exif(e,true); }
        let xmp=ctx.xmp_item(id).and_then(|i|ctx.item_data(i).ok()).map(|x|x.into_owned());
        return Ok(Source{image,exif,icc,xmp,notes,heic:true});
    }
    let mut reader=ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(err)?;
    let format=reader.format().ok_or("Unrecognized image format")?;
    if !matches!(format,image::ImageFormat::Jpeg|image::ImageFormat::Png|image::ImageFormat::WebP|image::ImageFormat::Tiff){return Err("Unsupported still-image format.".into());}
    if format==image::ImageFormat::WebP && bytes.windows(4).any(|x|x==b"ANIM"){return Err("Animated WebP is not supported.".into());}
    if format==image::ImageFormat::Png && bytes.windows(4).any(|x|x==b"acTL"){return Err("Animated PNG is not supported.".into());}
    let mut limits=image::Limits::default(); limits.max_image_width=Some(12000);limits.max_image_height=Some(12000);limits.max_alloc=Some(350*1024*1024);
    reader.limits(limits);
    let mut d=reader.into_decoder().map_err(err)?;
    let (w,h)=d.dimensions();
    if u64::from(w)*u64::from(h)>MAX_PIXELS{return Err("Image exceeds 48 megapixels.".into());}
    let icc=d.icc_profile().map_err(err)?;
    let exif=d.exif_metadata().map_err(err)?;
    let xmp=if format==image::ImageFormat::Jpeg {jpeg_xmp(bytes)} else {None};
    let image=DynamicImage::from_decoder(d).map_err(err)?;
    if image.color().bits_per_pixel()/u16::from(image.color().channel_count())>8 && !s.allow_color_loss && s.photo_format!="png" {return Err("High-bit-depth image: choose PNG or explicitly permit 8-bit conversion.".into());}
    let notes=if format==image::ImageFormat::Tiff {vec!["TIFF first image only; specialized TIFF tags are not copied.".into()]} else {vec![]};
    Ok(Source{image,exif,icc,xmp,notes,heic:false})
}
fn jpeg_xmp(b:&[u8])->Option<Vec<u8>>{
    const HEADER:&[u8]=b"http://ns.adobe.com/xap/1.0/\0";
    let mut p=2;
    while p+4<=b.len() && b[p]==255 {
        let typ=b[p+1]; if typ==0xda||typ==0xd9 {break;}
        let n=u16::from_be_bytes([b[p+2],b[p+3]]) as usize;
        if n<2||p+2+n>b.len(){break;}
        let v=&b[p+4..p+2+n]; if typ==0xe1 && v.starts_with(HEADER){return Some(v[HEADER.len()..].to_vec());}
        p+=2+n;
    } None
}
// Preserve TIFF byte offsets/MakerNotes and unlink the stale thumbnail; change orientation only for physically transformed HEIC.
fn normalize_exif(e:&mut [u8],orient:bool){
    if e.len()<8{return;} let le=&e[..2]==b"II";if !le&& &e[..2]!=b"MM"{return;}
    let read16=|b:&[u8]| if le {u16::from_le_bytes([b[0],b[1]])}else{u16::from_be_bytes([b[0],b[1]])};
    let read32=|b:&[u8]| if le {u32::from_le_bytes(b.try_into().unwrap())}else{u32::from_be_bytes(b.try_into().unwrap())};
    let p=read32(&e[4..8]) as usize;
    if p>e.len().saturating_sub(2){return;} let n=read16(&e[p..p+2]) as usize;
    let end=match p.checked_add(2+n*12){Some(v) if v<=e.len().saturating_sub(4)=>v,_=>return};
    for i in 0..n{let a=p+2+12*i;if orient&&read16(&e[a..a+2])==0x112&&read16(&e[a+2..a+4])==3{e[a+8..a+10].copy_from_slice(if le{&[1,0]}else{&[0,1]});}}
    e[end..end+4].fill(0);
}
fn encode(im:&DynamicImage,fmt:&str,q:u8,src:&Source,s:&Settings,png_compression:CompressionType)->Result<Vec<u8>>{
    let (w,h)=im.dimensions();let mut out=Vec::new();
    macro_rules! metadata {($enc:expr)=>{{ if s.preserve_metadata {if let Some(e)=&src.exif{$enc.set_exif_metadata(e.clone()).map_err(err)?;}} if let Some(c)=&src.icc{$enc.set_icc_profile(c.clone()).map_err(err)?;} }};}
    match fmt {
        "jpg"=>{let mut enc=JpegEncoder::new_with_quality(&mut out,q);metadata!(enc);
            if !im.color().has_color(){let gray=match im.as_luma8(){Some(p)=>std::borrow::Cow::Borrowed(p),None=>std::borrow::Cow::Owned(im.to_luma8())};enc.encode(gray.as_raw(),w,h,ExtendedColorType::L8).map_err(err)?;}else{let rgb=match im.as_rgb8(){Some(p)=>std::borrow::Cow::Borrowed(p),None=>std::borrow::Cow::Owned(im.to_rgb8())};enc.encode(rgb.as_raw(),w,h,ExtendedColorType::Rgb8).map_err(err)?;}
            if s.preserve_metadata {if let Some(x)=&src.xmp {let hdr=b"http://ns.adobe.com/xap/1.0/\0";let n=hdr.len()+x.len()+2;if n>65535{return Err("XMP exceeds JPEG segment limit; refusing metadata loss.".into());}let mut marker=vec![255,225];marker.extend_from_slice(&(n as u16).to_be_bytes());marker.extend_from_slice(hdr);marker.extend_from_slice(x);out.splice(2..2,marker);}}}
        "png"=>{let mut enc=PngEncoder::new_with_quality(&mut out,png_compression,FilterType::Adaptive);metadata!(enc);enc.write_image(im.as_bytes(),w,h,im.color().into()).map_err(err)?;}
        "webp"=>{let rgba=im.to_rgba8();let mut enc=WebPEncoder::new_lossless(&mut out);metadata!(enc);enc.write_image(rgba.as_raw(),w,h,ExtendedColorType::Rgba8).map_err(err)?;}
        _=>return Err("Invalid photo format.".into())
    } Ok(out)
}
/// Reference thumbnail preserves decoder color profile and orientation tags.
/// Never used as input to the compression algorithm.
pub(crate) fn reference_preview(bytes: &[u8], ext: &str, settings: &Settings) -> Result<Vec<u8>> {
    let mut cfg = settings.clone();
    cfg.photo_format = "png".into();
    cfg.preserve_metadata = true;
    let mut src = decode(bytes, ext, &cfg)?;
    let (w, h) = src.image.dimensions();
    let (nw, nh) = dimensions(w, h, 1800);
    if (w, h) != (nw, nh) {
        src.image = src.image.resize_exact(nw, nh, image::imageops::FilterType::Lanczos3);
        if let Some(e) = &mut src.exif { normalize_exif(e, false); }
    }
    encode(&src.image, "png", 100, &src, &cfg, CompressionType::Fast)
}

/// Bounded TIFF/EXIF IFD reader for common provenance attributes.
/// Does not follow maker notes or untrusted recursive links.
fn exif_facts(bytes: &[u8]) -> (Option<String>, Option<String>, bool) {
    let b = bytes.strip_prefix(b"Exif\0\0").unwrap_or(bytes);
    let le = match b.get(..2) {
        Some(x) if x == b"II" => true,
        Some(x) if x == b"MM" => false,
        _ => return (None, None, false),
    };
    let read16 = |p: usize| -> Option<u16> {
        let x: [u8; 2] = b.get(p..p.checked_add(2)?)?.try_into().ok()?;
        Some(if le { u16::from_le_bytes(x) } else { u16::from_be_bytes(x) })
    };
    let read32 = |p: usize| -> Option<u32> {
        let x: [u8; 4] = b.get(p..p.checked_add(4)?)?.try_into().ok()?;
        Some(if le { u32::from_le_bytes(x) } else { u32::from_be_bytes(x) })
    };
    if read16(2) != Some(42) { return (None, None, false); }
    let find = |ifd: usize, tag: u16| -> Option<usize> {
        let n = usize::from(read16(ifd)?).min(4096);
        let base = ifd.checked_add(2)?;
        for i in 0..n {
            let p = base.checked_add(i.checked_mul(12)?)?;
            b.get(p..p.checked_add(12)?)?;
            if read16(p)? == tag { return Some(p); }
        }
        None
    };
    let ascii = |ifd: usize, tag: u16| -> Option<String> {
        let p = find(ifd, tag)?;
        if read16(p + 2)? != 2 { return None; }
        let n = usize::try_from(read32(p + 4)?).ok()?;
        if n == 0 || n > 512 { return None; }
        let a = if n <= 4 { p + 8 } else { usize::try_from(read32(p + 8)?).ok()? };
        let data = b.get(a..a.checked_add(n)?)?;
        let value = String::from_utf8_lossy(data).trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_string();
        if value.is_empty() { None } else { Some(value) }
    };
    let Some(root) = read32(4).and_then(|x| usize::try_from(x).ok()) else { return (None, None, false); };
    let exif = find(root, 0x8769).and_then(|p| read32(p + 8)).and_then(|x| usize::try_from(x).ok());
    let capture = exif.and_then(|ifd| ascii(ifd, 0x9003)).or_else(|| ascii(root, 0x0132));
    let camera = match (ascii(root, 0x010f), ascii(root, 0x0110)) {
        (Some(a), Some(b)) => Some(if b.starts_with(&a) { b } else { format!("{a} {b}") }),
        (a, b) => a.or(b),
    };
    (capture, camera, find(root, 0x8825).is_some())
}

fn photo_metadata(src: &Source, encoded: &[u8], fmt: &str, preserve: bool) -> MetadataSummary {
    let (capture_time, camera, gps) = src.exif.as_deref().map(exif_facts).unwrap_or((None, None, false));
    let verified = |source: &Option<Vec<u8>>, output: Option<Vec<u8>>, enabled: bool| -> String {
        match (source, output, enabled) {
            (None, None, _) => "Not present / not exposed".into(),
            (None, Some(_), _) => "Output contains a block".into(),
            (Some(_), _, false) => "Omitted by settings".into(),
            (Some(a), Some(b), true) if a.as_slice() == b.as_slice() => "Verified: prepared block matches output".into(),
            (Some(_), Some(_), true) => "Present; bytes differ".into(),
            (Some(_), None, true) => "Not verified in output".into(),
        }
    };
    let mut checked = false;
    let mut exif = None;
    let mut icc = None;
    if let Ok(reader) = ImageReader::new(Cursor::new(encoded)).with_guessed_format() {
        if let Ok(mut decoder) = reader.into_decoder() {
            checked = true;
            exif = decoder.exif_metadata().ok().flatten();
            icc = decoder.icc_profile().ok().flatten();
        }
    }
    let xmp = if fmt == "jpg" { jpeg_xmp(encoded) } else { None };
    let mut meta = MetadataSummary {
        capture_time, camera,
        gps: Some(if gps { "GPS IFD present in prepared EXIF" } else { "Not detected" }.into()),
        exif: Some(verified(&src.exif, exif, preserve)),
        icc: Some(verified(&src.icc, icc, true)),
        xmp: Some(verified(&src.xmp, xmp, preserve && fmt == "jpg")),
        ..Default::default()
    };
    if !checked {
        meta.exif = Some("Output metadata could not be checked".into());
        meta.icc = Some("Output metadata could not be checked".into());
    }
    if src.xmp.is_some() && preserve && fmt != "jpg" { meta.xmp = Some("Not transferred to this format".into()); }
    meta
}
fn psnr(a:&DynamicImage,b:&DynamicImage)->f64{
    let a=match a.as_rgb8(){Some(p)=>std::borrow::Cow::Borrowed(p),None=>std::borrow::Cow::Owned(a.to_rgb8())};
    let b=match b.as_rgb8(){Some(p)=>std::borrow::Cow::Borrowed(p),None=>std::borrow::Cow::Owned(b.to_rgb8())};
    if a.dimensions()!=b.dimensions(){return 0.0;}
    let squared_error=a.as_raw().iter().zip(b.as_raw()).map(|(&x,&y)|{let d=i32::from(x)-i32::from(y);(d*d) as u64}).sum::<u64>();
    let mse=squared_error as f64/a.as_raw().len() as f64;
    if mse==0.0 {99.0}else{10.0*(65025.0/mse).log10()}
}
#[cfg(test)]
pub fn convert(bytes:&[u8],ext:&str,s:&Settings)->Result<Output>{
    convert_with_progress(bytes, ext, s, &mut |_| {})
}
pub(crate) fn convert_with_progress(bytes:&[u8],ext:&str,s:&Settings,progress:&mut dyn FnMut(&str))->Result<Output>{
    progress("Decoding source image");
    let mut src=decode(bytes,ext,s)?;
    progress("Checking source dimensions and color profile");
    if let Some(profile)=&src.icc{
        let expected=if src.image.color().has_color(){&b"RGB "[..]}else{&b"GRAY"[..]};
        if profile.get(16..20)!=Some(expected){return Err("ICC profile does not match the decoded pixel layout; original retained.".into());}
        if s.photo_format=="webp"&&!src.image.color().has_color(){return Err("Grayscale ICC cannot be attached to RGB WebP safely.".into());}
    }
    let (w,h)=src.image.dimensions();let (nw,nh)=dimensions(w,h,s.photo_max_edge);
    let alpha=src.image.color().has_alpha() && match src.image.as_rgba8(){
        Some(rgba)=>rgba.pixels().any(|p|p[3]!=255),
        None=>src.image.to_rgba8().pixels().any(|p|p[3]!=255),
    };
    let fmt=match s.photo_format.as_str(){"auto"=>if alpha||matches!(ext,"png"|"tif"|"tiff"){"png"}else{"jpg"},x=>x};
    if alpha&&fmt=="jpg"{return Err("JPEG has no transparency. Choose PNG or WebP.".into());}
    if (nw,nh)!=(w,h){progress("Resizing image");src.image=src.image.resize_exact(nw,nh,image::imageops::FilterType::Lanczos3);
        if let Some(e)=&mut src.exif{normalize_exif(e,false);}src.notes.push("Resized; some embedded EXIF dimensions may describe original.".into());}
    if src.heic && src.icc.is_none(){src.notes.push("No embedded ICC profile; compatible SDR color is assumed.".into());}
    if s.preserve_metadata && src.xmp.is_some() && fmt!="jpg"{src.notes.push("XMP not transferred to this output format.".into());}
    if fmt=="jpg" && src.image.color().has_color() && src.image.as_rgb8().is_none(){
        progress("Preparing RGB pixels");
        src.image=DynamicImage::ImageRgb8(src.image.into_rgb8());
    }
    let mut q=s.jpeg_quality;let (out,score)=loop{
        progress(&format!("Encoding {}{}", fmt.to_uppercase(), if fmt=="jpg" { format!(" · quality {q}") } else { String::new() }));
        // Balanced PNG compression is still lossless and avoids expensive best-level searches.
        let out=encode(&src.image,fmt,q,&src,s,CompressionType::Default)?;
        if fmt!="jpg"{break(out,None);}
        progress(&format!("Decoding JPEG candidate · quality {q}"));
        let decoded=image::load_from_memory(&out).map_err(err)?;
        progress(&format!("Comparing pixels · quality {q}"));
        let score=psnr(&src.image,&decoded);
        if score>=s.min_psnr || s.min_psnr==0.0{break(out,Some(score));}
        if q>=100{return Err(format!("Quality guard: {:.1} dB below {:.1} dB target even at maximum quality. Original retained.",score,s.min_psnr));}
        q=(q+2).min(100);
    };
    let same=ext==fmt||(ext=="jpeg"&&fmt=="jpg");
    let skipped=s.skip_larger&&same&&out.len()>=bytes.len();
    if skipped{src.notes.push("No size benefit; original retained.".into());}
    if !same&&out.len()>=bytes.len(){src.notes.push("Compatibility conversion is larger than source.".into());}
    progress("Verifying embedded metadata");
    let metadata = if skipped {
        let (capture_time, camera, gps) = src.exif.as_deref().map(exif_facts).unwrap_or((None, None, false));
        Some(MetadataSummary {
            capture_time, camera,
            exif: Some(if src.exif.is_some() { "Original retained" } else { "Not present / not exposed" }.into()),
            icc: Some(if src.icc.is_some() { "Prepared profile; original retained" } else { "Not present / not exposed" }.into()),
            xmp: Some(if src.xmp.is_some() { "Original retained" } else { "Not present / not exposed" }.into()),
            gps: Some(if gps { "GPS IFD present" } else { "Not detected" }.into()),
            ..Default::default()
        })
    } else { Some(photo_metadata(&src, &out, fmt, s.preserve_metadata)) };
    Ok(Output{bytes:if skipped{Vec::new()}else{out},info:Info{extension:fmt.into(),width:nw,height:nh,notes:src.notes,psnr:score,skipped,metadata}})
}

// ICC v2 matrix/TRC profile from published D50-adapted RGB primaries. Keeps
// native SDR primaries rather than numerically clipping wide-gamut RGB to sRGB.
fn sdr_icc(p3:bool, bt709:bool)->Vec<u8>{
    fn fixed(x:f64)->[u8;4]{((x*65536.0).round() as i32).to_be_bytes()}
    fn xyz(v:[f64;3])->Vec<u8>{let mut b=b"XYZ \0\0\0\0".to_vec();for n in v{b.extend(fixed(n));}b}
    let matrix=if p3 {[[0.515102,0.241182,-0.001049],[0.291965,0.692236,0.041882],[0.157153,0.066581,0.784378]]}else{[[0.436075,0.222505,0.013932],[0.385065,0.716879,0.097105],[0.143080,0.060617,0.714173]]};
    let mut trc=b"curv\0\0\0\0".to_vec();trc.extend(4096u32.to_be_bytes());
    for i in 0..4096 {let v=i as f64/4095.0;let l=if bt709 {if v<0.081{v/4.5}else{((v+0.099)/1.099).powf(1.0/0.45)}}else{if v<=0.04045{v/12.92}else{((v+0.055)/1.055).powf(2.4)}};trc.extend(((l*65535.0).round() as u16).to_be_bytes());}
    let mut desc=b"desc\0\0\0\0".to_vec();let name=if p3{b"Display P3 SDR\0".as_slice()}else{b"Rec.709 SDR\0".as_slice()};desc.extend((name.len() as u32).to_be_bytes());desc.extend(name);desc.extend([0u8;78]);
    let tags:Vec<(&[u8;4],Vec<u8>)>=vec![(b"desc",desc),(b"cprt",b"text\0\0\0\0Medafold generated SDR profile\0".to_vec()),(b"wtpt",xyz([0.9642,1.0,0.8249])),(b"rXYZ",xyz(matrix[0])),(b"gXYZ",xyz(matrix[1])),(b"bXYZ",xyz(matrix[2])),(b"rTRC",trc.clone()),(b"gTRC",trc.clone()),(b"bTRC",trc)];
    let mut out=vec![0;132+12*tags.len()];out[8..12].copy_from_slice(&[2,0x10,0,0]);out[12..24].copy_from_slice(b"mntrRGB XYZ ");out[36..40].copy_from_slice(b"acsp");
    out[24..36].copy_from_slice(&[0x07,0xe8,0,1,0,1,0,0,0,0,0,0]);out[68..72].copy_from_slice(&fixed(0.9642));out[72..76].copy_from_slice(&fixed(1.0));out[76..80].copy_from_slice(&fixed(0.8249));out[128..132].copy_from_slice(&(tags.len() as u32).to_be_bytes());
    for (i,(tag,data)) in tags.into_iter().enumerate(){let a=132+i*12;let offset=out.len() as u32;out[a..a+4].copy_from_slice(tag);out[a+4..a+8].copy_from_slice(&offset.to_be_bytes());out[a+8..a+12].copy_from_slice(&(data.len() as u32).to_be_bytes());out.extend(data);while out.len()%4!=0{out.push(0);}}
    let len=out.len() as u32;out[..4].copy_from_slice(&len.to_be_bytes());out
}
#[cfg(test)]mod tests{use super::*;
 #[test]fn quality_roundtrip(){let im=DynamicImage::ImageRgb8(image::RgbImage::from_pixel(32,32,image::Rgb([90,110,120])));let mut b=vec![];im.write_to(&mut Cursor::new(&mut b),image::ImageFormat::Png).unwrap();let s=Settings{photo_format:"jpg".into(),skip_larger:false,..Default::default()};let r=convert(&b,"png",&s).unwrap();assert_eq!((r.info.width,r.info.height),(32,32));assert!(r.info.psnr.unwrap()>=38.0);}
 #[test]fn icc_header(){let p=sdr_icc(true,false);assert_eq!(u32::from_be_bytes(p[0..4].try_into().unwrap()) as usize,p.len());assert_eq!(&p[36..40],b"acsp");}
}

#[cfg(test)]
mod preview_tests {
    use super::*;

    #[test]
    fn reference_preview_is_png_and_does_not_resize_small_image() {
        let im = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            32, 24, image::Rgb([90, 110, 120]),
        ));
        let mut bytes = Vec::new();
        im.write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
        let out = reference_preview(&bytes, "png", &Settings::default()).unwrap();
        assert_eq!(&out[..8], b"\x89PNG\r\n\x1a\n");
        let decoded = image::load_from_memory(&out).unwrap();
        assert_eq!(decoded.dimensions(), (32, 24));
    }

    #[test]
    fn reads_bounded_exif_camera_and_capture_date() {
        let mut tiff = b"II*\0\x08\0\0\0".to_vec();
        // Root IFD: Make, DateTime and GPS pointer. String offsets 50 and 56.
        tiff.extend_from_slice(&3u16.to_le_bytes());
        for (tag, ty, count, value) in [(0x010fu16, 2u16, 6u32, 50u32),
                                         (0x0132, 2, 20, 56),
                                         (0x8825, 4, 1, 76)] {
            tiff.extend_from_slice(&tag.to_le_bytes());
            tiff.extend_from_slice(&ty.to_le_bytes());
            tiff.extend_from_slice(&count.to_le_bytes());
            tiff.extend_from_slice(&value.to_le_bytes());
        }
        tiff.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(tiff.len(), 50);
        tiff.extend_from_slice(b"Camera");
        tiff.extend_from_slice(b"2024:02:03 12:34:56\0");
        tiff.extend_from_slice(&[0, 0]);
        let (time, camera, gps) = exif_facts(&tiff);
        assert_eq!(time.as_deref(), Some("2024:02:03 12:34:56"));
        assert_eq!(camera.as_deref(), Some("Camera"));
        assert!(gps);
        assert_eq!(exif_facts(b"II*\0\xff\xff\xff\xff"), (None, None, false));
    }
}
