//! Coefficient-level transcoder for any Huffman-coded 8-bit DCT JPEG:
//! baseline (SOF0), extended sequential (SOF1) and progressive (SOF2), with
//! any number of scans, interleaved or not, with or without restart markers,
//! 1 to 4 components.
//!
//! Every quantized DCT coefficient is decoded (T.81 Annex F and G) and written
//! back unchanged as optimized baseline or progressive JPEG, whichever is
//! smallest. Only the entropy coding changes: Huffman tables (Annex K.2), the
//! scan layout and restart markers (dropped). Quantization tables, sampling,
//! component ids and every APPn/COM segment are copied byte for byte; data
//! after EOI stays directly after the new EOI, and MPF offsets are updated.
//! The candidate is decoded again and compared coefficient by coefficient.
use super::entropy::{category, extend, optimal_table, Decoder, Encoder, Reader, Table, Writer};
use super::{bad, be16, normalized_segment, rewrite_mpf, unsupported};
use crate::photo_opt::OptError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Comp { id: u8, h: usize, v: usize }

/// Frame geometry (T.81 A.1.1).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Geo { width: usize, height: usize, comps: Vec<Comp>, hmax: usize, vmax: usize, mcux: usize, mcuy: usize }
impl Geo {
    /// Stored blocks per row / rows of a component (whole MCUs).
    fn bw(&self, c: usize) -> usize { self.mcux * self.comps[c].h }
    fn bh(&self, c: usize) -> usize { self.mcuy * self.comps[c].v }
    /// Blocks of a component inside the image (non-interleaved scan extent).
    fn cw(&self, c: usize) -> usize { (self.width * self.comps[c].h).div_ceil(self.hmax).div_ceil(8) }
    fn ch(&self, c: usize) -> usize { (self.height * self.comps[c].v).div_ceil(self.vmax).div_ceil(8) }
    /// Visit every block of a scan in coding order: (MCU index, component, block index).
    fn each(&self, sc: &[usize], mut f: impl FnMut(usize, usize, usize) -> Result<(), OptError>) -> Result<(), OptError> {
        let mut m = 0usize;
        if sc.len() == 1 {
            let c = sc[0];
            let bw = self.bw(c);
            for by in 0..self.ch(c) { for bx in 0..self.cw(c) { f(m, c, by * bw + bx)?; m += 1; } }
            return Ok(());
        }
        for my in 0..self.mcuy {
            for mx in 0..self.mcux {
                for &c in sc {
                    let (h, v, bw) = (self.comps[c].h, self.comps[c].v, self.bw(c));
                    for y in 0..v { for x in 0..h { f(m, c, (my * v + y) * bw + mx * h + x)?; } }
                }
                m += 1;
            }
        }
        Ok(())
    }
}

pub(crate) struct Image {
    geo: Geo,
    progressive: bool,
    /// SOF payload, copied unchanged into the output frame header.
    sof: Vec<u8>,
    coefs: Vec<Vec<[i16; 64]>>,
    /// APPn, COM and DQT segments (absolute byte ranges) in file order.
    keep: Vec<(usize, usize)>,
    restart: bool,
    scans: usize,
    /// Offset just after EOI.
    end: usize,
}

/// Coefficient storage limit (128 bytes per block): about 48 MP at 4:2:0.
pub(crate) const COEF_LIMIT: usize = 160 << 20;

struct Tables { dc: [Option<Table>; 4], ac: [Option<Table>; 4] }

fn parse_dht(payload: &[u8], t: &mut Tables) -> Result<(), OptError> {
    let (mut dc, mut ac) = (std::mem::take(&mut t.dc), std::mem::take(&mut t.ac));
    super::parse_dht(payload, &mut dc, &mut ac)?;
    t.dc = dc;
    t.ac = ac;
    Ok(())
}

/// Decode every coefficient of a JPEG.
pub(crate) fn decode(b: &[u8]) -> Result<Image, OptError> {
    if b.get(..2) != Some(&[0xff, 0xd8][..]) { return Err(bad("missing SOI")); }
    let mut p = 2usize;
    let mut t = Tables { dc: Default::default(), ac: Default::default() };
    let mut qt = [false; 4];
    let mut img: Option<Image> = None;
    let mut keep = Vec::new();
    let mut restart = 0u16;
    let mut had_restart = false;
    let mut scans = 0usize;
    loop {
        if keep.len() > 4096 { return Err(unsupported("more than 4096 JPEG segments")); }
        if b.get(p) != Some(&0xff) { return Err(bad("expected a marker")); }
        while b.get(p + 1) == Some(&0xff) { p += 1; }
        let m = *b.get(p + 1).ok_or_else(|| bad("truncated marker"))?;
        if m == 0xd9 {
            let mut im = img.ok_or_else(|| bad("EOI before the frame"))?;
            if scans == 0 { return Err(bad("no scan")); }
            im.keep = keep;
            im.restart = had_restart;
            im.scans = scans;
            im.end = p + 2;
            return Ok(im);
        }
        if matches!(m, 0xd8 | 0x01 | 0xd0..=0xd7 | 0x00) { return Err(bad(format!("unexpected marker {m:#04x}"))); }
        let len = be16(b, p + 2)?;
        if len < 2 { return Err(bad("segment length below 2")); }
        let end = p + 2 + len;
        let payload = b.get(p + 4..end).ok_or_else(|| bad("truncated segment"))?;
        match m {
            0xc0..=0xc2 => {
                if img.is_some() { return Err(bad("multiple frames")); }
                img = Some(frame(m, payload)?);
            }
            0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => return Err(unsupported("lossless, hierarchical or arithmetic-coded JPEG")),
            0xcc => return Err(unsupported("arithmetic-coded JPEG (DAC)")),
            0xc4 => parse_dht(payload, &mut t)?,
            0xdb => {
                let mut q = 0;
                while q < payload.len() {
                    let (pq, tq) = (payload[q] >> 4, usize::from(payload[q] & 15));
                    if pq != 0 { return Err(unsupported("16-bit JPEG quantization tables")); }
                    if tq > 3 || q + 65 > payload.len() { return Err(bad("invalid DQT")); }
                    // Tables are moved ahead of the frame header: a redefinition would change meaning.
                    if qt[tq] { return Err(unsupported("JPEG quantization table redefined")); }
                    qt[tq] = true;
                    q += 65;
                }
                keep.push((p, end));
            }
            0xdd => {
                if payload.len() != 2 { return Err(bad("DRI length")); }
                restart = be16(payload, 0)? as u16;
                had_restart |= restart > 0;
            }
            0xda => {
                let im = img.as_mut().ok_or_else(|| bad("SOS before SOF"))?;
                for c in &im.sof_tq() { if !qt[*c] { return Err(bad("frame uses an undefined quantization table")); } }
                p = scan(b, end, payload, im, &t, restart)?;
                scans += 1;
                continue;
            }
            0xdc => return Err(unsupported("DNL marker")),
            0xde | 0xdf => return Err(unsupported("hierarchical JPEG")),
            0xe0..=0xef | 0xfe => keep.push((p, end)),
            _ => return Err(unsupported(format!("reserved JPEG marker {m:#04x}"))),
        }
        p = end;
    }
}

