//! In-place EXIF (TIFF) geometry update after pixels are physically
//! re-oriented or resized, so that embedded measurement metadata never
//! contradicts the written image.
//!
//! Updated (IFD0 and the Exif IFD): ImageWidth/ImageLength,
//! PixelXDimension/PixelYDimension (set to the output size), XResolution/
//! YResolution and FocalPlaneX/YResolution (rescaled so that the physical
//! size is unchanged, axes swapped for a 90° transform), SubjectArea and
//! SubjectLocation (pixel coordinates mapped through the orientation and
//! the resize). Orientation becomes 1 when the transform was applied.
//! Anything with an unexpected type, count or offset is an error: callers
//! then retain the original (Auto) or omit EXIF with a note (explicit).
//! Maker notes are opaque vendor data and are not interpreted.

#[derive(Clone, Copy, Debug)]
pub(crate) struct Geometry {
    /// Size of the source image as stored, before any orientation transform.
    pub stored_w: u32,
    pub stored_h: u32,
    /// EXIF orientation (1..=8) that was physically applied to the pixels;
    /// `None` when an unknown transform may have been applied (HEIF irot/imir).
    pub transform: Option<u8>,
    pub out_w: u32,
    pub out_h: u32,
}

impl Geometry {
    fn transposed(&self) -> bool { matches!(self.transform, Some(5..=8)) }
    fn upright(&self) -> (u32, u32) { if self.transposed() { (self.stored_h, self.stored_w) } else { (self.stored_w, self.stored_h) } }
}

#[derive(Debug, Default)]
pub(crate) struct Updated { pub changed: Vec<&'static str>, pub removed: Vec<&'static str> }

const IMAGE_WIDTH: u16 = 0x0100;
const IMAGE_LENGTH: u16 = 0x0101;
const ORIENTATION: u16 = 0x0112;
const X_RESOLUTION: u16 = 0x011a;
const Y_RESOLUTION: u16 = 0x011b;
const EXIF_IFD: u16 = 0x8769;
const SUBJECT_AREA: u16 = 0x9214;
const PIXEL_X: u16 = 0xa002;
const PIXEL_Y: u16 = 0xa003;
const FOCAL_X: u16 = 0xa20e;
const FOCAL_Y: u16 = 0xa20f;
const SUBJECT_LOCATION: u16 = 0xa214;

/// Property names that, in an XMP packet, describe pixel geometry or
/// physical resolution. Medafold does not rewrite XMP, so such a packet
/// cannot be carried into a resized or re-oriented image.
pub(crate) const XMP_GEOMETRY: &[&str] = &[
    "ImageWidth", "ImageLength", "PixelXDimension", "PixelYDimension", "XResolution", "YResolution",
    "FocalPlaneXResolution", "FocalPlaneYResolution", "SubjectArea", "SubjectLocation",
];
pub(crate) fn xmp_has_geometry(xmp: &[u8]) -> bool {
    XMP_GEOMETRY.iter().any(|k| xmp.windows(k.len()).any(|w| w == k.as_bytes()))
}

/// A TIFF block plus a map of its structure. Every value write is checked
/// against the map: it must fall entirely inside the value bytes of exactly
/// one entry, and an out-of-line value must not overlap the header, any IFD
/// structure or another entry's data. Writes are recorded so the result can
/// be checked for changes outside them.
struct Tiff<'a> {
    b: &'a mut Vec<u8>,
    le: bool,
    ifd0: usize,
    /// IFD structure ranges (count, entries, next-IFD pointer).
    ifds: Vec<(usize, usize)>,
    /// Value ranges of every entry in every mapped IFD: (start, end, inline).
    data: Vec<(usize, usize, bool)>,
    written: Vec<(usize, usize)>,
}

fn overlaps(a: (usize, usize), b: (usize, usize)) -> bool { a.0 < b.1 && b.0 < a.1 }
fn unit(typ: u16) -> Option<usize> { match typ { 1 | 2 | 6 | 7 => Some(1), 3 | 8 => Some(2), 4 | 9 | 11 | 13 => Some(4), 5 | 10 | 12 => Some(8), _ => None } }
const SUB_IFDS: [u16; 3] = [EXIF_IFD, 0x8825 /* GPS */, 0xa005 /* Interoperability */];

