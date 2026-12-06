//! Conservative ISO-BMFF writer: preserves movie/track headers, edit lists,
//! original non-video AAC samples, and safe container metadata. Rejects files
//! whose sample layout cannot be rewritten safely.
use crate::{dimensions, Info, MetadataSummary, Output, Result, Settings};
use image::{imageops, GrayImage};
use rusty_h264_common::YuvFrame;
use rusty_h264_encoder::{Encoder, EncoderConfig, Preset};
type B<'a> = (&'a [u8], &'a [u8]); // type, payload
fn u32at(b: &[u8], p: usize) -> Result<u32> {
    Ok(u32::from_be_bytes(
        b.get(p..p + 4)
            .ok_or("Truncated MP4 field")?
            .try_into()
            .unwrap(),
    ))
}
fn u64at(b: &[u8], p: usize) -> Result<u64> {
    Ok(u64::from_be_bytes(
        b.get(p..p + 8)
            .ok_or("Truncated MP4 field")?
            .try_into()
            .unwrap(),
    ))
}
fn u16at(b: &[u8], p: usize) -> Result<u16> {
    Ok(u16::from_be_bytes(
        b.get(p..p + 2)
            .ok_or("Truncated MP4 field")?
            .try_into()
            .unwrap(),
    ))
}
fn boxes(mut b: &[u8]) -> Result<Vec<B<'_>>> {
    let mut o = Vec::new();
    while !b.is_empty() {
        if b.len() < 8 {
            return Err("Truncated MP4 box".into());
        }
        let mut n = u32at(b, 0)? as u64;
        let mut h = 8;
        if n == 1 {
            n = u64at(b, 8)?;
            h = 16;
        } else if n == 0 {
            n = b.len() as u64;
        }
        if n < h as u64 || n > b.len() as u64 {
            return Err("Invalid MP4 box size".into());
        }
        let n = n as usize;
        o.push((&b[4..8], &b[h..n]));
        b = &b[n..];
        if o.len() > 100_000 {
            return Err("Too many MP4 boxes".into());
        }
    }
    Ok(o)
}
fn get<'a>(v: &[B<'a>], tag: &[u8]) -> Result<&'a [u8]> {
    v.iter()
        .find(|x| x.0 == tag)
        .map(|x| x.1)
        .ok_or_else(|| format!("Missing {}", String::from_utf8_lossy(tag)))
}
fn opt<'a>(v: &[B<'a>], tag: &[u8]) -> Option<&'a [u8]> {
    get(v, tag).ok()
}
fn push32(b: &mut Vec<u8>, n: u32) {
    b.extend_from_slice(&n.to_be_bytes());
}
fn boxout(tag: &[u8], data: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(data.len() + 8);
    push32(&mut v, (data.len() + 8) as u32);
    v.extend_from_slice(tag);
    v.extend_from_slice(data);
    v
}
fn full(tag: &[u8], values: &[u32]) -> Vec<u8> {
    let mut p = vec![0; 4];
    for &x in values {
        push32(&mut p, x);
    }
    boxout(tag, &p)
}
fn count(b: &[u8], at: usize, stride: usize) -> Result<usize> {
    let n = u32at(b, at)? as usize;
    if n > 500_000
        || n.checked_mul(stride)
            .and_then(|n| n.checked_add(at + 4))
            .is_none_or(|x| x > b.len())
    {
        return Err("Invalid sample table".into());
    }
    Ok(n)
}
struct Track<'a> {
    raw: &'a [u8],
    stbl: &'a [u8],
    entry: B<'a>,
    video: bool,
    samples: Vec<&'a [u8]>,
    dur: Vec<u32>,
    pts: Vec<i64>,
    scale: u32,
}
/// Handler type of a `trak` (e.g. `vide`, `soun`, `tmcd`, `meta`).
fn handler(raw: &[u8]) -> Result<[u8; 4]> {
    let tr = boxes(raw)?;
    let md = boxes(get(&tr, b"mdia")?)?;
    let hd = get(&md, b"hdlr")?;
    Ok(hd.get(8..12).ok_or("Invalid handler")?.try_into().unwrap())
}
/// Track ID from `tkhd` (version 0 or 1).
fn track_id(raw: &[u8]) -> Result<u32> {
    let tk = get(&boxes(raw)?, b"tkhd")?;
    u32at(tk, if tk.first() == Some(&1) { 20 } else { 12 })
}
/// Camera timecode (`tmcd`) and timed-metadata (`meta`, e.g. QuickTime `mebx`)
/// tracks carry no picture or sound. They are omitted, with a note, rather than
/// refusing ordinary phone and camera recordings. Subtitle, text and other
/// tracks are still refused so content is never silently discarded.
fn auxiliary_handler(h: &[u8; 4]) -> bool {
    matches!(h, b"tmcd" | b"meta")
}
fn track<'a>(raw: &'a [u8], file: &'a [u8]) -> Result<Track<'a>> {
    let tr = boxes(raw)?;
    let md = boxes(get(&tr, b"mdia")?)?;
    let hd = get(&md, b"hdlr")?;
    let typ = hd.get(8..12).ok_or("Invalid handler")?;
    if typ != b"vide" && typ != b"soun" {
        return Err("Subtitle, text or data tracks present; refusing to discard them.".into());
    }
    let video = typ == b"vide";
    let mh = get(&md, b"mdhd")?;
    let scale = u32at(mh, if mh.first() == Some(&1) { 20 } else { 12 })?;
    if scale == 0 {
        return Err("Invalid media timescale".into());
    }
    let mi = boxes(get(&md, b"minf")?)?;
    let stbl = get(&mi, b"stbl")?;
    let st = boxes(stbl)?;
    if st
        .iter()
        .any(|x| matches!(x.0, b"senc" | b"saiz" | b"saio" | b"subs"))
    {
        return Err("Encrypted or subsample media is unsupported.".into());
    }
    let sd = get(&st, b"stsd")?;
    if u32at(sd, 4)? != 1 {
        return Err("Multiple sample descriptions are unsupported.".into());
    }
    let entries = boxes(sd.get(8..).ok_or("Invalid stsd")?)?;
    let entry = *entries.first().ok_or("Empty stsd")?;
    if video && !matches!(entry.0, b"avc1" | b"hvc1" | b"hev1") {
        return Err("Only AVC and HEVC input video is supported.".into());
    }
    if !video && entry.0 != b"mp4a" {
        return Err("Only AAC-style MP4 audio can be passed through safely.".into());
    }
    let sz = get(&st, b"stsz")?;
    let fixed = u32at(sz, 4)?;
    let ns = u32at(sz, 8)? as usize;
    if ns == 0 || ns > 500_000 {
        return Err("Unsupported sample count".into());
    }
    let mut sizes = Vec::with_capacity(ns);
    for i in 0..ns {
        sizes.push(if fixed > 0 {
            fixed
        } else {
            u32at(sz, 12 + 4 * i)?
        } as usize);
    }
    let sc = get(&st, b"stsc")?;
    let n = count(sc, 4, 12)?;
    if n == 0 {
        return Err("Empty chunk map".into());
    }
    let mut map = Vec::new();
    for i in 0..n {
        let p = 8 + 12 * i;
        let a = u32at(sc, p)? as usize;
        let b = u32at(sc, p + 4)? as usize;
        if b == 0
            || u32at(sc, p + 8)? != 1
            || a == 0
            || map.last().is_some_and(|&(prev, _)| a <= prev)
        {
            return Err("Invalid chunk map".into());
        }
        map.push((a, b));
    }
    if map[0].0 != 1 {
        return Err("Invalid starting chunk".into());
    }
    let (co, wide) = if let Some(x) = opt(&st, b"stco") {
        (x, false)
    } else {
        (get(&st, b"co64")?, true)
    };
    let nc = count(co, 4, if wide { 8 } else { 4 })?;
    let mut samples = Vec::with_capacity(ns);
    let mut m = 0;
    for i in 0..nc {
        while m + 1 < map.len() && map[m + 1].0 <= i + 1 {
            m += 1;
        }
        let offset = if wide {
            u64at(co, 8 + 8 * i)?
        } else {
            u32at(co, 8 + 4 * i)? as u64
        };
        let mut off = usize::try_from(offset).map_err(|_| "Chunk outside memory")?;
        for _ in 0..map[m].1 {
            let sz = *sizes.get(samples.len()).ok_or("Sample count mismatch")?;
            let end = off.checked_add(sz).ok_or("Sample overflow")?;
            samples.push(file.get(off..end).ok_or("Sample outside file")?);
            off = end;
        }
    }
    if samples.len() != ns {
        return Err("Sample count mismatch".into());
    }
    let table = get(&st, b"stts")?;
    let mut dur = Vec::new();
    for i in 0..count(table, 4, 8)? {
        let n = u32at(table, 8 + i * 8)? as usize;
        let d = u32at(table, 12 + i * 8)?;
        if n > ns - dur.len() || d == 0 {
            return Err("Invalid timing table".into());
        }
        dur.extend(std::iter::repeat_n(d, n));
    }
    if dur.len() != ns {
        return Err("Timing count mismatch".into());
    }
    let mut pts = Vec::with_capacity(ns);
    let mut dts = 0i64;
    for &d in &dur {
        pts.push(dts);
        dts += i64::from(d);
    }
    if let Some(ct) = opt(&st, b"ctts") {
        let signed = ct.first() == Some(&1);
        let mut k = 0;
        for i in 0..count(ct, 4, 8)? {
            let n = u32at(ct, 8 + 8 * i)? as usize;
            let d = u32at(ct, 12 + 8 * i)?;
            let d = if signed {
                i64::from(d as i32)
            } else {
                i64::from(d)
            };
            if n > ns - k {
                return Err("Invalid composition offsets".into());
            }
            for p in &mut pts[k..k + n] {
                *p += d;
            }
            k += n;
        }
        if k != ns {
            return Err("Composition count mismatch".into());
        }
    }
    Ok(Track {
        raw,
        stbl,
        entry,
        video,
        samples,
        dur,
        pts,
        scale,
    })
}
fn nal_units(b: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= b.len() {
        if b[i..].starts_with(&[0, 0, 0, 1]) {
            starts.push((i, i + 4));
            i += 4;
        } else if b[i..].starts_with(&[0, 0, 1]) {
            starts.push((i, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    starts
        .iter()
        .enumerate()
        .filter_map(|(j, &(_, a))| {
            let z = starts.get(j + 1).map_or(b.len(), |v| v.0);
            if a < z {
                Some(&b[a..z])
            } else {
                None
            }
        })
        .collect()
}
/// Upper bound for the assembled output held in memory.
const MAX_OUTPUT: usize = 500 * 1024 * 1024;
struct Encoded {
    samples: Vec<Vec<u8>>,
    /// Total encoded sample bytes so far; checked per frame so an oversized
    /// result fails early instead of after encoding the whole clip.
    bytes: usize,
    keys: Vec<u32>,
    sps: Vec<u8>,
    pps: Vec<u8>,
    enc: Encoder,
    w: u32,
    h: u32,
    ow: u32,
    oh: u32,
}
impl Encoded {
    fn frame(&mut self, w: u32, h: u32, y: &[u8], u: &[u8], v: &[u8]) -> Result<()> {
        if w != self.w
            || h != self.h
            || y.len() != w as usize * h as usize
            || u.len() != y.len() / 4
            || v.len() != u.len()
        {
            return Err("Unsupported picture layout, bit depth or changing dimensions.".into());
        }
        let scale = |p: &[u8], w: u32, h: u32, ow: u32, oh: u32| -> Result<Vec<u8>> {
            if w == ow && h == oh {
                return Ok(p.to_vec());
            }
            let im = GrayImage::from_raw(w, h, p.to_vec()).ok_or("Bad plane stride")?;
            Ok(imageops::resize(&im, ow, oh, imageops::FilterType::Lanczos3).into_raw())
        };
        let f = YuvFrame {
            width: self.ow as usize,
            height: self.oh as usize,
            y: scale(y, w, h, self.ow, self.oh)?,
            u: scale(u, w / 2, h / 2, self.ow / 2, self.oh / 2)?,
            v: scale(v, w / 2, h / 2, self.ow / 2, self.oh / 2)?,
        };
        let au = self.enc.try_encode(&f).map_err(|e| e.to_string())?;
        let mut sample = Vec::new();
        let mut key = false;
        let mut pictures = 0;
        for n in nal_units(&au) {
            match n[0] & 31 {
                7 => {
                    if !self.sps.is_empty() && self.sps != n {
                        return Err("Changing encoder SPS".into());
                    }
                    self.sps = n.to_vec();
                }
                8 => {
                    self.pps = n.to_vec();
                }
                5 => {
                    key = true;
                    pictures += 1;
                    push32(&mut sample, n.len() as u32);
                    sample.extend_from_slice(n);
                }
                1 => {
                    pictures += 1;
                    push32(&mut sample, n.len() as u32);
                    sample.extend_from_slice(n);
                }
                6 => {
                    push32(&mut sample, n.len() as u32);
                    sample.extend_from_slice(n);
                }
                _ => {}
            }
        }
        if pictures != 1 {
            return Err("Encoder did not return exactly one picture per frame.".into());
        }
        self.bytes += sample.len();
        if self.bytes > MAX_OUTPUT {
            return Err(
                "Output would exceed the 500 MB memory budget. Reduce resolution or raise QP."
                    .into(),
            );
        }
        self.samples.push(sample);
        if key {
            self.keys.push(self.samples.len() as u32);
        }
        Ok(())
    }
}
fn annex(n: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(&[0, 0, 0, 1]);
    out.extend_from_slice(n);
}
fn hvcc(b: &[u8]) -> Result<(u8, Vec<u8>)> {
    let len = (b.get(21).ok_or("Truncated hvcC")? & 3) + 1;
    let arrays = *b.get(22).ok_or("Truncated hvcC")?;
    let mut p = 23;
    let mut out = Vec::new();
    for _ in 0..arrays {
        p += 1;
        let n = u16at(b, p)?;
        p += 2;
        for _ in 0..n {
            let l = u16at(b, p)? as usize;
            p += 2;
            annex(b.get(p..p + l).ok_or("Bad HEVC configuration")?, &mut out);
            p += l;
        }
    }
    Ok((len, out))
}
fn encode(t: &Track, s: &Settings) -> Result<(Encoded, Vec<u32>, i64, Vec<u8>)> {
    let b = t.entry.1;
    let w = u16at(b, 24)? as u32;
    let h = u16at(b, 26)? as u32;
    if w == 0
        || h == 0
        || !w.is_multiple_of(2)
        || !h.is_multiple_of(2)
        || w.max(h) > 4096
        || u64::from(w) * u64::from(h) > 9_000_000
    {
        return Err("Video must be even-sized and no larger than 4K.".into());
    }
    let c = boxes(b.get(78..).ok_or("Truncated visual sample entry")?)?;
    let mut cols = Vec::new();
    for &(tag, val) in &c {
        if matches!(tag, b"dvcC" | b"dvvC" | b"mdcv" | b"clli") && !s.allow_color_loss {
            return Err("Dolby Vision/HDR detected. Original retained for color safety.".into());
        }
        if tag == b"colr" {
            if val.len() < 10 || !matches!(&val[..4], b"nclx" | b"nclc") {
                if !s.allow_color_loss {
                    return Err("Video color profile cannot safely be transferred.".into());
                }
            } else {
                let prim = u16at(val, 4)?;
                let trans = u16at(val, 6)?;
                let matrix = u16at(val, 8)?;
                if (!matches!(prim, 1 | 2 | 5 | 6)
                    || !matches!(trans, 1 | 2 | 6 | 13)
                    || !matches!(matrix, 1 | 2 | 5 | 6)
                    || val.get(10).is_some_and(|v| v & 128 != 0))
                    && !s.allow_color_loss
                {
                    return Err(
                        "Nonstandard or HDR/full-range video: original retained for color safety."
                            .into(),
                    );
                }
                cols.extend(boxout(tag, val));
            }
        } else if tag == b"pasp" {
            cols.extend(boxout(tag, val));
        } else if tag == b"clap" {
            return Err("Clean-aperture video is not supported; original retained.".into());
        }
    }
    let (ow, oh) = dimensions(w, h, s.video_max_edge);
    let (ow, oh) = (ow.max(2) & !1, oh.max(2) & !1);
    let total: u64 = t.dur.iter().map(|&x| u64::from(x)).sum();
    let fps = t.samples.len() as f64 * t.scale as f64 / total as f64;
    if fps < 1.0 || fps > 120.0 || total as f64 / t.scale as f64 > 600.0 {
        return Err("Supported video range: 1–120 fps, up to 10 minutes.".into());
    }
    let mut cfg = EncoderConfig::new(ow as usize, oh as usize);
    cfg.qp = s.video_qp;
    cfg.bitrate = s.video_bitrate;
    cfg.framerate = fps as f32;
    cfg.gop_size = (fps * 2.0).round() as u32;
    cfg.mbtree = false;
    cfg.bframes = 0;
    cfg.preset = match s.video_preset.as_str() {
        "fast" => Preset::Fast,
        "quality" => Preset::Quality,
        _ => Preset::Balanced,
    };
    let enc = Encoder::new(cfg).map_err(|e| e.to_string())?;
    let mut out = Encoded {
        samples: vec![],
        bytes: 0,
        keys: vec![],
        sps: vec![],
        pps: vec![],
        enc,
        w,
        h,
        ow,
        oh,
    };
    if t.entry.0 == b"avc1" {
        let avc = get(&c, b"avcC")?;
        let length_size = (avc.get(4).ok_or("Truncated avcC")? & 3) + 1;
        let mut pos = 6;
        let mut initial = Vec::new();
        let ns = avc.get(5).ok_or("Truncated avcC")? & 31;
        for _ in 0..ns {
            let l = u16at(avc, pos)? as usize;
            pos += 2;
            annex(avc.get(pos..pos + l).ok_or("Invalid SPS")?, &mut initial);
            pos += l;
        }
        let np = *avc.get(pos).ok_or("Missing PPS")?;
        pos += 1;
        for _ in 0..np {
            let l = u16at(avc, pos)? as usize;
            pos += 2;
            annex(avc.get(pos..pos + l).ok_or("Invalid PPS")?, &mut initial);
            pos += l;
        }
        let mut d = rust_h264::decoder::OrderedDecoder::new();
        for n in rust_h264::nal::parse_annex_b(&initial) {
            d.decode_nal(&n).map_err(|e| format!("AVC decode: {e:?}"))?;
        }
        for sample in &t.samples {
            for n in rust_h264::nal::parse_avcc(sample, length_size as _) {
                for f in d.decode_nal(&n).map_err(|e| format!("AVC decode: {e:?}"))? {
                    out.frame(f.width, f.height, &f.y, &f.u, &f.v)?;
                }
            }
        }
        for f in d.flush() {
            out.frame(f.width, f.height, &f.y, &f.u, &f.v)?;
        }
    } else {
        let (len, init) = hvcc(get(&c, b"hvcC")?)?;
        let mut d = rust_h265::Decoder::new().with_display_order();
        for n in rust_h265::parse_annex_b(&init) {
            d.decode_nal(&n)
                .map_err(|e| format!("HEVC config: {e:?}"))?;
        }
        macro_rules! frame {
            ($f:expr) => {{
                let f = $f;
                out.frame(
                    f.width as u32,
                    f.height as u32,
                    f.y.as_u8().ok_or("Only 8-bit video is supported")?,
                    f.u.as_u8().ok_or("Only 8-bit video is supported")?,
                    f.v.as_u8().ok_or("Only 8-bit video is supported")?,
                )?;
            }};
        }
        for sample in &t.samples {
            for n in rust_h265::parse_hvcc(sample, len) {
                d.decode_nal(&n)
                    .map_err(|e| format!("HEVC decode: {e:?}"))?;
            }
            while let Some(f) = d.next_output() {
                frame!(f);
            }
        }
        while let Some(f) = d.flush() {
            frame!(f);
        }
    }
    if out.samples.len() != t.samples.len() || out.sps.len() < 4 || out.pps.is_empty() {
        return Err("Decoded frame count differs from source; original retained.".into());
    }
    let mut pts = t.pts.clone();
    pts.sort_unstable();
    let first = pts[0];
    let mut dur = Vec::new();
    for x in pts.windows(2) {
        let d = x[1] - x[0];
        if d <= 0 || d > u32::MAX as i64 {
            return Err("Non-monotonic video presentation clock".into());
        }
        dur.push(d as u32);
    }
    let mut last = total as i64 - (pts[pts.len() - 1] - first);
    if last <= 0 {
        // Variable frame rate with reordering: the presentation span can exceed
        // the decode-time total. Keep the last-presented frame's own duration.
        let (index, _) = t
            .pts
            .iter()
            .enumerate()
            .max_by_key(|&(_, &p)| p)
            .ok_or("Empty video track")?;
        last = i64::from(t.dur[index]);
    }
    if last <= 0 || last > u32::MAX as i64 {
        return Err("Cannot preserve original video duration.".into());
    }
    dur.push(last as u32);
    Ok((out, dur, first, cols))
}
fn sample_entry(t: &Track, e: &Encoded, cols: &[u8]) -> Result<Vec<u8>> {
    let mut b = t.entry.1[..78].to_vec();
    b[24..26].copy_from_slice(&(e.ow as u16).to_be_bytes());
    b[26..28].copy_from_slice(&(e.oh as u16).to_be_bytes());
    b[42..74].fill(0);
    let label = b"Medafold AVC";
    b[42] = label.len() as u8;
    b[43..43 + label.len()].copy_from_slice(label);
    let mut avc = vec![1, e.sps[1], e.sps[2], e.sps[3], 255, 225];
    avc.extend_from_slice(&(e.sps.len() as u16).to_be_bytes());
    avc.extend_from_slice(&e.sps);
    avc.push(1);
    avc.extend_from_slice(&(e.pps.len() as u16).to_be_bytes());
    avc.extend_from_slice(&e.pps);
    b.extend(boxout(b"avcC", &avc));
    b.extend_from_slice(cols);
    let mut sd = vec![0, 0, 0, 0, 0, 0, 0, 1];
    sd.extend(boxout(b"avc1", &b));
    Ok(boxout(b"stsd", &sd))
}
fn timing(d: &[u32]) -> Vec<u8> {
    let mut runs: Vec<(u32, u32)> = vec![];
    for &x in d {
        if let Some((n, v)) = runs.last_mut() {
            if *v == x {
                *n += 1;
                continue;
            }
        }
        runs.push((1, x));
    }
    let mut a = vec![runs.len() as u32];
    for (n, d) in runs {
        a.extend([n, d]);
    }
    full(b"stts", &a)
}
/// Remove references to omitted tracks from a `tref` payload; None if nothing remains.
fn filter_tref(payload: &[u8], dropped: &[u32]) -> Result<Option<Vec<u8>>> {
    let mut out = Vec::new();
    for (tag, ids) in boxes(payload)? {
        let mut kept = Vec::new();
        for id in ids.chunks(4) {
            let id: [u8; 4] = id.try_into().map_err(|_| "Invalid track reference")?;
            if !dropped.contains(&u32::from_be_bytes(id)) {
                kept.extend_from_slice(&id);
            }
        }
        if !kept.is_empty() {
            out.extend(boxout(tag, &kept));
        }
    }
    Ok((!out.is_empty()).then_some(out))
}
fn rewrite_track(
    t: &Track,
    offsets: &[u32],
    sizes: &[u32],
    new: Option<(&Encoded, &[u32], i64, &[u8])>,
    dropped: &[u32],
) -> Result<Vec<u8>> {
    let mut st = Vec::new();
    let old = boxes(t.stbl)?;
    if let Some((e, d, first, cols)) = new {
        st.extend(sample_entry(t, e, cols)?);
        st.extend(timing(d));
        if first != 0 {
            if first < i32::MIN as i64 || first > i32::MAX as i64 {
                return Err("Composition offset out of range".into());
            }
            let mut c = vec![1, 0, 0, 0];
            for x in [1, sizes.len() as u32, first as i32 as u32] {
                push32(&mut c, x);
            }
            st.extend(boxout(b"ctts", &c));
        }
        let mut k = vec![e.keys.len() as u32];
        k.extend_from_slice(&e.keys);
        st.extend(full(b"stss", &k));
    } else {
        for (tag, v) in old {
            if !matches!(tag, b"stco" | b"co64" | b"stsc" | b"stsz") {
                st.extend(boxout(tag, v));
            }
        }
    }
    let mut a = vec![offsets.len() as u32];
    a.extend_from_slice(offsets);
    st.extend(full(b"stco", &a));
    st.extend(full(b"stsc", &[1, 1, 1, 1]));
    let mut a = vec![0, sizes.len() as u32];
    a.extend_from_slice(sizes);
    st.extend(full(b"stsz", &a));
    let mut tr = vec![];
    for (tag, v) in boxes(t.raw)? {
        if tag == b"tref" {
            if let Some(kept) = filter_tref(v, dropped)? {
                tr.extend(boxout(tag, &kept));
            }
            continue;
        }
        if tag != b"mdia" {
            tr.extend(boxout(tag, v));
            continue;
        }
        let mut md = vec![];
        for (tag, v) in boxes(v)? {
            if tag != b"minf" {
                md.extend(boxout(tag, v));
                continue;
            }
            let mut mi = vec![];
            for (tag, v) in boxes(v)? {
                mi.extend(boxout(tag, if tag == b"stbl" { &st } else { v }));
            }
            md.extend(boxout(b"minf", &mi));
        }
        tr.extend(boxout(b"mdia", &md));
    }
    Ok(boxout(b"trak", &tr))
}
fn movie_creation_time(mvhd: &[u8]) -> Option<i64> {
    let seconds = match mvhd.first()? {
        0 => u64::from(u32at(mvhd, 4).ok()?),
        1 => u64at(mvhd, 4).ok()?,
        _ => return None,
    };
    if seconds == 0 {
        return None;
    }
    let unix = i64::try_from(seconds).ok()?.checked_sub(2_082_844_800)?;
    // Limit dates to the representable, practical media provenance range.
    if (-2_082_844_800..=253_402_300_799).contains(&unix) {
        Some(unix)
    } else {
        None
    }
}
pub fn convert(bytes: &[u8], ext: &str, s: &Settings) -> Result<Output> {
    let top = boxes(bytes)?;
    if opt(&top, b"moof").is_some() {
        return Err("Fragmented MP4 not supported.".into());
    }
    let moov = boxes(get(&top, b"moov")?)?;
    let movie_created_unix = opt(&moov, b"mvhd").and_then(movie_creation_time);
    if opt(&moov, b"mvex").is_some() {
        return Err("Fragmented movie not supported.".into());
    }
    let mut tracks = vec![];
    let mut dropped = vec![];
    for &(tag, v) in &moov {
        if tag == b"trak" {
            if auxiliary_handler(&handler(v)?) {
                dropped.push(track_id(v)?);
            } else {
                tracks.push(track(v, bytes)?);
            }
        }
    }
    if tracks.iter().filter(|t| t.video).count() != 1 {
        return Err("Exactly one video track required.".into());
    }
    let v = tracks.iter().find(|t| t.video).unwrap();
    let (e, d, first, cols) = encode(v, s)?;
    let ftyp = boxout(b"ftyp", b"isom\0\0\x02\0isomiso2avc1mp41");
    let track_samples: Vec<Vec<&[u8]>> = tracks
        .iter()
        .map(|t| {
            if t.video {
                e.samples.iter().map(Vec::as_slice).collect()
            } else {
                t.samples.clone()
            }
        })
        .collect();
    let media_len: usize = track_samples.iter().flatten().map(|x| x.len()).sum();
    if ftyp.len() + media_len > MAX_OUTPUT {
        return Err("Output would exceed the 500 MB memory budget.".into());
    }
    // Fast start: moov precedes mdat so playback can begin before the whole file
    // is read. Chunk offsets depend on the moov size, which does not depend on
    // the offset values, so build once to measure and once with final offsets.
    // Interleave samples by decode time so a progressive reader receives audio
    // and video together rather than all video first.
    let mut order: Vec<(f64, usize, usize)> =
        Vec::with_capacity(track_samples.iter().map(Vec::len).sum());
    for (ti, t) in tracks.iter().enumerate() {
        let durations: &[u32] = if t.video { &d } else { &t.dur };
        let mut dts = 0u64;
        for (si, &duration) in durations.iter().enumerate().take(track_samples[ti].len()) {
            order.push((dts as f64 / f64::from(t.scale), ti, si));
            dts += u64::from(duration);
        }
    }
    order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut relative: Vec<Vec<usize>> = track_samples.iter().map(|s| vec![0; s.len()]).collect();
    let mut at = 0usize;
    for &(_, ti, si) in &order {
        relative[ti][si] = at;
        at += track_samples[ti][si].len();
    }
    let build_moov = |base: usize| -> Result<Vec<u8>> {
        let mut rebuilt = vec![];
        for (ti, (t, samples)) in tracks.iter().zip(&track_samples).enumerate() {
            let mut offsets = Vec::with_capacity(samples.len());
            let mut sizes = Vec::with_capacity(samples.len());
            for (si, x) in samples.iter().enumerate() {
                offsets.push(
                    u32::try_from(base + relative[ti][si])
                        .map_err(|_| "Output too large for 32-bit offsets")?,
                );
                sizes.push(x.len() as u32);
            }
            let new = if t.video {
                Some((&e, d.as_slice(), first, cols.as_slice()))
            } else {
                None
            };
            rebuilt.push(rewrite_track(t, &offsets, &sizes, new, &dropped)?);
        }
        let mut m = vec![];
        let mut i = 0;
        for &(tag, v) in &moov {
            if tag == b"trak" {
                if !auxiliary_handler(&handler(v)?) {
                    m.extend_from_slice(&rebuilt[i]);
                    i += 1;
                }
            } else if s.preserve_metadata || !matches!(tag, b"udta" | b"meta") {
                m.extend(boxout(tag, v));
            }
        }
        Ok(boxout(b"moov", &m))
    };
    let moov_len = build_moov(0)?.len();
    if ftyp.len() + moov_len + 8 + media_len > MAX_OUTPUT {
        return Err("Output would exceed the 500 MB memory budget.".into());
    }
    let moov_box = build_moov(ftyp.len() + moov_len + 8)?;
    debug_assert_eq!(moov_box.len(), moov_len);
    let mut result = Vec::with_capacity(ftyp.len() + moov_box.len() + 8 + media_len);
    result.extend_from_slice(&ftyp);
    result.extend_from_slice(&moov_box);
    push32(
        &mut result,
        u32::try_from(media_len + 8).map_err(|_| "Output too large")?,
    );
    result.extend_from_slice(b"mdat");
    for &(_, ti, si) in &order {
        result.extend_from_slice(track_samples[ti][si]);
    }
    let mut notes=vec!["H.264 MP4; audio samples copied unchanged. Original movie timing, rotation and edit lists retained.".into(),"Container tags preserved where possible; codec-specific metadata is not transferred. Video quality is QP-based, not objectively verified.".into()];
    if s.allow_color_loss {
        notes.push(
            "Color approximation permitted; full-range/HDR inputs may look different.".into(),
        );
    }
    if cols.is_empty() {
        notes.push("No supported explicit video color tag; player defaults apply.".into());
    }
    if !dropped.is_empty() {
        notes.push(format!("{} timecode/timed-metadata track(s) omitted (no picture or sound); keep the original if you rely on them.", dropped.len()));
    }
    if e.ow != e.w || e.oh != e.h {
        notes.push("Resized video; original track display geometry retained.".into());
    }
    let _ = ext;
    let skipped = false;
    if result.len() >= bytes.len() {
        notes.push("Encoded output is not smaller than source; retained for review. File size does not cancel processing.".into());
    }
    Ok(Output {
        bytes: if skipped { vec![] } else { result },
        info: Info {
            extension: "mp4".into(),
            width: e.ow,
            height: e.oh,
            notes,
            psnr: None,
            skipped,
            metadata: Some(MetadataSummary {
                movie_created_unix,
                ..Default::default()
            }),
        },
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn track_references_to_omitted_tracks_are_removed() {
        let mut tref = boxout(b"tmcd", &[0, 0, 0, 3]);
        tref.extend(boxout(b"cdsc", &[0, 0, 0, 2, 0, 0, 0, 3]));
        let kept = filter_tref(&tref, &[3]).unwrap().unwrap();
        assert_eq!(
            boxes(&kept).unwrap(),
            vec![(&b"cdsc"[..], &[0, 0, 0, 2][..])]
        );
        assert_eq!(
            filter_tref(&boxout(b"tmcd", &[0, 0, 0, 3]), &[3]).unwrap(),
            None
        );
        assert!(auxiliary_handler(b"tmcd") && auxiliary_handler(b"meta"));
        assert!(!auxiliary_handler(b"sbtl") && !auxiliary_handler(b"text"));
    }
    #[test]
    fn invalid_boxes() {
        assert!(boxes(b"\0\0\0\x40abcd").is_err());
    }
    #[test]
    fn roundtrip_box() {
        let b = boxout(b"test", b"abc");
        assert_eq!(boxes(&b).unwrap()[0], (&b"test"[..], &b"abc"[..]));
    }
    #[test]
    fn annex_split() {
        assert_eq!(
            nal_units(b"\0\0\x01\x67\x22\0\0\0\x01\x68"),
            vec![&b"\x67\x22"[..], &b"\x68"[..]]
        );
    }
}