impl Image {
    fn sof_tq(&self) -> Vec<usize> { (0..self.geo.comps.len()).map(|i| usize::from(self.sof[6 + 3 * i + 2])).collect() }
    pub fn sampling(&self) -> String {
        let c = &self.geo.comps;
        if c.len() == 1 { return "grayscale".into(); }
        if c.iter().all(|x| x.h == c[0].h && x.v == c[0].v) { return "4:4:4".into(); }
        if c[0].h == 2 && c[0].v == 2 && c[1..].iter().all(|x| x.h == 1 && x.v == 1) { return "4:2:0".into(); }
        if c[0].h == 2 && c[0].v == 1 && c[1..].iter().all(|x| x.h == 1 && x.v == 1) { return "4:2:2".into(); }
        c.iter().map(|x| format!("{}x{}", x.h, x.v)).collect::<Vec<_>>().join(",")
    }
}

fn frame(m: u8, p: &[u8]) -> Result<Image, OptError> {
    if p.len() < 6 { return Err(bad("short SOF")); }
    if p[0] != 8 { return Err(unsupported("JPEG sample precision other than 8 bits")); }
    let (height, width, nf) = (be16(p, 1)?, be16(p, 3)?, usize::from(p[5]));
    if p.len() != 6 + 3 * nf { return Err(bad("SOF length")); }
    if height == 0 { return Err(unsupported("JPEG height defined by DNL")); }
    if width == 0 { return Err(bad("zero width")); }
    if !(1..=4).contains(&nf) { return Err(unsupported(format!("JPEG with {nf} components"))); }
    let mut comps: Vec<Comp> = Vec::new();
    for i in 0..nf {
        let c = &p[6 + 3 * i..9 + 3 * i];
        let (h, v) = (usize::from(c[1] >> 4), usize::from(c[1] & 15));
        if !(1..=4).contains(&h) || !(1..=4).contains(&v) || c[2] > 3 { return Err(bad("invalid component sampling or table")); }
        if comps.iter().any(|x| x.id == c[0]) { return Err(bad("duplicate component id")); }
        comps.push(Comp { id: c[0], h, v });
    }
    if nf > 1 && comps.iter().map(|c| c.h * c.v).sum::<usize>() > 10 { return Err(bad("more than 10 blocks per MCU")); }
    let hmax = comps.iter().map(|c| c.h).max().unwrap_or(1);
    let vmax = comps.iter().map(|c| c.v).max().unwrap_or(1);
    let geo = Geo { width, height, mcux: width.div_ceil(8 * hmax), mcuy: height.div_ceil(8 * vmax), comps, hmax, vmax };
    let blocks: usize = (0..nf).map(|c| geo.bw(c) * geo.bh(c)).sum();
    if blocks.saturating_mul(128) > COEF_LIMIT {
        return Err(OptError::Budget(format!("holding every JPEG coefficient needs {} MiB, above the {} MiB working limit", (blocks * 128) >> 20, COEF_LIMIT >> 20)));
    }
    let coefs = (0..nf).map(|c| vec![[0i16; 64]; geo.bw(c) * geo.bh(c)]).collect();
    Ok(Image { geo, progressive: m == 0xc2, sof: p.to_vec(), coefs, keep: Vec::new(), restart: false, scans: 0, end: 0 })
}

fn store(v: i32) -> Result<i16, OptError> { i16::try_from(v).map_err(|_| bad("coefficient out of range")) }