impl Tiff<'_> {
    fn r16(&self, p: usize) -> Result<u16, String> {
        let x: [u8; 2] = self.b.get(p..p + 2).ok_or("EXIF: offset out of range")?.try_into().map_err(|_| "EXIF")?;
        Ok(if self.le { u16::from_le_bytes(x) } else { u16::from_be_bytes(x) })
    }
    fn r32(&self, p: usize) -> Result<u32, String> {
        let x: [u8; 4] = self.b.get(p..p + 4).ok_or("EXIF: offset out of range")?.try_into().map_err(|_| "EXIF")?;
        Ok(if self.le { u32::from_le_bytes(x) } else { u32::from_be_bytes(x) })
    }
    fn raw(&mut self, p: usize, d: &[u8]) -> Result<(), String> {
        self.b.get_mut(p..p + d.len()).ok_or("EXIF: offset out of range")?.copy_from_slice(d);
        Ok(())
    }
    /// Check that `[p, p+len)` lies inside exactly one entry's value bytes
    /// and touches no other structure, then record it as written.
    fn target(&mut self, p: usize, len: usize) -> Result<(), String> {
        let w = (p, p + len);
        let owners: Vec<(usize, usize, bool)> = self.data.iter().copied().filter(|&(s, e, _)| s <= w.0 && w.1 <= e).collect();
        if owners.len() != 1 { return Err("EXIF: a geometry value shares its bytes with another field".into()); }
        let (os, oe, inline) = owners[0];
        if self.data.iter().any(|&(s, e, _)| (s, e) != (os, oe) && overlaps((s, e), w)) {
            return Err("EXIF: a geometry value overlaps another field's data".into());
        }
        if !inline && (w.0 < 8 || self.ifds.iter().any(|&r| overlaps(r, w))) {
            return Err("EXIF: a geometry value points into the TIFF header or a directory".into());
        }
        self.written.push(w);
        Ok(())
    }
    fn w16(&mut self, p: usize, v: u16) -> Result<(), String> {
        self.target(p, 2)?;
        let d = if self.le { v.to_le_bytes() } else { v.to_be_bytes() };
        self.raw(p, &d)
    }
    fn w32(&mut self, p: usize, v: u32) -> Result<(), String> {
        self.target(p, 4)?;
        let d = if self.le { v.to_le_bytes() } else { v.to_be_bytes() };
        self.raw(p, &d)
    }
    /// Map IFD0, the Exif, GPS and Interoperability IFDs and IFD1, with the
    /// value range of every entry. Directories must not overlap the header,
    /// each other or out-of-line data, and no IFD may be referenced twice.
    fn build_map(&mut self) -> Result<(), String> {
        self.ifds.clear();
        self.data.clear();
        let mut todo = vec![self.ifd0];
        let mut seen: Vec<usize> = Vec::new();
        while let Some(ifd) = todo.pop() {
            if seen.contains(&ifd) { return Err("EXIF: a directory is referenced twice".into()); }
            if seen.len() >= 8 { return Err("EXIF: too many directories".into()); }
            seen.push(ifd);
            let es = self.entries(ifd)?;
            self.ifds.push((ifd, ifd + 2 + 12 * es.len() + 4));
            for e in es {
                let (typ, count, at) = self.layout(e)?;
                let size = count as usize * unit(typ).unwrap_or(1);
                // TIFF stores a value inline exactly when it fits in 4 bytes;
                // the offset's numeric value never decides this.
                self.data.push((at, at + size, size <= 4));
                if SUB_IFDS.contains(&self.r16(e)?) {
                    if !matches!(typ, 4 | 13) || count != 1 { return Err("EXIF: unexpected sub-directory pointer".into()); }
                    todo.push(usize::try_from(self.r32(e + 8)?).map_err(|_| "EXIF")?);
                }
            }
            if ifd == self.ifd0 {
                let next_at = self.ifds.last().expect("pushed above").1 - 4;
                let next = usize::try_from(self.r32(next_at)?).map_err(|_| "EXIF")?;
                if next != 0 { todo.push(next); }
            }
        }
        for (i, &a) in self.ifds.iter().enumerate() {
            if a.0 < 8 { return Err("EXIF: a directory overlaps the TIFF header".into()); }
            if self.ifds[i + 1..].iter().any(|&b| overlaps(a, b)) { return Err("EXIF: directories overlap".into()); }
        }
        for &(s, e, inline) in &self.data {
            if !inline && e > s && (s < 8 || self.ifds.iter().any(|&r| overlaps(r, (s, e)))) {
                return Err("EXIF: field data overlaps the TIFF header or a directory".into());
            }
        }
        Ok(())
    }
    /// Entry offsets of the IFD at `ifd`.
    fn entries(&self, ifd: usize) -> Result<Vec<usize>, String> {
        let n = usize::from(self.r16(ifd)?);
        if n > 1000 { return Err("EXIF: implausible IFD entry count".into()); }
        let end = ifd + 2 + n * 12 + 4;
        if end > self.b.len() { return Err("EXIF: IFD extends past the end of the block".into()); }
        Ok((0..n).map(|i| ifd + 2 + 12 * i).collect())
    }
    fn find(&self, ifd: usize, tag: u16) -> Result<Option<usize>, String> {
        for e in self.entries(ifd)? { if self.r16(e)? == tag { return Ok(Some(e)); } }
        Ok(None)
    }
    /// (type, count, data offset) of an entry, checked against the block.
    fn layout(&self, e: usize) -> Result<(u16, u32, usize), String> {
        let typ = self.r16(e + 2)?;
        let count = self.r32(e + 4)?;
        let unit = match typ { 1 | 2 | 6 | 7 => 1, 3 | 8 => 2, 4 | 9 | 11 | 13 => 4, 5 | 10 | 12 => 8, _ => return Err(format!("EXIF: unknown field type {typ}")) };
        let size = usize::try_from(count).map_err(|_| "EXIF")?.checked_mul(unit).ok_or("EXIF: field too large")?;
        let at = if size <= 4 { e + 8 } else { usize::try_from(self.r32(e + 8)?).map_err(|_| "EXIF")? };
        if at.checked_add(size).is_none_or(|end| end > self.b.len()) { return Err("EXIF: field data out of range".into()); }
        Ok((typ, count, at))
    }
    fn remove(&mut self, ifd: usize, e: usize) -> Result<(), String> {
        let n = usize::from(self.r16(ifd)?);
        let end = ifd + 2 + n * 12 + 4;
        self.b.copy_within(e + 12..end, e);
        self.b[end - 12..end].fill(0);
        let d = if self.le { ((n - 1) as u16).to_le_bytes() } else { ((n - 1) as u16).to_be_bytes() };
        self.raw(ifd, &d)?;
        self.written.push((ifd, end));
        self.build_map()
    }
}