/// Decode one scan starting at `start` (just after the SOS segment); returns
/// the offset of the marker that ends it.
fn scan(b: &[u8], start: usize, hdr: &[u8], im: &mut Image, t: &Tables, restart: u16) -> Result<usize, OptError> {
    let ns = usize::from(*hdr.first().ok_or_else(|| bad("short SOS"))?);
    if ns == 0 || ns > 4 || hdr.len() != 4 + 2 * ns { return Err(bad("SOS length")); }
    let mut sc = Vec::with_capacity(ns);
    let (mut td, mut ta) = ([0usize; 4], [0usize; 4]);
    for i in 0..ns {
        let (id, sel) = (hdr[1 + 2 * i], hdr[2 + 2 * i]);
        let c = im.geo.comps.iter().position(|x| x.id == id).ok_or_else(|| bad("scan component not in frame"))?;
        if sc.last().is_some_and(|&l| l >= c) { return Err(bad("scan components out of frame order")); }
        sc.push(c);
        (td[c], ta[c]) = (usize::from(sel >> 4), usize::from(sel & 15));
        if td[c] > 3 || ta[c] > 3 { return Err(bad("invalid scan table selector")); }
    }
    if ns > 1 && sc.iter().map(|&c| im.geo.comps[c].h * im.geo.comps[c].v).sum::<usize>() > 10 { return Err(bad("more than 10 blocks per MCU")); }
    let (ss, se, ah, al) = (usize::from(hdr[1 + 2 * ns]), usize::from(hdr[2 + 2 * ns]), u32::from(hdr[3 + 2 * ns] >> 4), u32::from(hdr[3 + 2 * ns] & 15));
    let prog = im.progressive;
    if !prog && (ss, se, ah, al) != (0, 63, 0, 0) { return Err(bad("sequential scan must have Ss=0, Se=63, Ah=Al=0")); }
    if prog {
        if ss == 0 && se != 0 { return Err(bad("progressive DC scan with AC coefficients")); }
        if ss > 0 && (ns != 1 || se < ss || se > 63) { return Err(bad("invalid progressive AC scan")); }
        if al > 13 || (ah != 0 && ah != al + 1) { return Err(bad("invalid successive approximation")); }
    }
    let need_dc = ss == 0 && ah == 0;
    let need_ac = se > 0;
    let mut dcd: Vec<Option<Decoder>> = (0..4).map(|_| None).collect();
    let mut acd: Vec<Option<Decoder>> = (0..4).map(|_| None).collect();
    for &c in &sc {
        if need_dc { dcd[c] = Some(Decoder::new(t.dc[td[c]].as_ref().ok_or_else(|| bad("scan uses an undefined Huffman table"))?)?); }
        if need_ac { acd[c] = Some(Decoder::new(t.ac[ta[c]].as_ref().ok_or_else(|| bad("scan uses an undefined Huffman table"))?)?); }
    }
    let data = &b[start..];
    let mut r = Reader::new(data);
    let mut pred = [0i32; 4];
    let mut eobrun = 0u32;
    let (ri, mut rst, mut cur) = (usize::from(restart), 0u8, usize::MAX);
    let geo = im.geo.clone();
    let coefs = &mut im.coefs;
    geo.each(&sc, |m, c, bi| {
        if m != cur {
            if ri > 0 && m > 0 && m % ri == 0 {
                match r.finish_interval()? {
                    Some(x) if x == 0xd0 + rst => { r.skip_marker(); rst = (rst + 1) & 7; pred = [0; 4]; eobrun = 0; }
                    _ => return Err(bad("missing or out-of-order restart marker")),
                }
            }
            cur = m;
        }
        let k0 = &mut coefs[c][bi];
        let dc = || dcd[c].as_ref().expect("built");
        let ac = || acd[c].as_ref().expect("built");
        if !prog {
            k0.fill(0);
            let s = u32::from(dc().decode(&mut r)?);
            if s > 11 { return Err(bad("DC category above 11")); }
            pred[c] += extend(r.get(s)?, s);
            k0[0] = store(pred[c])?;
            let mut k = 1usize;
            while k < 64 {
                let rs = ac().decode(&mut r)?;
                let (run, s) = (usize::from(rs >> 4), u32::from(rs & 15));
                if s == 0 { if run == 15 { k += 16; if k > 64 { return Err(bad("ZRL past the end of a block")); } continue; } break; }
                if s > 10 { return Err(bad("AC category above 10")); }
                k += run;
                if k > 63 { return Err(bad("AC run past the end of a block")); }
                k0[k] = store(extend(r.get(s)?, s))?;
                k += 1;
            }
            return Ok(());
        }
        if ss == 0 {
            if ah == 0 {
                let s = u32::from(dc().decode(&mut r)?);
                if s > 11 { return Err(bad("DC category above 11")); }
                pred[c] += extend(r.get(s)?, s);
                k0[0] = store(pred[c].checked_shl(al).ok_or_else(|| bad("DC shift"))?)?;
            } else if r.get(1)? == 1 {
                k0[0] |= 1 << al;
            }
            return Ok(());
        }
        if ah == 0 {
            // AC first (G.1.2.2).
            if eobrun > 0 { eobrun -= 1; return Ok(()); }
            let mut k = ss;
            while k <= se {
                let rs = ac().decode(&mut r)?;
                let (run, s) = (u32::from(rs >> 4), u32::from(rs & 15));
                if s == 0 {
                    if run < 15 { eobrun = (1 << run) + r.get(run)? - 1; break; }
                    k += 16;
                    continue;
                }
                if s > 10 { return Err(bad("AC category above 10")); }
                k += run as usize;
                if k > se { return Err(bad("AC run past the spectral band")); }
                k0[k] = store(extend(r.get(s)?, s) << al)?;
                k += 1;
            }
            return Ok(());
        }
        // AC refinement (G.1.2.3), as libjpeg decodes it.
        let (p1, m1) = (1i16 << al, (-1i16) << al);
        let refine = |r: &mut Reader, v: &mut i16| -> Result<(), OptError> {
            if r.get(1)? == 1 && (*v & p1) == 0 { *v += if *v >= 0 { p1 } else { m1 }; }
            Ok(())
        };
        let mut k = ss;
        if eobrun == 0 {
            while k <= se {
                let rs = ac().decode(&mut r)?;
                let (mut run, s) = (i32::from(rs >> 4), rs & 15);
                let mut val = 0i16;
                if s != 0 {
                    if s != 1 { return Err(bad("refinement coefficient size is not 1")); }
                    val = if r.get(1)? == 1 { p1 } else { m1 };
                } else if run != 15 {
                    eobrun = 1 << run;
                    if run > 0 { eobrun += r.get(run as u32)?; }
                    break;
                }
                while k <= se {
                    if k0[k] != 0 { refine(&mut r, &mut k0[k])?; }
                    else { run -= 1; if run < 0 { break; } }
                    k += 1;
                }
                if val != 0 {
                    if k > se { return Err(bad("refinement past the spectral band")); }
                    k0[k] = val;
                }
                k += 1;
            }
        }
        if eobrun > 0 {
            while k <= se { if k0[k] != 0 { refine(&mut r, &mut k0[k])?; } k += 1; }
            eobrun -= 1;
        }
        Ok(())
    })?;
    match r.finish_interval()? {
        Some(_) => Ok(start + r.position()),
        None => Err(bad("missing marker after scan")),
    }
}