fn gcd(mut a: u64, mut b: u64) -> u64 { while b != 0 { (a, b) = (b, a % b); } a }

/// `value * mul / div` for an unsigned rational, as exactly as fits in 32 bits.
fn scale_rational(num: u32, den: u32, mul: u32, div: u32) -> Result<(u32, u32), String> {
    if den == 0 || div == 0 { return Err("EXIF: zero denominator in a resolution".into()); }
    let (mut n, mut d) = (u64::from(num) * u64::from(mul), u64::from(den) * u64::from(div));
    let g = gcd(n, d).max(1);
    (n, d) = (n / g, d / g);
    if n <= u64::from(u32::MAX) && d <= u64::from(u32::MAX) { return Ok((n as u32, d as u32)); }
    // Keep the original denominator and round the numerator.
    let v = (u64::from(num) as f64 * f64::from(mul) / f64::from(div)).round();
    if v > f64::from(u32::MAX) { return Err("EXIF: resolution out of range".into()); }
    Ok((v as u32, den))
}

/// Map a stored-image pixel coordinate to the upright image (EXIF orientation semantics).
fn orient_point(o: u8, x: i64, y: i64, w: i64, h: i64) -> (i64, i64) {
    match o {
        2 => (w - 1 - x, y),
        3 => (w - 1 - x, h - 1 - y),
        4 => (x, h - 1 - y),
        5 => (y, x),
        6 => (h - 1 - y, x),
        7 => (h - 1 - y, w - 1 - x),
        8 => (y, w - 1 - x),
        _ => (x, y),
    }
}

/// Update `tiff` (a TIFF stream without the `Exif\0\0` prefix) for the
/// given geometry change. On error the buffer may be partly modified: use a
/// copy when the original must survive a failure.
pub(crate) fn update(tiff: &mut Vec<u8>, g: &Geometry) -> Result<Updated, String> {
    if g.stored_w == 0 || g.stored_h == 0 || g.out_w == 0 || g.out_h == 0 { return Err("EXIF: zero dimension".into()); }
    let le = match tiff.get(..2) { Some(b"II") => true, Some(b"MM") => false, _ => return Err("EXIF: not a TIFF stream".into()) };
    let before = tiff.clone();
    let mut t = Tiff { b: tiff, le, ifd0: 0, ifds: Vec::new(), data: Vec::new(), written: Vec::new() };
    if t.r16(2)? != 42 { return Err("EXIF: bad TIFF magic".into()); }
    let ifd0 = usize::try_from(t.r32(4)?).map_err(|_| "EXIF")?;
    t.ifd0 = ifd0;
    t.build_map()?;
    let exif_ifd = match t.find(ifd0, EXIF_IFD)? {
        Some(e) => {
            let (typ, count, _) = t.layout(e)?;
            if !matches!(typ, 4 | 13) || count != 1 { return Err("EXIF: unexpected Exif IFD pointer".into()); }
            let p = usize::try_from(t.r32(e + 8)?).map_err(|_| "EXIF")?;
            if p == ifd0 { return Err("EXIF: Exif IFD loops to IFD0".into()); }
            t.entries(p)?;
            Some(p)
        }
        None => None,
    };
    let mut up = Updated::default();
    let ifds: Vec<usize> = std::iter::once(ifd0).chain(exif_ifd).collect();
    let (uw, uh) = g.upright();
    // One ratio for both axes, as for JFIF: the resize keeps the aspect
    // ratio up to a pixel of rounding, so physical size stays isotropic.
    let (mul, div) = (g.out_w.max(g.out_h), uw.max(uh));

    for &ifd in &ifds {
        // Dimensions.
        for (tag, value, name) in [(IMAGE_WIDTH, g.out_w, "ImageWidth"), (IMAGE_LENGTH, g.out_h, "ImageLength"), (PIXEL_X, g.out_w, "PixelXDimension"), (PIXEL_Y, g.out_h, "PixelYDimension")] {
            let Some(e) = t.find(ifd, tag)? else { continue };
            let (typ, count, at) = t.layout(e)?;
            match (typ, count) {
                (3, 1) => t.w16(at, u16::try_from(value).map_err(|_| "EXIF: dimension exceeds a SHORT field")?)?,
                (4, 1) => t.w32(at, value)?,
                _ => return Err(format!("EXIF: {name} has an unexpected layout")),
            }
            up.changed.push(name);
        }
        // Resolutions, as (X, Y) pairs.
        for (tx, ty, name) in [(X_RESOLUTION, Y_RESOLUTION, "X/YResolution"), (FOCAL_X, FOCAL_Y, "FocalPlaneX/YResolution")] {
            let ex = t.find(ifd, tx)?;
            let ey = t.find(ifd, ty)?;
            if ex.is_none() && ey.is_none() { continue; }
            let read = |t: &Tiff, e: Option<usize>| -> Result<Option<(usize, u32, u32)>, String> {
                let Some(e) = e else { return Ok(None) };
                let (typ, count, at) = t.layout(e)?;
                if typ != 5 || count != 1 { return Err(format!("EXIF: {name} has an unexpected layout")); }
                Ok(Some((at, t.r32(at)?, t.r32(at + 4)?)))
            };
            let (x, y) = (read(&t, ex)?, read(&t, ey)?);
            let equal = match (x, y) { (Some((_, a, b)), Some((_, c, d))) => u64::from(a) * u64::from(d) == u64::from(c) * u64::from(b), _ => false };
            // Source value for each output axis.
            let (sx, sy) = match g.transform {
                Some(_) if g.transposed() => (y, x),
                Some(_) => (x, y),
                None if equal => (x, y),
                None => return Err(format!("EXIF: {name} differs per axis and the applied transform is unknown")),
            };
            if (sx.is_some() != x.is_some()) || (sy.is_some() != y.is_some()) { return Err(format!("EXIF: unpaired {name} cannot be rotated")); }
            for (dst, src) in [(x, sx), (y, sy)] {
                if let (Some((at, _, _)), Some((_, n, d))) = (dst, src) {
                    let (n2, d2) = scale_rational(n, d, mul, div)?;
                    t.w32(at, n2)?;
                    t.w32(at + 4, d2)?;
                }
            }
            up.changed.push(name);
        }
        // Orientation.
        if let (Some(o), Some(e)) = (g.transform, t.find(ifd, ORIENTATION)?) {
            if o != 1 {
                let (typ, count, at) = t.layout(e)?;
                if typ != 3 || count != 1 { return Err("EXIF: Orientation has an unexpected layout".into()); }
                t.w16(at, 1)?;
                up.changed.push("Orientation");
            }
        }
        // Subject coordinates (stored-image pixel coordinates).
        for (tag, name) in [(SUBJECT_AREA, "SubjectArea"), (SUBJECT_LOCATION, "SubjectLocation")] {
            let Some(e) = t.find(ifd, tag)? else { continue };
            let (typ, count, at) = t.layout(e)?;
            if typ != 3 || !(2..=4).contains(&count) || (tag == SUBJECT_LOCATION && count != 2) { return Err(format!("EXIF: {name} has an unexpected layout")); }
            let Some(o) = g.transform else {
                t.remove(ifd, e)?;
                up.removed.push(name);
                continue;
            };
            let v: Vec<i64> = (0..count as usize).map(|i| t.r16(at + 2 * i).map(i64::from)).collect::<Result<_, _>>()?;
            let (px, py) = orient_point(o, v[0], v[1], i64::from(g.stored_w), i64::from(g.stored_h));
            let sc = |val: i64, out: u32, src: u32| -> i64 { (val * i64::from(out) + i64::from(src) / 2) / i64::from(src) };
            let clamp = |val: i64, max: u32| -> u16 { val.clamp(0, i64::from(max.saturating_sub(1)).min(65535)) as u16 };
            let mut nv = vec![clamp(sc(px, g.out_w, uw), g.out_w), clamp(sc(py, g.out_h, uh), g.out_h)];
            match count {
                3 => nv.push(sc(v[2], mul, div).clamp(0, 65535) as u16),
                4 => {
                    let (aw, ah) = if g.transposed() { (v[3], v[2]) } else { (v[2], v[3]) };
                    nv.push(sc(aw, g.out_w, uw).clamp(0, 65535) as u16);
                    nv.push(sc(ah, g.out_h, uh).clamp(0, 65535) as u16);
                }
                _ => {}
            }
            for (i, x) in nv.into_iter().enumerate() { t.w16(at + 2 * i, x)?; }
            up.changed.push(name);
        }
    }
    // Revalidate: the structure must still parse, and no byte outside the
    // recorded value writes (and directories shortened by a removal) changed.
    t.build_map()?;
    let written = std::mem::take(&mut t.written);
    if let Some(i) = (0..before.len()).find(|&i| t.b[i] != before[i] && !written.iter().any(|&(s, e)| s <= i && i < e)) {
        return Err(format!("EXIF: update changed byte {i} outside its fields"));
    }
    Ok(up)
}