/// One scan of an output script.
struct Spec { comps: Vec<usize>, ss: usize, se: usize, ah: u32, al: u32 }
fn spec(comps: &[usize], ss: usize, se: usize, ah: u32, al: u32) -> Spec { Spec { comps: comps.to_vec(), ss, se, ah, al } }

/// Huffman symbol and raw-bit stream of a scan; slots 0..4 are DC tables,
/// 4..8 AC tables.
trait Sink {
    fn sym(&mut self, slot: usize, s: u8);
    fn bits(&mut self, v: u32, n: u32);
    /// `sym` followed by `bits`.
    #[inline(always)]
    fn sym_bits(&mut self, slot: usize, s: u8, v: u32, n: u32) { self.sym(slot, s); self.bits(v, n); }
}
struct Count([[u32; 256]; 8]);
impl Sink for Count { fn sym(&mut self, slot: usize, s: u8) { self.0[slot][usize::from(s)] += 1; } fn bits(&mut self, _: u32, _: u32) {} }
struct Emit<'a> { w: &'a mut Writer, enc: Vec<Option<Encoder>>, err: Option<OptError> }
impl Sink for Emit<'_> {
    fn sym(&mut self, slot: usize, s: u8) {
        match self.enc[slot].as_ref() {
            Some(e) => if let Err(x) = e.put(self.w, s) { self.err.get_or_insert(x); },
            None => { self.err.get_or_insert(OptError::Verify("missing Huffman table".into())); }
        }
    }
    fn bits(&mut self, v: u32, n: u32) { self.w.put(v, n); }
    #[inline(always)]
    fn sym_bits(&mut self, slot: usize, s: u8, v: u32, n: u32) {
        match self.enc[slot].as_ref() {
            Some(e) => if let Err(x) = e.put_with(self.w, s, v, n) { self.err.get_or_insert(x); },
            None => { self.err.get_or_insert(OptError::Verify("missing Huffman table".into())); }
        }
    }
}

#[inline(always)]
fn coded<S: Sink>(v: i32, sink: &mut S, slot: usize, run: u32, max: u32) -> Result<(), OptError> {
    let s = category(v);
    if s > max { return Err(unsupported("coefficient too large for 8-bit Huffman coding")); }
    sink.sym_bits(slot, ((run << 4) | s) as u8, if v < 0 { (v - 1) as u32 } else { v as u32 }, s);
    Ok(())
}

fn emit_eobrun<S: Sink>(sink: &mut S, eobrun: &mut u32, pending: &mut Vec<u8>, slot: usize) {
    if *eobrun > 0 {
        let n = 31 - eobrun.leading_zeros();
        sink.sym(slot, (n << 4) as u8);
        if n > 0 { sink.bits(*eobrun, n); }
        *eobrun = 0;
    }
    for &b in pending.iter() { sink.bits(u32::from(b), 1); }
    pending.clear();
}

/// Per block: bit i of `[al]` set when |k[i]| >> al is not zero (al = 0, 1, 2,
/// the point transforms the output scripts use). Computed once per image and
/// shared by every scan and pass.
struct Masks(Vec<Vec<[u64; 3]>>);
impl Masks {
    fn new(im: &Image) -> Masks {
        Masks(im.coefs.iter().map(|blocks| blocks.iter().map(|k| {
            let mut m = [0u64; 3];
            for (i, &x) in k.iter().enumerate() {
                let a = i32::from(x).unsigned_abs();
                m[0] |= u64::from(a != 0) << i;
                m[1] |= u64::from(a >> 1 != 0) << i;
                m[2] |= u64::from(a >> 2 != 0) << i;
            }
            m
        }).collect()).collect())
    }
}
/// Bits ss..=se.
#[inline(always)]
fn band(ss: usize, se: usize) -> u64 { (u64::MAX >> (63 - se)) & (u64::MAX << ss) }

/// Produce the symbol stream of one scan (libjpeg's jchuff/jcphuff rules).
/// Zero coefficients are skipped with a bit mask; the symbols are those of
/// visiting every coefficient in order.
fn encode_scan<S: Sink>(im: &Image, masks: &Masks, sp: &Spec, dc_slot: impl Fn(usize) -> usize, ac_slot: impl Fn(usize) -> usize, sink: &mut S) -> Result<(), OptError> {
    let geo = &im.geo;
    let mut pred = [0i32; 4];
    let (mut eobrun, mut pending, mut block_bits) = (0u32, Vec::<u8>::new(), Vec::<u8>::new());
    let progressive_ac = sp.ss > 0;
    let (ss, se, al) = (sp.ss, sp.se, sp.al);
    if al > 2 { return Err(OptError::Verify("unsupported point transform".into())); }
    let range = band(ss, se);
    geo.each(&sp.comps, |_, c, bi| {
        let k = &im.coefs[c][bi];
        let mask = masks.0[c][bi][al as usize] & range;
        if ss == 0 && se == 63 {
            // Sequential.
            let v = i32::from(k[0]);
            coded(v - pred[c], sink, dc_slot(c), 0, 11)?;
            pred[c] = v;
            let slot = ac_slot(c);
            let mut nz = mask & !1;
            let mut pos = 1usize;
            while nz != 0 {
                let i = nz.trailing_zeros() as usize;
                nz &= nz - 1;
                let mut run = (i - pos) as u32;
                while run > 15 { sink.sym(slot, 0xf0); run -= 16; }
                coded(i32::from(k[i]), sink, slot, run, 10)?;
                pos = i + 1;
            }
            if pos <= 63 { sink.sym(slot, 0); }
            return Ok(());
        }
        if ss == 0 {
            let v = i32::from(k[0]) >> al;
            if sp.ah == 0 { coded(v - pred[c], sink, dc_slot(c), 0, 11)?; pred[c] = v; }
            else { sink.bits((v & 1) as u32, 1); }
            return Ok(());
        }
        let slot = ac_slot(c);
        let abs = |i: usize| (i32::from(k[i]).abs() >> al) as u32;
        let mut nz = mask;
        if sp.ah == 0 {
            let mut pos = ss;
            while nz != 0 {
                let i = nz.trailing_zeros() as usize;
                nz &= nz - 1;
                let a = abs(i);
                emit_eobrun(sink, &mut eobrun, &mut pending, slot);
                let mut run = (i - pos) as u32;
                while run > 15 { sink.sym(slot, 0xf0); run -= 16; }
                let v = if k[i] < 0 { -(a as i32) } else { a as i32 };
                coded(v, sink, slot, run, 10)?;
                pos = i + 1;
            }
            if pos <= se { eobrun += 1; if eobrun == 0x7fff { emit_eobrun(sink, &mut eobrun, &mut pending, slot); } }
            return Ok(());
        }
        // Refinement. Positions whose value is exactly 1 are newly significant.
        let last_new = { let mut m = nz; let mut last = 0usize; while m != 0 { let i = m.trailing_zeros() as usize; m &= m - 1; if abs(i) == 1 { last = i; } } last };
        let mut run = 0u32;
        let mut pos = ss;
        block_bits.clear();
        while nz != 0 {
            let i = nz.trailing_zeros() as usize;
            nz &= nz - 1;
            run += (i - pos) as u32;
            pos = i + 1;
            let a = abs(i);
            while run > 15 && i <= last_new {
                emit_eobrun(sink, &mut eobrun, &mut pending, slot);
                sink.sym(slot, 0xf0);
                run -= 16;
                for &b in &block_bits { sink.bits(u32::from(b), 1); }
                block_bits.clear();
            }
            if a > 1 { block_bits.push((a & 1) as u8); continue; }
            emit_eobrun(sink, &mut eobrun, &mut pending, slot);
            sink.sym(slot, ((run << 4) | 1) as u8);
            sink.bits(u32::from(k[i] >= 0), 1);
            for &b in &block_bits { sink.bits(u32::from(b), 1); }
            block_bits.clear();
            run = 0;
        }
        run += (se + 1 - pos) as u32;
        if run > 0 || !block_bits.is_empty() {
            eobrun += 1;
            pending.extend_from_slice(&block_bits);
            if eobrun == 0x7fff || pending.len() > 1000 - 64 + 1 { emit_eobrun(sink, &mut eobrun, &mut pending, slot); }
        }
        Ok(())
    })?;
    if progressive_ac { emit_eobrun(sink, &mut eobrun, &mut pending, ac_slot(sp.comps[0])); }
    Ok(())
}