/// Dry run on a copy.
#[cfg(test)]
pub(crate) fn check(tiff: &[u8], g: &Geometry) -> Result<Updated, String> {
    let mut copy = tiff.to_vec();
    update(&mut copy, g)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Minimal TIFF builder: IFD0 entries plus an optional Exif IFD.
    pub(crate) fn build(le: bool, ifd0: &[(u16, u16, Vec<u8>)], exif: &[(u16, u16, Vec<u8>)]) -> Vec<u8> {
        let w16 = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let w32 = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let unit = |typ: u16| match typ { 3 => 2, 4 => 4, 5 => 8, _ => 1 };
        let mut out = if le { b"II".to_vec() } else { b"MM".to_vec() };
        out.extend_from_slice(&w16(42));
        out.extend_from_slice(&w32(8));
        let mut ifd0: Vec<(u16, u16, Vec<u8>)> = ifd0.to_vec();
        if !exif.is_empty() { ifd0.push((0x8769, 4, vec![0; 4])); }
        ifd0.sort_by_key(|e| e.0);
        let write_ifd = |out: &mut Vec<u8>, entries: &[(u16, u16, Vec<u8>)], start: usize| -> (usize, Option<usize>) {
            let data_start = start + 2 + entries.len() * 12 + 4;
            let mut data = Vec::new();
            let mut ptr_pos = None;
            out.extend_from_slice(&w16(entries.len() as u16));
            for (tag, typ, v) in entries {
                out.extend_from_slice(&w16(*tag));
                out.extend_from_slice(&w16(*typ));
                out.extend_from_slice(&w32((v.len() / unit(*typ)) as u32));
                if *tag == 0x8769 { ptr_pos = Some(out.len()); }
                if v.len() <= 4 { let mut x = v.clone(); x.resize(4, 0); out.extend_from_slice(&x); }
                else { out.extend_from_slice(&w32((data_start + data.len()) as u32)); data.extend_from_slice(v); }
            }
            out.extend_from_slice(&w32(0));
            out.extend_from_slice(&data);
            (data_start + data.len(), ptr_pos)
        };
        let (end, ptr) = write_ifd(&mut out, &ifd0, 8);
        if let Some(p) = ptr {
            let v = w32(end as u32);
            out[p..p + 4].copy_from_slice(&v);
            write_ifd(&mut out, exif, end);
        }
        out
    }
    pub(crate) fn short(le: bool, v: &[u16]) -> Vec<u8> { v.iter().flat_map(|x| if le { x.to_le_bytes() } else { x.to_be_bytes() }).collect() }
    pub(crate) fn long(le: bool, v: u32) -> Vec<u8> { if le { v.to_le_bytes().to_vec() } else { v.to_be_bytes().to_vec() } }
    pub(crate) fn rational(le: bool, n: u32, d: u32) -> Vec<u8> { [long(le, n), long(le, d)].concat() }

    /// Read back (tag → raw values) through the same reader.
    pub(crate) fn read(tiff: &[u8]) -> std::collections::BTreeMap<u16, Vec<u32>> {
        let mut b = tiff.to_vec();
        let le = &b[..2] == b"II";
        let t = Tiff { b: &mut b, le, ifd0: 0, ifds: Vec::new(), data: Vec::new(), written: Vec::new() };
        let ifd0 = t.r32(4).unwrap() as usize;
        let mut out = std::collections::BTreeMap::new();
        let mut ifds = vec![ifd0];
        if let Some(e) = t.find(ifd0, EXIF_IFD).unwrap() { ifds.push(t.r32(e + 8).unwrap() as usize); }
        for ifd in ifds {
            for e in t.entries(ifd).unwrap() {
                let (typ, count, at) = t.layout(e).unwrap();
                let tag = t.r16(e).unwrap();
                let v: Vec<u32> = match typ {
                    3 => (0..count as usize).map(|i| u32::from(t.r16(at + 2 * i).unwrap())).collect(),
                    4 => vec![t.r32(at).unwrap()],
                    5 => vec![t.r32(at).unwrap(), t.r32(at + 4).unwrap()],
                    _ => vec![],
                };
                out.insert(tag, v);
            }
        }
        out
    }

    fn camera(le: bool) -> Vec<u8> {
        build(le,
            &[(ORIENTATION, 3, short(le, &[6])), (X_RESOLUTION, 5, rational(le, 300, 1)), (Y_RESOLUTION, 5, rational(le, 300, 1)), (0x0128, 3, short(le, &[2]))],
            &[(PIXEL_X, 4, long(le, 6000)), (PIXEL_Y, 3, short(le, &[4000])), (SUBJECT_AREA, 3, short(le, &[3000, 1000, 600, 400])), (FOCAL_X, 5, rational(le, 6000, 7)), (FOCAL_Y, 5, rational(le, 4000, 5)), (SUBJECT_LOCATION, 3, short(le, &[5999, 0]))])
    }

    #[test]
    fn resize_and_rotation_update_every_geometry_tag() {
        for le in [true, false] {
            let mut t = camera(le);
            // Stored 6000x4000, orientation 6 applied (upright 4000x6000), resized to 1920x2880 (ratio 0.48).
            let up = update(&mut t, &Geometry { stored_w: 6000, stored_h: 4000, transform: Some(6), out_w: 1920, out_h: 2880 }).unwrap();
            assert!(up.removed.is_empty());
            let v = read(&t);
            assert_eq!(v[&ORIENTATION], vec![1]);
            assert_eq!((v[&PIXEL_X][0], v[&PIXEL_Y][0]), (1920, 2880));
            assert_eq!(v[&X_RESOLUTION], vec![144, 1]);
            assert_eq!(v[&Y_RESOLUTION], vec![144, 1]);
            // Focal-plane resolutions swap axes for a 90° rotation, then scale by 0.48.
            let fx = v[&FOCAL_X][0] as f64 / v[&FOCAL_X][1] as f64;
            let fy = v[&FOCAL_Y][0] as f64 / v[&FOCAL_Y][1] as f64;
            assert!((fx - 800.0 * 0.48).abs() < 1e-9 && (fy - 6000.0 / 7.0 * 0.48).abs() < 1e-9, "{fx} {fy}");
            // Orientation 6 maps stored (x, y) to (H-1-y, x); then scale 0.48.
            assert_eq!(v[&SUBJECT_AREA], vec![((3999 - 1000) as f64 * 0.48).round() as u32, (3000.0f64 * 0.48).round() as u32, 192, 288]);
            // Coordinates stay inside the output image.
            assert_eq!(v[&SUBJECT_LOCATION], vec![1919, 2879]);
        }
    }

    #[test]
    fn unknown_transform_requires_isotropic_resolution_and_removes_subject_coordinates() {
        let le = true;
        let mut t = camera(le);
        let up = update(&mut t, &Geometry { stored_w: 4000, stored_h: 6000, transform: None, out_w: 2000, out_h: 3000 });
        // Focal-plane resolution differs per axis: cannot be placed without knowing the transform.
        assert!(up.is_err());
        let mut t = build(le, &[(X_RESOLUTION, 5, rational(le, 72, 1)), (Y_RESOLUTION, 5, rational(le, 72, 1))], &[(SUBJECT_AREA, 3, short(le, &[10, 20])), (PIXEL_X, 4, long(le, 4000))]);
        let up = update(&mut t, &Geometry { stored_w: 4000, stored_h: 6000, transform: None, out_w: 2000, out_h: 3000 }).unwrap();
        assert_eq!(up.removed, vec!["SubjectArea"]);
        let v = read(&t);
        assert!(!v.contains_key(&SUBJECT_AREA));
        assert_eq!(v[&X_RESOLUTION], vec![36, 1]);
        assert_eq!(v[&PIXEL_X], vec![2000]);
    }

    #[test]
    fn malformed_layouts_are_errors() {
        let le = false;
        // Resolution stored as SHORT.
        let t = build(le, &[(X_RESOLUTION, 3, short(le, &[300]))], &[]);
        assert!(check(&t, &Geometry { stored_w: 10, stored_h: 10, transform: Some(1), out_w: 5, out_h: 5 }).is_err());
        // Zero denominator.
        let t = build(le, &[(X_RESOLUTION, 5, rational(le, 300, 0)), (Y_RESOLUTION, 5, rational(le, 300, 0))], &[]);
        assert!(check(&t, &Geometry { stored_w: 10, stored_h: 10, transform: Some(1), out_w: 5, out_h: 5 }).is_err());
        // Pointer past the end.
        let mut t = build(le, &[(X_RESOLUTION, 5, rational(le, 300, 1))], &[]);
        t.truncate(t.len() - 4);
        assert!(check(&t, &Geometry { stored_w: 10, stored_h: 10, transform: Some(1), out_w: 5, out_h: 5 }).is_err());
        assert!(check(b"XX\0*", &Geometry { stored_w: 10, stored_h: 10, transform: Some(1), out_w: 5, out_h: 5 }).is_err());
    }

    /// Offset of the entry for `tag` (IFD0 or Exif IFD).
    fn entry_of(tiff: &[u8], tag: u16) -> usize {
        let mut b = tiff.to_vec();
        let le = &b[..2] == b"II";
        let t = Tiff { b: &mut b, le, ifd0: 0, ifds: Vec::new(), data: Vec::new(), written: Vec::new() };
        let ifd0 = t.r32(4).unwrap() as usize;
        if let Some(e) = t.find(ifd0, tag).unwrap() { return e; }
        let ex = t.r32(t.find(ifd0, EXIF_IFD).unwrap().unwrap() + 8).unwrap() as usize;
        t.find(ex, tag).unwrap().unwrap()
    }
    fn set32(t: &mut [u8], p: usize, v: u32) { let le = &t[..2] == b"II"; t[p..p + 4].copy_from_slice(&if le { v.to_le_bytes() } else { v.to_be_bytes() }); }
    fn offset_of(t: &[u8], p: usize) -> u32 { let le = &t[..2] == b"II"; let x: [u8; 4] = t[p..p + 4].try_into().unwrap(); if le { u32::from_le_bytes(x) } else { u32::from_be_bytes(x) } }
    const G: Geometry = Geometry { stored_w: 600, stored_h: 400, transform: Some(1), out_w: 300, out_h: 200 };

    fn with_makernote(le: bool) -> Vec<u8> {
        build(le,
            &[(X_RESOLUTION, 5, rational(le, 300, 1)), (Y_RESOLUTION, 5, rational(le, 300, 1))],
            &[(PIXEL_X, 4, long(le, 600)), (0x927c, 7, b"VENDOR-NOTE-0123456789".to_vec()), (SUBJECT_AREA, 3, short(le, &[10, 20, 30, 40]))])
    }

    #[test]
    fn geometry_values_pointing_into_structures_are_rejected_without_writing() {
        for le in [true, false] {
            let good = with_makernote(le);
            assert!(check(&good, &G).is_ok());
            let xr = entry_of(&good, X_RESOLUTION);
            let yr = entry_of(&good, Y_RESOLUTION);
            let mn = entry_of(&good, 0x927c);
            let sa = entry_of(&good, SUBJECT_AREA);
            let ifd0 = offset_of(&good, 4) as usize;
            let cases: Vec<(&str, Vec<u8>)> = vec![
                ("rational at the TIFF header", { let mut t = good.clone(); set32(&mut t, xr + 8, 0); t }),
                ("rational inside IFD0 entries", { let mut t = good.clone(); set32(&mut t, xr + 8, (ifd0 + 2) as u32); t }),
                ("X and Y share one rational", { let mut t = good.clone(); let o = offset_of(&t, yr + 8); set32(&mut t, xr + 8, o); t }),
                ("rational inside the maker note", { let mut t = good.clone(); let o = offset_of(&t, mn + 8); set32(&mut t, xr + 8, o + 4); t }),
                ("subject area overlapping a rational", { let mut t = good.clone(); let o = offset_of(&t, xr + 8); set32(&mut t, sa + 8, o + 2); t }),
                ("Exif IFD pointing at IFD0", { let mut t = good.clone(); let e = entry_of(&t, EXIF_IFD); set32(&mut t, e + 8, ifd0 as u32); t }),
                ("IFD1 overlapping IFD0", { let mut t = good.clone(); let n = u16::from_le_bytes(if le { [t[ifd0], t[ifd0 + 1]] } else { [t[ifd0 + 1], t[ifd0]] }) as usize; set32(&mut t, ifd0 + 2 + 12 * n, (ifd0 + 4) as u32); t }),
            ];
            for (what, bad) in cases {
                let mut t = bad.clone();
                assert!(update(&mut t, &G).is_err(), "{what} (le={le}) must be rejected");
                // The dry run never touches the caller's block.
                let _ = check(&bad, &G);
            }
        }
    }

    /// An out-of-line value (a rational, 8 bytes) whose offset points at its
    /// own entry's value slot would otherwise look inline and spill into the
    /// next directory entry.
    #[test]
    fn out_of_line_value_pointing_at_its_own_slot_is_rejected() {
        for le in [true, false] {
            let src = build(le,
                &[(X_RESOLUTION, 5, rational(le, 18, 131_377)), (0x0131, 2, b"Software v1\0".to_vec()), (Y_RESOLUTION, 5, rational(le, 18, 131_377))],
                &[]);
            assert!(check(&src, &G).is_ok());
            let xr = entry_of(&src, X_RESOLUTION);
            let mut bad = src.clone();
            set32(&mut bad, xr + 8, (xr + 8) as u32);
            let mut t = bad.clone();
            assert!(update(&mut t, &Geometry { out_w: 120, out_h: 80, ..G }).is_err(), "le={le}");
            assert_eq!(t[xr + 12..xr + 24], bad[xr + 12..xr + 24], "the following entry is never overwritten");
        }
    }

    #[test]
    fn successful_update_changes_only_geometry_values() {
        for le in [true, false] {
            let src = with_makernote(le);
            let mut t = src.clone();
            update(&mut t, &G).unwrap();
            let changed: Vec<usize> = (0..t.len()).filter(|&i| t[i] != src[i]).collect();
            let ranges: Vec<(usize, usize)> = [X_RESOLUTION, Y_RESOLUTION, PIXEL_X, SUBJECT_AREA].iter().map(|&tag| {
                let e = entry_of(&src, tag);
                let mut b = src.clone();
                let tf = Tiff { b: &mut b, le, ifd0: 0, ifds: Vec::new(), data: Vec::new(), written: Vec::new() };
                let (typ, count, at) = tf.layout(e).unwrap();
                (at, at + count as usize * unit(typ).unwrap())
            }).collect();
            assert!(!changed.is_empty());
            assert!(changed.iter().all(|&i| ranges.iter().any(|&(s, e)| s <= i && i < e)), "only value bytes change");
            let mn = entry_of(&src, 0x927c);
            let o = offset_of(&src, mn + 8) as usize;
            assert_eq!(&t[o..o + 22], b"VENDOR-NOTE-0123456789", "maker note untouched");
        }
    }

    #[test]
    fn rational_scaling_is_exact_when_possible() {
        assert_eq!(scale_rational(300, 1, 2560, 8000).unwrap(), (96, 1));
        assert_eq!(scale_rational(72, 1, 1707, 6000).unwrap(), (5121, 250));
        assert!(scale_rational(1, 0, 1, 1).is_err());
    }

    #[test]
    fn orientation_point_mapping_matches_image_transforms() {
        // Compare with the image crate's apply_orientation on a 3x2 image.
        let (w, h) = (3u32, 2u32);
        for o in 1..=8u8 {
            let mut im = image::DynamicImage::ImageLuma8(image::GrayImage::from_fn(w, h, |x, y| image::Luma([(y * w + x) as u8 + 1])));
            im.apply_orientation(image::metadata::Orientation::from_exif(o).unwrap());
            let g = im.to_luma8();
            for y in 0..h as i64 { for x in 0..w as i64 {
                let (ux, uy) = orient_point(o, x, y, i64::from(w), i64::from(h));
                assert_eq!(g.get_pixel(ux as u32, uy as u32)[0], (y * i64::from(w) + x) as u8 + 1, "orientation {o}");
            }}
        }
    }

    #[test]
    fn xmp_geometry_detection() {
        assert!(xmp_has_geometry(b"<x tiff:ImageWidth=\"4000\"/>"));
        assert!(xmp_has_geometry(b"<exif:PixelXDimension>4000</exif:PixelXDimension>"));
        assert!(!xmp_has_geometry(b"<dc:creator>a</dc:creator>"));
    }
}