/// Frame header, tables and scans for a script (no SOI, APPn or EOI).
/// `flat` (tests only) gives every symbol a code, producing a valid but
/// deliberately suboptimal file.
fn encode(im: &Image, masks: &Masks, script: &[Spec], baseline: bool, flat: bool) -> Result<Vec<u8>, OptError> {
    let mut out = vec![0xff, if baseline { 0xc0 } else { 0xc2 }];
    out.extend_from_slice(&((im.sof.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(&im.sof);
    for sp in script {
        // Baseline allows two tables per class: luma, and shared chroma.
        let dc_slot = |c: usize| if baseline { usize::from(c > 0) } else { c };
        let ac_slot = |c: usize| 4 + if baseline { usize::from(c > 0) } else { 0 };
        let mut count = Count([[0; 256]; 8]);
        encode_scan(im, masks, sp, dc_slot, ac_slot, &mut count)?;
        let mut used: Vec<usize> = Vec::new();
        for &c in &sp.comps {
            if sp.ss == 0 && sp.ah == 0 { used.push(dc_slot(c)); }
            if sp.se > 0 { used.push(ac_slot(c)); }
        }
        used.sort_unstable();
        used.dedup();
        let mut enc: Vec<Option<Encoder>> = (0..8).map(|_| None).collect();
        if !used.is_empty() {
            let mut dht = Vec::new();
            for &slot in &used {
                let mut f = count.0[slot];
                // Only symbols legal for the table class (DC categories ≤ 11; AC sizes ≤ 10).
                if flat { for (i, x) in f.iter_mut().enumerate() { if if slot < 4 { i <= 11 } else { i & 15 <= 10 } { *x += 1; } } }
                let t = optimal_table(&f);
                dht.push((((slot / 4) << 4) | (slot % 4)) as u8);
                dht.extend_from_slice(&t.counts);
                dht.extend_from_slice(&t.values);
                enc[slot] = Some(Encoder::new(&t)?);
            }
            out.extend_from_slice(&[0xff, 0xc4]);
            out.extend_from_slice(&((dht.len() + 2) as u16).to_be_bytes());
            out.extend_from_slice(&dht);
        }
        let ns = sp.comps.len();
        out.extend_from_slice(&[0xff, 0xda]);
        out.extend_from_slice(&((6 + 2 * ns) as u16).to_be_bytes());
        out.push(ns as u8);
        for &c in &sp.comps {
            let sel = if sp.ss == 0 { (dc_slot(c) << 4) | if sp.se > 0 { ac_slot(c) - 4 } else { 0 } } else { ac_slot(c) - 4 };
            out.extend_from_slice(&[im.geo.comps[c].id, sel as u8]);
        }
        out.extend_from_slice(&[sp.ss as u8, sp.se as u8, ((sp.ah << 4) | sp.al) as u8]);
        let mut w = Writer::new(1 << 16);
        let mut emit = Emit { w: &mut w, enc, err: None };
        encode_scan(im, masks, sp, dc_slot, ac_slot, &mut emit)?;
        if let Some(e) = emit.err { return Err(e); }
        w.pad();
        out.extend_from_slice(&w.out);
    }
    Ok(out)
}

/// Output scan scripts. For three components (YCbCr): libjpeg's standard
/// progressive script with successive approximation, and a spectral-selection
/// script; other component counts use per-component scans.
fn scripts(nc: usize) -> Vec<(Vec<Spec>, bool, &'static str)> {
    let all: Vec<usize> = (0..nc).collect();
    let mut v = vec![(vec![spec(&all, 0, 63, 0, 0)], true, "baseline")];
    if nc == 3 {
        v.push((vec![
            spec(&all, 0, 0, 0, 1), spec(&[0], 1, 5, 0, 2), spec(&[2], 1, 63, 0, 1), spec(&[1], 1, 63, 0, 1),
            spec(&[0], 6, 63, 0, 2), spec(&[0], 1, 63, 2, 1), spec(&all, 0, 0, 1, 0),
            spec(&[2], 1, 63, 1, 0), spec(&[1], 1, 63, 1, 0), spec(&[0], 1, 63, 1, 0),
        ], false, "progressive"));
        v.push((vec![spec(&all, 0, 0, 0, 0), spec(&[0], 1, 8, 0, 0), spec(&[1], 1, 63, 0, 0), spec(&[2], 1, 63, 0, 0), spec(&[0], 9, 63, 0, 0)], false, "progressive"));
    } else if nc == 1 {
        v.push((vec![spec(&[0], 0, 0, 0, 1), spec(&[0], 1, 5, 0, 2), spec(&[0], 6, 63, 0, 2), spec(&[0], 1, 63, 2, 1), spec(&[0], 0, 0, 1, 0), spec(&[0], 1, 63, 1, 0)], false, "progressive"));
        v.push((vec![spec(&[0], 0, 0, 0, 0), spec(&[0], 1, 8, 0, 0), spec(&[0], 9, 63, 0, 0)], false, "progressive"));
    } else {
        let mut s = vec![spec(&all, 0, 0, 0, 0)];
        for c in 0..nc { s.push(spec(&[c], 1, 63, 0, 0)); }
        v.push((s, false, "progressive"));
    }
    v
}

pub(crate) struct Transcoded {
    pub bytes: Vec<u8>,
    pub layout: &'static str,
    pub source_progressive: bool,
    pub source_scans: usize,
    pub components: usize,
    pub sampling: String,
    pub dropped_restart: bool,
}

/// Re-encode the coefficients in the smallest layout. `NoGain` when nothing
/// is strictly smaller. The result is verified coefficient by coefficient.
#[cfg(test)]
pub(crate) fn optimize(b: &[u8]) -> Result<Transcoded, OptError> {
    let (t, im) = optimize_unverified(b)?;
    verify(b, &im, &t.bytes)?;
    Ok(t)
}

/// `optimize` without the final verification, and the decoded source it
/// must be verified against (`verify(b, &im, &t.bytes)`).
pub(crate) fn optimize_unverified(b: &[u8]) -> Result<(Transcoded, Image), OptError> {
    let im = decode(b)?;
    let mut head = vec![0xff, 0xd8];
    for &(s, e) in &im.keep { head.extend_from_slice(&b[s..e]); }
    let trailer = &b[im.end..];
    let mut best: Option<&'static str> = None;
    // The result buffer is allocated before the masks (and only a result
    // smaller than the source is used, so it rarely grows): freeing the masks
    // then leaves no hole below it, which matters to the WASM allocator, whose
    // memory never shrinks and which places the verification's decode next.
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let masks = Masks::new(&im);
    for (script, baseline, layout) in scripts(im.geo.comps.len()) {
        let body = encode(&im, &masks, &script, baseline, false)?;
        if best.is_some() && head.len() + body.len() + 2 + trailer.len() >= out.len() { continue; }
        out.clear();
        out.extend_from_slice(&head);
        out.extend_from_slice(&body);
        out.extend_from_slice(&[0xff, 0xd9]);
        let primary_end = out.len();
        out.extend_from_slice(trailer);
        rewrite_mpf(b, im.end, &mut out, primary_end)?;
        best = Some(layout);
    }
    drop(masks);
    let (bytes, layout) = (out, best.ok_or(OptError::NoGain)?);
    if bytes.len() >= b.len() { return Err(OptError::NoGain); }
    let t = Transcoded { bytes, layout, source_progressive: im.progressive, source_scans: im.scans, components: im.geo.comps.len(), sampling: im.sampling(), dropped_restart: im.restart };
    Ok((t, im))
}

/// Decode the candidate and prove: same frame (dimensions, components,
/// sampling, quantization tables), same kept segments in order (MPF entries
/// normalized; `rewrite_mpf` verified them), same data after EOI, and the same
/// quantized coefficients for every block inside the image.
pub(crate) fn verify(src: &[u8], a: &Image, out: &[u8]) -> Result<(), OptError> {
    let b = decode(out).map_err(|e| OptError::Verify(format!("candidate does not decode: {e}")))?;
    if a.geo != b.geo || a.sof != b.sof { return Err(OptError::Verify("JPEG frame differs".into())); }
    let segs = |im: &Image, x: &[u8]| -> Vec<Vec<u8>> { im.keep.iter().map(|&(s, e)| normalized_segment(&x[s..e])).collect() };
    if segs(a, src) != segs(&b, out) { return Err(OptError::Verify("JPEG segments differ".into())); }
    if src[a.end..] != out[b.end..] { return Err(OptError::Verify("data after EOI differs".into())); }
    for c in 0..a.geo.comps.len() {
        let bw = a.geo.bw(c);
        for by in 0..a.geo.ch(c) {
            let row = by * bw..by * bw + a.geo.cw(c);
            if a.coefs[c][row.clone()] != b.coefs[c][row] { return Err(OptError::Verify("quantized coefficients differ".into())); }
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::photo_opt::jpeg::tests::{encode as base_jpeg, rewrite_with_restart};

    /// Re-encode `b` with output script `i` (0 baseline, 1 progressive with
    /// successive approximation, 2 spectral selection), optionally with
    /// deliberately suboptimal tables. Keeps APPn segments and the trailer.
    pub(crate) fn reencode(b: &[u8], i: usize, flat: bool) -> Vec<u8> {
        let im = decode(b).unwrap();
        let mut out = vec![0xff, 0xd8];
        for &(s, e) in &im.keep { out.extend_from_slice(&b[s..e]); }
        let (script, baseline, _) = scripts(im.geo.comps.len()).swap_remove(i);
        out.extend_from_slice(&encode(&im, &Masks::new(&im), &script, baseline, flat).unwrap());
        out.extend_from_slice(&[0xff, 0xd9]);
        out.extend_from_slice(&b[im.end..]);
        out
    }
    fn pixels(b: &[u8]) -> Vec<u8> { image::load_from_memory(b).unwrap().into_bytes() }


    // The straightforward symbol writer (one dynamically dispatched call per
    // coefficient), kept as the oracle for the optimized `encode_scan`.
    fn coded_ref(v: i32, sink: &mut dyn Sink, slot: usize, run: u32, max: u32) -> Result<(), OptError> {
        let s = category(v);
        if s > max { return Err(unsupported("coefficient too large for 8-bit Huffman coding")); }
        sink.sym(slot, ((run << 4) | s) as u8);
        sink.bits(if v < 0 { (v - 1) as u32 } else { v as u32 }, s);
        Ok(())
    }

    fn emit_eobrun_ref(sink: &mut dyn Sink, eobrun: &mut u32, pending: &mut Vec<u8>, slot: usize) {
        if *eobrun > 0 {
            let n = 31 - eobrun.leading_zeros();
            sink.sym(slot, (n << 4) as u8);
            if n > 0 { sink.bits(*eobrun, n); }
            *eobrun = 0;
        }
        for &b in pending.iter() { sink.bits(u32::from(b), 1); }
        pending.clear();
    }

    /// Produce the symbol stream of one scan (libjpeg's jchuff/jcphuff rules).
    pub(super) fn encode_scan_ref(im: &Image, sp: &Spec, dc_slot: &dyn Fn(usize) -> usize, ac_slot: &dyn Fn(usize) -> usize, sink: &mut dyn Sink) -> Result<(), OptError> {
        let geo = &im.geo;
        let mut pred = [0i32; 4];
        let (mut eobrun, mut pending, mut block_bits) = (0u32, Vec::<u8>::new(), Vec::<u8>::new());
        let progressive_ac = sp.ss > 0;
        geo.each(&sp.comps, |_, c, bi| {
            let k = &im.coefs[c][bi];
            if sp.ss == 0 && sp.se == 63 {
                // Sequential.
                let v = i32::from(k[0]);
                coded_ref(v - pred[c], sink, dc_slot(c), 0, 11)?;
                pred[c] = v;
                let mut run = 0u32;
                for &x in &k[1..] {
                    if x == 0 { run += 1; continue; }
                    while run > 15 { sink.sym(ac_slot(c), 0xf0); run -= 16; }
                    coded_ref(i32::from(x), sink, ac_slot(c), run, 10)?;
                    run = 0;
                }
                if run > 0 { sink.sym(ac_slot(c), 0); }
                return Ok(());
            }
            if sp.ss == 0 {
                let v = i32::from(k[0]) >> sp.al;
                if sp.ah == 0 { coded_ref(v - pred[c], sink, dc_slot(c), 0, 11)?; pred[c] = v; }
                else { sink.bits((v & 1) as u32, 1); }
                return Ok(());
            }
            let slot = ac_slot(c);
            let abs = |i: usize| (i32::from(k[i]).abs() >> sp.al) as u32;
            if sp.ah == 0 {
                let mut run = 0u32;
                for (i, &x) in k.iter().enumerate().take(sp.se + 1).skip(sp.ss) {
                    let a = abs(i);
                    if a == 0 { run += 1; continue; }
                    emit_eobrun_ref(sink, &mut eobrun, &mut pending, slot);
                    while run > 15 { sink.sym(slot, 0xf0); run -= 16; }
                    let v = if x < 0 { -(a as i32) } else { a as i32 };
                    coded_ref(v, sink, slot, run, 10)?;
                    run = 0;
                }
                if run > 0 { eobrun += 1; if eobrun == 0x7fff { emit_eobrun_ref(sink, &mut eobrun, &mut pending, slot); } }
                return Ok(());
            }
            // Refinement.
            let last_new = (sp.ss..=sp.se).filter(|&i| abs(i) == 1).max().unwrap_or(0);
            let mut run = 0u32;
            block_bits.clear();
            for (i, &x) in k.iter().enumerate().take(sp.se + 1).skip(sp.ss) {
                let a = abs(i);
                if a == 0 { run += 1; continue; }
                while run > 15 && i <= last_new {
                    emit_eobrun_ref(sink, &mut eobrun, &mut pending, slot);
                    sink.sym(slot, 0xf0);
                    run -= 16;
                    for &b in &block_bits { sink.bits(u32::from(b), 1); }
                    block_bits.clear();
                }
                if a > 1 { block_bits.push((a & 1) as u8); continue; }
                emit_eobrun_ref(sink, &mut eobrun, &mut pending, slot);
                sink.sym(slot, ((run << 4) | 1) as u8);
                sink.bits(u32::from(x >= 0), 1);
                for &b in &block_bits { sink.bits(u32::from(b), 1); }
                block_bits.clear();
                run = 0;
            }
            if run > 0 || !block_bits.is_empty() {
                eobrun += 1;
                pending.extend_from_slice(&block_bits);
                if eobrun == 0x7fff || pending.len() > 1000 - 64 + 1 { emit_eobrun_ref(sink, &mut eobrun, &mut pending, slot); }
            }
            Ok(())
        })?;
        if progressive_ac { emit_eobrun_ref(sink, &mut eobrun, &mut pending, ac_slot(sp.comps[0])); }
        Ok(())
    }


    #[derive(Default)]
    struct Record(Vec<(u8, u8, u32, u32)>);
    impl Sink for Record {
        fn sym(&mut self, slot: usize, s: u8) { self.0.push((0, slot as u8, u32::from(s), 0)); }
        fn bits(&mut self, v: u32, n: u32) { self.0.push((1, 0, v & if n >= 32 { u32::MAX } else { (1u32 << n) - 1 }, n)); }
    }
    fn noisy_jpeg(w: u32, h: u32, q: u8, gray: bool, amp: u32) -> Vec<u8> {
        let mut z = 0x2545_f491_u32;
        let px: Vec<u8> = (0..w * h * 3).map(|i| { z ^= z << 13; z ^= z >> 17; z ^= z << 5; let (x, y) = ((i / 3) % w, (i / 3) / w); ((x * 3 + y * 2 + (i % 3) * 40) % 256).wrapping_add(if amp == 0 { 0 } else { z % amp }) as u8 }).collect();
        let mut out = Vec::new();
        let img = image::RgbImage::from_raw(w, h, px).unwrap();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q);
        if gray { enc.encode(image::DynamicImage::ImageRgb8(img).to_luma8().as_raw(), w, h, image::ExtendedColorType::L8).unwrap(); } else { enc.encode(img.as_raw(), w, h, image::ExtendedColorType::Rgb8).unwrap(); }
        out
    }
    #[test]
    fn optimized_symbol_stream_equals_the_reference() {
        let mut srcs = Vec::new();
        for (w, h, gray) in [(97u32, 61u32, false), (64, 48, true), (33, 130, false), (8, 8, true)] {
            for q in [40u8, 85, 98] { srcs.push(base_jpeg(w, h, q, gray)); }
        }
        for (w, h, q, gray, amp) in [(160u32, 120u32, 100u8, false, 255u32), (96, 64, 95, true, 60), (1600, 1600, 50, true, 0), (300, 200, 75, false, 9)] { srcs.push(noisy_jpeg(w, h, q, gray, amp)); }
        for src in &srcs {
            let im = decode(src).unwrap();
            let masks = Masks::new(&im);
            for (script, baseline, _) in scripts(im.geo.comps.len()) {
                let dc_slot = |c: usize| if baseline { usize::from(c > 0) } else { c };
                let ac_slot = |c: usize| 4 + if baseline { usize::from(c > 0) } else { 0 };
                for sp in &script {
                    let (mut a, mut b) = (Record::default(), Record::default());
                    encode_scan(&im, &masks, sp, dc_slot, ac_slot, &mut a).unwrap();
                    encode_scan_ref(&im, sp, &dc_slot, &ac_slot, &mut b).unwrap();
                    assert!(a.0 == b.0, "scan {}..{} ah {} al {}: {} vs {} events", sp.ss, sp.se, sp.ah, sp.al, a.0.len(), b.0.len());
                }
            }
        }
    }
    #[test]
    fn every_layout_round_trips_coefficients_and_pixels() {
        // Odd sizes exercise partial MCUs; gray and colour; several qualities.
        for (w, h, gray) in [(97u32, 61u32, false), (64, 48, true), (33, 130, false), (8, 8, true)] {
            for q in [40u8, 85, 98] {
                let src = base_jpeg(w, h, q, gray);
                let a = decode(&src).unwrap();
                for i in 0..scripts(a.geo.comps.len()).len() {
                    for flat in [false, true] {
                        let out = reencode(&src, i, flat);
                        verify(&src, &a, &out).unwrap_or_else(|e| panic!("{w}x{h} gray={gray} q={q} script {i} flat={flat}: {e}"));
                        assert_eq!(pixels(&src), pixels(&out), "{w}x{h} q={q} script {i}");
                    }
                }
            }
        }
    }

    #[test]
    fn optimizes_progressive_and_restart_sources() {
        let src = base_jpeg(160, 120, 90, false);
        // Suboptimal progressive (successive approximation and spectral selection).
        for i in [1, 2] {
            let prog = reencode(&src, i, true);
            assert!(decode(&prog).unwrap().progressive);
            let o = optimize(&prog).unwrap();
            assert!(o.source_progressive && o.bytes.len() < prog.len());
            assert_eq!(pixels(&o.bytes), pixels(&src));
        }
        // Restart markers in the source are decoded and dropped.
        let rst = rewrite_with_restart(&src, 3);
        let o = optimize(&rst).unwrap();
        assert!(o.dropped_restart);
        assert_eq!(pixels(&o.bytes), pixels(&src));
        assert!(!o.bytes.windows(2).any(|w| w[0] == 0xff && (0xd0..=0xd7).contains(&w[1])));
    }

    #[test]
    fn rejects_damage_and_never_panics() {
        let src = reencode(&base_jpeg(64, 48, 80, false), 1, false);
        assert!(decode(&src[..src.len() - 30]).is_err());
        for i in 0..src.len() {
            let mut m = src.clone();
            m[i] ^= 0x5a;
            if let Ok(o) = optimize(&m) { decode(&o.bytes).unwrap(); }
        }
    }
}
