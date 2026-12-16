//! Coefficient-preserving baseline JPEG optimizer.
//!
//! Supported: SOF0 (8-bit baseline sequential DCT, Huffman), one scan holding
//! every component (1 or 3 components, any legal sampling factors), optional
//! DRI/RST restart intervals. Only DHT segments and the entropy-coded data are
//! rewritten; every other segment is copied byte-for-byte in order. The
//! quantized DCT coefficients are re-encoded unchanged with per-image optimal
//! Huffman tables (T.81 Annex K.2), then verified block-by-block.
pub(crate) mod coef;
pub(crate) mod encoder;
pub(crate) mod entropy;

use crate::photo_opt::OptError;
use entropy::{category, extend, Decoder, Encoder, Reader, Table, Writer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Component { pub id: u8, pub h: u8, pub v: u8, pub tq: u8, pub td: u8, pub ta: u8 }

#[derive(Clone, Copy, Debug)]
pub(crate) struct Segment { pub marker: u8, pub start: usize, pub end: usize }

pub(crate) struct Parsed {
    pub width: u16,
    pub height: u16,
    pub comps: Vec<Component>,
    /// Segments between SOI and SOS, in file order (DHT included).
    pub segments: Vec<Segment>,
    pub sos: Segment,
    pub scan: (usize, usize),
    pub dc: [Option<Table>; 4],
    pub ac: [Option<Table>; 4],
    pub restart: u16,
    /// Bytes after EOI (empty range when the file ends at EOI). Copied
    /// unchanged by `optimize`; `check_exact_metadata` decides whether they
    /// can be carried.
    pub trailer: (usize, usize),
}
impl Parsed {
    pub fn sampling(&self) -> String {
        if self.comps.len() == 1 { return "grayscale".into(); }
        let c = &self.comps;
        if c.iter().all(|x| x.h == c[0].h && x.v == c[0].v) { return "4:4:4".into(); }
        if c[0].h == 2 && c[0].v == 2 && c[1..].iter().all(|x| x.h == 1 && x.v == 1) { return "4:2:0".into(); }
        if c[0].h == 2 && c[0].v == 1 && c[1..].iter().all(|x| x.h == 1 && x.v == 1) { return "4:2:2".into(); }
        c.iter().map(|x| format!("{}x{}", x.h, x.v)).collect::<Vec<_>>().join(",")
    }
}

fn bad(msg: impl Into<String>) -> OptError { OptError::Corrupt(format!("JPEG: {}", msg.into())) }
fn unsupported(msg: impl Into<String>) -> OptError { OptError::Unsupported(msg.into()) }

fn be16(b: &[u8], p: usize) -> Result<usize, OptError> {
    Ok(usize::from(u16::from_be_bytes([*b.get(p).ok_or_else(|| bad("truncated"))?, *b.get(p + 1).ok_or_else(|| bad("truncated"))?])))
}

fn parse_dht(payload: &[u8], dc: &mut [Option<Table>; 4], ac: &mut [Option<Table>; 4]) -> Result<(), OptError> {
    let mut p = 0;
    while p < payload.len() {
        let tc = payload[p] >> 4;
        let th = usize::from(payload[p] & 15);
        if tc > 1 || th > 3 { return Err(bad("invalid DHT class or id")); }
        let counts: [u8; 16] = payload.get(p + 1..p + 17).ok_or_else(|| bad("truncated DHT"))?.try_into().map_err(|_| bad("DHT"))?;
        let n: usize = counts.iter().map(|&c| usize::from(c)).sum();
        let values = payload.get(p + 17..p + 17 + n).ok_or_else(|| bad("truncated DHT"))?.to_vec();
        let t = Table { counts, values };
        Decoder::new(&t)?;
        if tc == 0 { dc[th] = Some(t); } else { ac[th] = Some(t); }
        p += 17 + n;
    }
    Ok(())
}

/// Parse the container. Returns `Unsupported` for valid JPEG features outside
/// the supported subset and `Corrupt` for malformed structure.
pub(crate) fn parse(b: &[u8]) -> Result<Parsed, OptError> {
    if b.get(..2) != Some(&[0xff, 0xd8][..]) { return Err(bad("missing SOI")); }
    let mut p = 2usize;
    let mut segments = Vec::new();
    let (mut dc, mut ac): ([Option<Table>; 4], [Option<Table>; 4]) = Default::default();
    let mut qt = [false; 4];
    let mut frame: Option<(u16, u16, Vec<Component>)> = None;
    let mut restart = 0u16;
    loop {
        if segments.len() > 4096 { return Err(unsupported("more than 4096 JPEG header segments")); }
        if b.get(p) != Some(&0xff) { return Err(bad("expected a marker")); }
        let marker = *b.get(p + 1).ok_or_else(|| bad("truncated marker"))?;
        if marker == 0xff { return Err(unsupported("JPEG fill bytes between header segments")); }
        match marker {
            0xd8 | 0xd9 | 0x01 | 0xd0..=0xd7 | 0x00 => return Err(bad(format!("unexpected marker {marker:#04x} before the scan"))),
            _ => {}
        }
        let len = be16(b, p + 2)?;
        if len < 2 { return Err(bad("segment length below 2")); }
        let end = p.checked_add(2 + len).ok_or_else(|| bad("segment overflow"))?;
        let payload = b.get(p + 4..end).ok_or_else(|| bad("truncated segment"))?;
        let seg = Segment { marker, start: p, end };
        match marker {
            0xc0 => {
                if frame.is_some() { return Err(bad("multiple frames")); }
                if payload.len() < 6 { return Err(bad("short SOF")); }
                if payload[0] != 8 { return Err(unsupported("JPEG sample precision other than 8 bits")); }
                let height = be16(payload, 1)? as u16;
                let width = be16(payload, 3)? as u16;
                let nf = usize::from(payload[5]);
                if payload.len() != 6 + 3 * nf { return Err(bad("SOF length")); }
                if height == 0 { return Err(unsupported("JPEG height defined by DNL")); }
                if width == 0 { return Err(bad("zero width")); }
                if nf != 1 && nf != 3 { return Err(unsupported(format!("JPEG with {nf} components (CMYK/YCCK or other layouts)"))); }
                let mut comps = Vec::new();
                for i in 0..nf {
                    let c = &payload[6 + 3 * i..9 + 3 * i];
                    let (h, v) = (c[1] >> 4, c[1] & 15);
                    if !(1..=4).contains(&h) || !(1..=4).contains(&v) || c[2] > 3 { return Err(bad("invalid component sampling or table")); }
                    if comps.iter().any(|x: &Component| x.id == c[0]) { return Err(bad("duplicate component id")); }
                    comps.push(Component { id: c[0], h, v, tq: c[2], td: 0, ta: 0 });
                }
                if nf > 1 && comps.iter().map(|c| u32::from(c.h) * u32::from(c.v)).sum::<u32>() > 10 { return Err(bad("more than 10 blocks per MCU")); }
                frame = Some((width, height, comps));
            }
            0xc1..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => return Err(unsupported("progressive, extended, lossless, hierarchical or arithmetic JPEG")),
            0xcc => return Err(unsupported("arithmetic-coded JPEG (DAC)")),
            0xc8 | 0xf0..=0xfd | 0x02..=0xbf => return Err(unsupported(format!("reserved JPEG marker {marker:#04x}"))),
            0xc4 => parse_dht(payload, &mut dc, &mut ac)?,
            0xdb => {
                let mut q = 0;
                while q < payload.len() {
                    let (pq, tq) = (payload[q] >> 4, usize::from(payload[q] & 15));
                    if pq != 0 { return Err(unsupported("16-bit JPEG quantization tables")); }
                    if tq > 3 || q + 65 > payload.len() { return Err(bad("invalid DQT")); }
                    qt[tq] = true;
                    q += 65;
                }
            }
            0xdd => {
                if payload.len() != 2 { return Err(bad("DRI length")); }
                restart = be16(payload, 0)? as u16;
            }
            0xdc => return Err(unsupported("DNL marker")),
            0xde | 0xdf => return Err(unsupported("hierarchical JPEG")),
            0xda => {
                let (width, height, mut comps) = frame.take().ok_or_else(|| bad("SOS before SOF"))?;
                let ns = usize::from(*payload.first().ok_or_else(|| bad("short SOS"))?);
                if payload.len() != 4 + 2 * ns { return Err(bad("SOS length")); }
                if ns != comps.len() { return Err(unsupported("JPEG with several scans (non-interleaved components)")); }
                for i in 0..ns {
                    let (cs, t) = (payload[1 + 2 * i], payload[2 + 2 * i]);
                    let c = comps.get_mut(i).ok_or_else(|| bad("SOS component"))?;
                    if c.id != cs { return Err(bad("scan component order differs from frame")); }
                    c.td = t >> 4;
                    c.ta = t & 15;
                    if c.td > 3 || c.ta > 3 { return Err(bad("invalid scan table selector")); }
                    if dc[usize::from(c.td)].is_none() || ac[usize::from(c.ta)].is_none() { return Err(bad("scan uses an undefined Huffman table")); }
                    if !qt[usize::from(c.tq)] { return Err(bad("frame uses an undefined quantization table")); }
                }
                let s = &payload[1 + 2 * ns..];
                if s != [0, 63, 0] { return Err(bad("baseline scan must have Ss=0, Se=63, Ah=Al=0")); }
                // Find the end of entropy data: the first marker that is not RSTn.
                let start = end;
                let mut q = start;
                let scan_end = loop {
                    let rel = b.get(q..).ok_or_else(|| bad("scan"))?.iter().position(|&x| x == 0xff).ok_or_else(|| bad("missing EOI"))?;
                    q += rel;
                    let mut m = q + 1;
                    while b.get(m) == Some(&0xff) { m += 1; }
                    match b.get(m) {
                        None => return Err(bad("missing EOI")),
                        Some(0x00) | Some(0xd0..=0xd7) => { q = m + 1; }
                        Some(_) => break (q, m),
                    }
                };
                let (data_end, marker_at) = scan_end;
                if b[marker_at] != 0xd9 { return Err(unsupported("JPEG content after the first scan (multiple scans or DNL)")); }
                return Ok(Parsed { width, height, comps, segments, sos: seg, scan: (start, data_end), dc, ac, restart, trailer: (marker_at + 1, b.len()) });
            }
            _ => {} // APPn, COM, DHT/DQT handled above
        }
        segments.push(seg);
        p = end;
    }
}

struct Geometry { mcux: usize, mcuy: usize, blocks: Vec<(usize, usize, usize)> }
fn geometry(p: &Parsed) -> Geometry {
    let (w, h) = (usize::from(p.width), usize::from(p.height));
    if p.comps.len() == 1 {
        // Non-interleaved: one block per MCU regardless of sampling factors.
        return Geometry { mcux: w.div_ceil(8), mcuy: h.div_ceil(8), blocks: vec![(0, 0, 0)] };
    }
    let hmax = usize::from(p.comps.iter().map(|c| c.h).max().unwrap_or(1));
    let vmax = usize::from(p.comps.iter().map(|c| c.v).max().unwrap_or(1));
    let mut blocks = Vec::new();
    for (ci, c) in p.comps.iter().enumerate() {
        for y in 0..usize::from(c.v) { for x in 0..usize::from(c.h) { blocks.push((ci, x, y)); } }
    }
    Geometry { mcux: w.div_ceil(8 * hmax), mcuy: h.div_ceil(8 * vmax), blocks }
}

/// Streaming block decoder: yields the component index and the 64 quantized
/// coefficients (zigzag order) of each coded block, in coding order.
pub(crate) struct Scan<'a> {
    r: Reader<'a>, dc: Vec<Decoder>, ac: Vec<Decoder>, pred: Vec<i32>, blocks: Vec<usize>,
    total: usize, interval: usize, rst: u8, m: usize, bi: usize, len: usize,
}
impl<'a> Scan<'a> {
    pub fn new(b: &'a [u8], p: &Parsed) -> Result<Self, OptError> {
        let g = geometry(p);
        let dc = p.comps.iter().map(|c| Decoder::new(p.dc[usize::from(c.td)].as_ref().expect("checked in parse"))).collect::<Result<_, _>>()?;
        let ac = p.comps.iter().map(|c| Decoder::new(p.ac[usize::from(c.ta)].as_ref().expect("checked in parse"))).collect::<Result<_, _>>()?;
        let data = &b[p.scan.0..p.scan.1];
        Ok(Self { r: Reader::new(data), dc, ac, pred: vec![0; p.comps.len()], blocks: g.blocks.iter().map(|x| x.0).collect(),
            total: g.mcux * g.mcuy, interval: usize::from(p.restart), rst: 0, m: 0, bi: 0, len: data.len() })
    }
    /// Next block, or `None` after the last block (with end-of-scan checks done).
    pub fn next_block(&mut self, coef: &mut [i16; 64]) -> Result<Option<usize>, OptError> {
        if self.bi == self.blocks.len() { self.bi = 0; self.m += 1; }
        if self.m == self.total {
            if self.r.finish_interval()? != Some(0xd9) { return Err(bad("entropy data does not end at EOI")); }
            if self.r.position() != self.len { return Err(OptError::Unsupported("JPEG bytes between the scan and EOI".into())); }
            self.m += 1;
            return Ok(None);
        }
        if self.m > self.total { return Ok(None); }
        if self.bi == 0 && self.interval > 0 && self.m > 0 && self.m % self.interval == 0 {
            match self.r.finish_interval()? {
                Some(x) if x == 0xd0 + self.rst => { self.r.skip_marker(); self.rst = (self.rst + 1) & 7; self.pred.fill(0); }
                _ => return Err(bad("missing or out-of-order restart marker")),
            }
        }
        let ci = self.blocks[self.bi];
        self.bi += 1;
        let r = &mut self.r;
        coef.fill(0);
        let s = u32::from(self.dc[ci].decode(r)?);
        if s > 11 { return Err(bad("DC category above 11")); }
        let diff = extend(r.get(s)?, s);
        let dcv = self.pred[ci] + diff;
        if !(-2048..=2047).contains(&dcv) { return Err(bad("DC coefficient out of range")); }
        self.pred[ci] = dcv;
        coef[0] = dcv as i16;
        let mut k = 1usize;
        while k < 64 {
            let rs = self.ac[ci].decode(r)?;
            let (run, size) = (usize::from(rs >> 4), u32::from(rs & 15));
            if size == 0 {
                if run == 15 { k += 16; if k > 64 { return Err(bad("ZRL past the end of a block")); } continue; }
                if run == 0 { break; }
                return Err(bad("invalid AC symbol"));
            }
            if size > 10 { return Err(bad("AC category above 10")); }
            k += run;
            if k > 63 { return Err(bad("AC run past the end of a block")); }
            coef[k] = extend(r.get(size)?, size) as i16;
            k += 1;
        }
        Ok(Some(ci))
    }
}

fn walk_scan(b: &[u8], p: &Parsed, mut visit: impl FnMut(usize, &[i16; 64]) -> Result<(), OptError>) -> Result<(), OptError> {
    let mut s = Scan::new(b, p)?;
    let mut coef = [0i16; 64];
    while let Some(ci) = s.next_block(&mut coef)? { visit(ci, &coef)?; }
    Ok(())
}

/// Huffman symbols of one block (zigzag coefficients, DC predictor `pred`):
/// `emit(is_dc, symbol, extra bits, extra bit count)`.
pub(crate) fn symbols(coef: &[i16; 64], pred: i32, mut emit: impl FnMut(bool, u8, u32, u32)) {
    let diff = i32::from(coef[0]) - pred;
    let s = category(diff);
    let bits = if diff < 0 { (diff - 1) as u32 } else { diff as u32 };
    emit(true, s as u8, bits, s);
    // Visit only the nonzero AC coefficients; runs are the gaps between them.
    let mut nz = 0u64;
    for (i, &v) in coef.iter().enumerate().skip(1) { nz |= u64::from(v != 0) << i; }
    let mut pos = 1usize;
    while nz != 0 {
        let i = nz.trailing_zeros() as usize;
        nz &= nz - 1;
        let mut run = (i - pos) as u8;
        while run > 15 { emit(false, 0xf0, 0, 0); run -= 16; }
        let v = i32::from(coef[i]);
        let s = category(v);
        let bits = if v < 0 { (v - 1) as u32 } else { v as u32 };
        emit(false, (run << 4) | s as u8, bits, s);
        pos = i + 1;
    }
    if pos <= 63 { emit(false, 0x00, 0, 0); }
}

pub(crate) struct JpegOptimized { pub bytes: Vec<u8>, pub components: usize, pub sampling: String, pub restart: u16 }

/// Smallest exact encoding of a JPEG's coefficients: the in-place baseline
/// Huffman optimizer (keeps scan structure and restart markers) and the
/// coefficient transcoder (any coding process; baseline or progressive output)
/// both run, and the smaller verified result wins. Errors are reported by
/// priority: corrupt input, then a failed verification, then no gain.
pub(crate) struct Exact { pub bytes: Vec<u8>, pub method: String, pub layout: &'static str, pub notes: Vec<String> }
pub(crate) fn smallest_exact(b: &[u8]) -> Result<Exact, OptError> {
    // Both are built first and only the one that is used is verified: a
    // failed verification turns that result into its error and the other is
    // considered (and verified) instead, exactly as if both had been verified
    // up front.
    let mut a = optimize_unverified(b);
    let (mut t, mut im) = match coef::optimize_unverified(b) { Ok((o, im)) => (Ok(o), Some(im)), Err(e) => (Err(e), None) };
    loop {
        let (la, lt) = (a.as_ref().map(|o| o.bytes.len()).ok(), t.as_ref().map(|o| o.bytes.len()).ok());
        match (la, lt) {
            // Ties go to the in-place result, as `min_by_key` keeps the first.
            (Some(x), y) if y.is_none_or(|y| x <= y) => {
                // The transcoder's decoded coefficients are not needed unless
                // this fails: free them first, so they never coexist with the
                // two coefficient sets this verification decodes.
                im = None;
                if let Err(e) = verify_coefficients(b, &a.as_ref().expect("Some").bytes) { a = Err(e); continue; }
            }
            (_, Some(_)) => {
                let src = match im.take() { Some(x) => x, None => coef::decode(b)? };
                if let Err(e) = coef::verify(b, &src, &t.as_ref().expect("Some").bytes) { t = Err(e); continue; }
            }
            _ => {}
        }
        break;
    }
    drop(im);
    let mut c: Vec<Exact> = Vec::new();
    if let Ok(o) = &a {
        c.push(Exact { bytes: o.bytes.clone(), layout: "baseline", notes: vec![],
            method: format!("jpeg_exact_huffman_optimization ({}, {} component{}{})", o.sampling, o.components, if o.components == 1 { "" } else { "s" }, if o.restart > 0 { ", restart markers" } else { "" }) });
    }
    if let Ok(o) = t.as_ref() {
        let mut notes = Vec::new();
        let from = if o.source_progressive { format!("progressive ({} scans)", o.source_scans) } else if o.source_scans > 1 { format!("multi-scan ({} scans)", o.source_scans) } else { "baseline".into() };
        if o.layout != "baseline" || o.source_progressive { notes.push(format!("Scan layout rewritten losslessly: {from} → {}.", o.layout)); }
        if o.dropped_restart { notes.push("Restart markers removed (they only help damaged-file recovery; decoded pixels are unchanged).".into()); }
        c.push(Exact { bytes: o.bytes.clone(), layout: o.layout, notes,
            method: format!("jpeg_exact_transcode ({} → {}, {}, {} component{})", from, o.layout, o.sampling, o.components, if o.components == 1 { "" } else { "s" }) });
    }
    if let Some(best) = c.into_iter().min_by_key(|e| e.bytes.len()) { return Ok(best); }
    let errs = [a.err(), t.err()];
    for want in [0, 1, 2, 3] {
        for e in errs.iter().flatten() {
            let rank = match e { OptError::Corrupt(_) | OptError::Limit(_) => 0, OptError::Verify(_) => 1, OptError::NoGain => 2, _ => 3 };
            if rank == want { return Err(e.clone()); }
        }
    }
    Err(OptError::NoGain)
}

/// Re-encode with optimal Huffman tables. Returns `NoGain` when the result is
/// not strictly smaller.
pub(crate) fn optimize(b: &[u8]) -> Result<JpegOptimized, OptError> {
    let o = optimize_unverified(b)?;
    verify_coefficients(b, &o.bytes)?;
    Ok(o)
}

/// `optimize` without the final `verify_coefficients(b, &o.bytes)`.
fn optimize_unverified(b: &[u8]) -> Result<JpegOptimized, OptError> {
    let p = parse(b)?;
    let nc = p.comps.len();
    // Pass 1: symbol frequencies per table id, honoring restart predictor resets.
    let mut fdc = [[0u32; 256]; 4];
    let mut fac = [[0u32; 256]; 4];
    let mut pred = vec![0i32; nc];
    let g = geometry(&p);
    let per_mcu = g.blocks.len();
    let interval = usize::from(p.restart) * per_mcu;
    let mut n = 0usize;
    walk_scan(b, &p, |ci, coef| {
        if interval > 0 && n > 0 && n % interval == 0 { pred.fill(0); }
        n += 1;
        let c = p.comps[ci];
        symbols(coef, pred[ci], |is_dc, sym, _, _| {
            if is_dc { fdc[usize::from(c.td)][usize::from(sym)] += 1 } else { fac[usize::from(c.ta)][usize::from(sym)] += 1 }
        });
        pred[ci] = i32::from(coef[0]);
        Ok(())
    })?;
    let used_dc: Vec<u8> = { let mut v: Vec<u8> = p.comps.iter().map(|c| c.td).collect(); v.sort_unstable(); v.dedup(); v };
    let used_ac: Vec<u8> = { let mut v: Vec<u8> = p.comps.iter().map(|c| c.ta).collect(); v.sort_unstable(); v.dedup(); v };
    let mut dht = Vec::new();
    let mut tdc: [Option<Table>; 4] = Default::default();
    let mut tac: [Option<Table>; 4] = Default::default();
    for (class, used, freq, store) in [(0u8, &used_dc, &fdc, &mut tdc), (1u8, &used_ac, &fac, &mut tac)] {
        for &id in used.iter() {
            let t = entropy::optimal_table(&freq[usize::from(id)]);
            dht.push((class << 4) | id);
            dht.extend_from_slice(&t.counts);
            dht.extend_from_slice(&t.values);
            store[usize::from(id)] = Some(t);
        }
    }
    let enc_dc: Vec<Encoder> = p.comps.iter().map(|c| Encoder::new(tdc[usize::from(c.td)].as_ref().expect("built"))).collect::<Result<_, _>>()?;
    let enc_ac: Vec<Encoder> = p.comps.iter().map(|c| Encoder::new(tac[usize::from(c.ta)].as_ref().expect("built"))).collect::<Result<_, _>>()?;
    // Pass 2: write the scan.
    let mut w = Writer::new(p.scan.1 - p.scan.0);
    pred.fill(0);
    let (mut n, mut rst) = (0usize, 0u8);
    let mut err = None;
    walk_scan(b, &p, |ci, coef| {
        if interval > 0 && n > 0 && n % interval == 0 { pred.fill(0); w.marker(0xd0 + rst); rst = (rst + 1) & 7; }
        n += 1;
        symbols(coef, pred[ci], |is_dc, sym, bits, size| {
            let r = if is_dc { enc_dc[ci].put_with(&mut w, sym, bits, size) } else { enc_ac[ci].put_with(&mut w, sym, bits, size) };
            if let Err(e) = r { err.get_or_insert(e); }
        });
        pred[ci] = i32::from(coef[0]);
        Ok(())
    })?;
    if let Some(e) = err { return Err(e); }
    w.pad();
    let scan = w.out;
    let mut out = Vec::with_capacity(b.len());
    out.extend_from_slice(&[0xff, 0xd8]);
    for s in &p.segments { if s.marker != 0xc4 { out.extend_from_slice(&b[s.start..s.end]); } }
    let dht_len = dht.len() + 2;
    if dht_len > 0xffff { return Err(OptError::Verify("DHT too large".into())); }
    out.extend_from_slice(&[0xff, 0xc4]);
    out.extend_from_slice(&(dht_len as u16).to_be_bytes());
    out.extend_from_slice(&dht);
    out.extend_from_slice(&b[p.sos.start..p.sos.end]);
    out.extend_from_slice(&scan);
    out.extend_from_slice(&[0xff, 0xd9]);
    let primary_end = out.len();
    // Data after EOI stays right after the image, byte for byte, so that
    // anything located relative to the end of the primary image or of the
    // file is still found.
    out.extend_from_slice(&b[p.trailer.0..p.trailer.1]);
    if out.len() >= b.len() { return Err(OptError::NoGain); }
    // MPF addresses the appended images by offset: move them with the scan.
    rewrite_mpf(b, p.trailer.0, &mut out, primary_end)?;
    Ok(JpegOptimized { bytes: out, components: nc, sampling: p.sampling(), restart: p.restart })
}

/// Re-parse both files and prove: same non-DHT segments in the same order,
/// same SOS, and identical quantized coefficients for every coded block.
pub(crate) fn verify_coefficients(a: &[u8], b: &[u8]) -> Result<(), OptError> {
    let pa = parse(a).map_err(|e| OptError::Verify(format!("original: {e}")))?;
    let pb = parse(b).map_err(|e| OptError::Verify(format!("candidate does not parse: {e}")))?;
    let keep = |p: &Parsed, x: &[u8]| -> Vec<Vec<u8>> { p.segments.iter().filter(|s| s.marker != 0xc4).map(|s| normalized_segment(&x[s.start..s.end])).collect() };
    if keep(&pa, a) != keep(&pb, b) { return Err(OptError::Verify("JPEG segments differ".into())); }
    if a[pa.sos.start..pa.sos.end] != b[pb.sos.start..pb.sos.end] || pa.comps != pb.comps || pa.restart != pb.restart {
        return Err(OptError::Verify("JPEG frame or scan header differs".into()));
    }
    if a[pa.trailer.0..pa.trailer.1] != b[pb.trailer.0..pb.trailer.1] { return Err(OptError::Verify("data after EOI differs".into())); }
    // Lockstep: O(1) memory regardless of image size.
    let mut sa = Scan::new(a, &pa)?;
    let mut sb = Scan::new(b, &pb).map_err(|e| OptError::Verify(format!("candidate scan: {e}")))?;
    let (mut ca, mut cb) = ([0i16; 64], [0i16; 64]);
    loop {
        let x = sa.next_block(&mut ca)?;
        let y = sb.next_block(&mut cb).map_err(|e| OptError::Verify(format!("candidate scan: {e}")))?;
        match (x, y) {
            (None, None) => return Ok(()),
            (Some(i), Some(j)) if i == j && ca == cb => {}
            _ => return Err(OptError::Verify("quantized coefficients differ".into())),
        }
    }
}

/// A segment (marker included) for comparison: MPF entry sizes and offsets
/// legitimately change (see `rewrite_mpf`, which verifies them separately);
/// everything else must be byte-identical.
pub(crate) fn normalized_segment(seg: &[u8]) -> Vec<u8> {
    let mut v = seg.to_vec();
    if v.get(1) == Some(&0xe2) && v.len() > 4 {
        if let Some(m) = mpf_index(&v[4..]) { for i in 0..m.count { v[4 + m.entries + 16 * i + 4..4 + m.entries + 16 * i + 12].fill(0); } }
    }
    v
}

/// MP Index IFD of an APP2 `MPF\0` payload: byte order and the position (in
/// the payload) and number of the 16-byte MP entries.
pub(crate) struct MpfIndex { le: bool, tiff: usize, entries: usize, count: usize }
pub(crate) fn mpf_index(payload: &[u8]) -> Option<MpfIndex> {
    let tiff = payload.strip_prefix(b"MPF\0")?;
    let le = match tiff.get(..2)? { b"II" => true, b"MM" => false, _ => return None };
    let g16 = |p: usize| tiff.get(p..p + 2).map(|a| if le { u16::from_le_bytes([a[0], a[1]]) } else { u16::from_be_bytes([a[0], a[1]]) });
    let g32 = |p: usize| tiff.get(p..p + 4).map(|a| { let a = [a[0], a[1], a[2], a[3]]; if le { u32::from_le_bytes(a) } else { u32::from_be_bytes(a) } });
    if g16(2)? != 42 { return None; }
    let ifd = g32(4)? as usize;
    let n = usize::from(g16(ifd)?);
    for i in 0..n.min(256) {
        let e = ifd + 2 + 12 * i;
        if g16(e)? == 0xb002 {
            let (size, off) = (g32(e + 4)? as usize, g32(e + 8)? as usize);
            if size % 16 != 0 || size == 0 || off.checked_add(size)? > tiff.len() { return None; }
            return Some(MpfIndex { le, tiff: 4, entries: 4 + off, count: size / 16 });
        }
    }
    None
}

/// Positions of every APP2 MPF payload (absolute, payload start) before the scan.
fn mpf_payloads(b: &[u8]) -> Vec<(usize, usize)> {
    let mut v = Vec::new();
    let mut p = 2usize;
    while p + 4 <= b.len() && b[p] == 0xff && b[p + 1] != 0xda && b[p + 1] != 0xd9 {
        let end = p + 2 + usize::from(u16::from_be_bytes([b[p + 2], b[p + 3]]));
        if end > b.len() { break; }
        if b[p + 1] == 0xe2 && b[p + 4..end].starts_with(b"MPF\0") { v.push((p + 4, end)); }
        p = end;
    }
    v
}

/// The exact optimizer changes the primary image's length. MPF entries give
/// the primary image's size and each appended image's offset (relative to the
/// MPF TIFF header): update them for the new layout and prove that every entry
/// still points at the same bytes. Files without MPF are unchanged.
fn rewrite_mpf(src: &[u8], src_end: usize, out: &mut [u8], out_end: usize) -> Result<(), OptError> {
    let (a, b) = (mpf_payloads(src), mpf_payloads(out));
    if a.is_empty() { return Ok(()); }
    if a.len() != 1 || b.len() != 1 { return Err(unsupported("more than one MPF segment")); }
    let ((sa, sa_end), (oa, oa_end)) = (a[0], b[0]);
    let m = mpf_index(&src[sa..sa_end]).ok_or_else(|| unsupported("unreadable MPF index"))?;
    let rd = |x: &[u8], p: usize| { let v = [x[p], x[p + 1], x[p + 2], x[p + 3]]; (if m.le { u32::from_le_bytes(v) } else { u32::from_be_bytes(v) }) as usize };
    let wr = |x: &mut [u8], p: usize, v: usize| -> Result<(), OptError> {
        let v = u32::try_from(v).map_err(|_| unsupported("MPF offset overflow"))?;
        x[p..p + 4].copy_from_slice(&if m.le { v.to_le_bytes() } else { v.to_be_bytes() });
        Ok(())
    };
    let (st, ot) = (sa + m.tiff, oa + m.tiff);
    for i in 0..m.count {
        let (se, oe) = (sa + m.entries + 16 * i, oa + m.entries + 16 * i);
        if oe + 16 > oa_end { return Err(unsupported("MPF entry outside its segment")); }
        let (size, off) = (rd(src, se + 4), rd(src, se + 8));
        if off == 0 {
            // The primary image (starts at SOI): its size may be recorded.
            if size == src_end { wr(out, oe + 4, out_end)?; }
            else if size != 0 { return Err(unsupported("MPF primary image size does not match the file")); }
            continue;
        }
        let abs = st.checked_add(off).filter(|&x| x >= src_end && x.checked_add(size).is_some_and(|e| e <= src.len()))
            .ok_or_else(|| unsupported("MPF entry does not point after the primary image"))?;
        let new_abs = abs - src_end + out_end;
        wr(out, oe + 8, new_abs.checked_sub(ot).ok_or_else(|| unsupported("MPF offset underflow"))?)?;
        if out.get(new_abs..new_abs + size) != src.get(abs..abs + size) { return Err(OptError::Verify("MPF entry no longer points at its image".into())); }
    }
    Ok(())
}

/// Classify an APPn/COM segment. `Ok(kind)` for known semantics that do not
/// depend on scan byte offsets; `Err(description)` otherwise.
pub(crate) fn classify(marker: u8, payload: &[u8]) -> Result<&'static str, String> {
    Ok(match marker {
        0xe0 if payload.starts_with(b"JFIF\0") || payload.starts_with(b"JFXX\0") => "JFIF",
        0xe1 if payload.starts_with(b"Exif\0\0") => "EXIF",
        0xe1 if payload.starts_with(b"http://ns.adobe.com/xap/1.0/\0") => "XMP",
        0xe1 if payload.starts_with(b"http://ns.adobe.com/xmp/extension/\0") => "Extended XMP",
        0xe2 if payload.starts_with(b"ICC_PROFILE\0") => "ICC",
        0xe2 if payload.starts_with(b"MPF\0") => return Err("multi-picture JPEG (MPF) with offset-dependent auxiliary images".into()),
        0xe2 if payload.starts_with(b"urn:iso:std:iso:ts:21496:-1\0") => return Err("ISO 21496-1 gain-map JPEG".into()),
        0xeb => return Err("JUMBF/content-credential data (APP11) whose signatures cover the image bytes".into()),
        0xed if payload.starts_with(b"Photoshop 3.0\0") => "IPTC/Photoshop",
        0xee if payload.starts_with(b"Adobe") => "Adobe",
        0xfe => "COM",
        m => return Err(format!("unrecognized JPEG application segment APP{} ({})", m.wrapping_sub(0xe0), String::from_utf8_lossy(&payload[..payload.len().min(12)]).trim_matches('\0'))),
    })
}

/// Container-level walk of a JPEG of any coding process (baseline,
/// progressive, multi-scan): every segment and entropy-coded segment must be
/// complete up to EOI. Returns every APPn/COM segment in the file (marker,
/// payload, found after the first scan), including segments between the
/// scans of progressive JPEGs, and the bytes after EOI (empty when the file
/// ends there). Callers that would drop or orphan those bytes (re-encode,
/// metadata removal) must refuse or report anything but padding: see
/// `appended` and the re-encode gate (`container_gate`).
pub(crate) type Container<'a> = (Vec<(u8, &'a [u8], bool)>, &'a [u8]);
pub(crate) fn container_check(b: &[u8]) -> Result<Container<'_>, OptError> {
    if b.get(..2) != Some(&[0xff, 0xd8][..]) { return Err(bad("missing SOI")); }
    let mut p = 2usize;
    let mut segments = Vec::new();
    let mut after_scan = false;
    loop {
        if b.get(p) != Some(&0xff) { return Err(bad("expected a marker")); }
        while b.get(p + 1) == Some(&0xff) { p += 1; }
        let m = *b.get(p + 1).ok_or_else(|| bad("truncated marker"))?;
        match m {
            0xd9 => return Ok((segments, &b[p + 2..])),
            0xd8 => return Err(bad("nested SOI")),
            0x00 => return Err(bad("stuffed byte outside entropy data")),
            0x01 | 0xd0..=0xd7 => { p += 2; }
            _ => {
                let len = usize::from(u16::from_be_bytes([*b.get(p + 2).ok_or_else(|| bad("truncated segment"))?, *b.get(p + 3).ok_or_else(|| bad("truncated segment"))?]));
                if len < 2 { return Err(bad("segment length")); }
                let end = p + 2 + len;
                if end > b.len() { return Err(bad("truncated segment")); }
                if (0xe0..=0xef).contains(&m) || m == 0xfe { segments.push((m, &b[p + 4..end], after_scan)); }
                p = end;
                if m == 0xda {
                    after_scan = true;
                    // Skip entropy-coded data up to the next non-RST marker.
                    loop {
                        let rel = b.get(p..).unwrap_or(&[]).iter().position(|&x| x == 0xff).ok_or_else(|| bad("missing EOI"))?;
                        let mut n = p + rel + 1;
                        while b.get(n) == Some(&0xff) { n += 1; }
                        match b.get(n) {
                            None => return Err(bad("missing EOI")),
                            Some(0x00) | Some(0xd0..=0xd7) => p = n + 1,
                            Some(_) => { p = n - 1; break; }
                        }
                    }
                }
            }
        }
    }
}

/// Refuse bytes after EOI that a re-encode or metadata removal would lose or
/// orphan. Padding carries nothing and is allowed.
pub(crate) fn appended(trailer: &[u8]) -> Result<(), OptError> {
    if trailer.is_empty() || is_padding(trailer) { return Ok(()); }
    Err(unsupported(format!("{} bytes of data after the JPEG end-of-image marker (for example motion-photo or appended content)", trailer.len())))
}

/// APPn/COM segments before the first scan, found by walking real marker
/// boundaries; works for any SOF type. `None` if the header is malformed.
pub(crate) fn header_metadata(b: &[u8]) -> Option<Vec<(u8, &[u8])>> {
    if b.get(..2)? != [0xff, 0xd8] { return None; }
    let mut p = 2usize;
    let mut out = Vec::new();
    for _ in 0..4096 {
        if *b.get(p)? != 0xff { return None; }
        while b.get(p + 1) == Some(&0xff) { p += 1; }
        let m = *b.get(p + 1)?;
        if m == 0xda || m == 0xd9 { return Some(out); }
        let len = usize::from(u16::from_be_bytes([*b.get(p + 2)?, *b.get(p + 3)?]));
        if len < 2 { return None; }
        let payload = b.get(p + 4..p + 2 + len)?;
        if (0xe0..=0xef).contains(&m) || m == 0xfe { out.push((m, payload)); }
        p += 2 + len;
    }
    None
}

/// Labels of everything the exact route keeps byte for byte (every APPn/COM
/// segment, in any position, and the data after EOI). Works for any coding
/// process; `Corrupt` only for a container that does not walk to EOI.
pub(crate) fn check_exact_metadata(b: &[u8]) -> Result<Vec<String>, OptError> {
    let (segments, trailer) = container_check(b)?;
    let mut kinds: Vec<String> = Vec::new();
    for (marker, payload, _) in segments {
        // APPn/COM segments carry no scan offsets, so they are kept byte for
        // byte whatever they are. MPF offsets are rewritten by the optimizers.
        let kind = match classify(marker, payload) {
            Ok(k) => k.to_string(),
            Err(_) if marker == 0xe2 && payload.starts_with(b"MPF\0") => "MPF (offsets updated)".into(),
            Err(_) if marker == 0xe2 => "ISO 21496-1 gain-map".into(),
            Err(_) if marker == 0xeb => "JUMBF/content credentials (kept; a signature over the original bytes no longer matches)".into(),
            Err(_) => format!("APP{}", marker.wrapping_sub(0xe0)),
        };
        if kinds.last() != Some(&kind) { kinds.push(kind); }
    }
    if !trailer.is_empty() {
        let xmp = crate::photo::jpeg_xmp(b);
        let aux = crate::gainmap::jpeg_aux(b);
        kinds.push(match classify_trailer(trailer, xmp.as_deref()) {
            Ok(k) => k.to_string(),
            Err(_) if aux.gain_map || aux.multi_picture || aux.iso_gain_map => "gain map / auxiliary images after EOI".into(),
            Err(_) => format!("{} bytes after EOI (kept right after the image)", trailer.len()),
        });
    }
    Ok(kinds)
}

pub(crate) fn is_padding(t: &[u8]) -> bool { t.iter().all(|&x| x == 0) || t.iter().all(|&x| x == 0xff) }

/// Samsung trailer: data blocks followed by an `SEFH` directory and an
/// 8-byte tail (directory length, little-endian, then `SEFT`). Each entry
/// locates its block by its distance back from the directory, so the trailer
/// does not depend on where it starts in the file. Returns where the first
/// block starts, or `None` if the structure does not check out.
fn sef_start(t: &[u8]) -> Option<usize> {
    let le = |p: usize| t.get(p..p + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]) as usize);
    let n = t.len().checked_sub(8)?;
    if &t[n + 4..] != b"SEFT" { return None; }
    let dir = n.checked_sub(le(n)?)?;
    if t.get(dir..dir + 4)? != b"SEFH" { return None; }
    let count = le(dir + 8)?;
    if count == 0 || 12 + count.checked_mul(12)? > n - dir { return None; }
    let mut first = dir;
    for i in 0..count {
        let e = dir + 12 + 12 * i;
        let (back, size) = (le(e + 4)?, le(e + 8)?);
        let start = dir.checked_sub(back)?;
        if start + size > dir { return None; }
        first = first.min(start);
    }
    Some(first)
}

/// Classify the bytes after EOI for the exact route. The exact route moves
/// them (the scan before them changes length) but keeps them byte for byte
/// at the end of the file, so they may be carried only when nothing locates
/// them by absolute file offset. MPF, the one standard JPEG mechanism that
/// does, is refused separately (`check_exact_metadata`). Accepted:
/// * padding (all 0x00 or all 0xFF), written by many cameras and editors;
/// * a Samsung SEF trailer, located from the end of the file;
/// * a motion-photo video declared by XMP (GCamera MotionPhoto/MicroVideo,
///   Container directory), located from the end of the file.
///
/// Anything else may hold absolute offsets and is refused.
pub(crate) fn classify_trailer(t: &[u8], xmp: Option<&[u8]>) -> Result<&'static str, String> {
    if is_padding(t) { return Ok("padding after EOI"); }
    if let Some(s) = sef_start(t) {
        if is_padding(&t[..s]) { return Ok("Samsung SEF trailer after EOI"); }
    }
    let motion = xmp.is_some_and(|x| [&b"MotionPhoto"[..], b"MicroVideo"].iter().any(|k| x.windows(k.len()).any(|w| w == *k)));
    if motion {
        // An ISO-BMFF file (its first box is `ftyp`), after optional padding.
        let box_at = t.windows(4).position(|w| w == b"ftyp").and_then(|f| f.checked_sub(4));
        if box_at.is_some_and(|b| is_padding(&t[..b])) { return Ok("motion-photo video after EOI"); }
    }
    Err(format!("{} bytes of unrecognized data after the JPEG end-of-image marker, which may depend on file offsets", t.len()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use image::codecs::jpeg::JpegEncoder;
    use image::ExtendedColorType;

    pub(crate) fn sample_rgb(w: u32, h: u32) -> Vec<u8> {
        (0..w * h).flat_map(|i| {
            let (x, y) = (i % w, i / w);
            [((x * 7 + y * 3) % 256) as u8, ((x * x / 5 + y) % 256) as u8, (((x ^ y) * 5) % 256) as u8]
        }).collect()
    }
    pub(crate) fn encode(w: u32, h: u32, q: u8, gray: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let px = sample_rgb(w, h);
        if gray {
            let g: Vec<u8> = px.chunks(3).map(|c| c[1]).collect();
            JpegEncoder::new_with_quality(&mut out, q).encode(&g, w, h, ExtendedColorType::L8).unwrap();
        } else {
            JpegEncoder::new_with_quality(&mut out, q).encode(&px, w, h, ExtendedColorType::Rgb8).unwrap();
        }
        out
    }
    fn pixels(b: &[u8]) -> Vec<u8> { image::load_from_memory(b).unwrap().into_bytes() }

    #[test]
    fn standard_table_jpegs_shrink_with_identical_coefficients_and_pixels() {
        for &(w, h, q, gray) in &[(64u32, 48u32, 90u8, false), (33, 17, 75, false), (1, 1, 50, false), (57, 41, 95, true), (8, 8, 100, false)] {
            let src = encode(w, h, q, gray);
            match optimize(&src) {
                Ok(o) => {
                    assert!(o.bytes.len() < src.len());
                    verify_coefficients(&src, &o.bytes).unwrap();
                    assert_eq!(pixels(&src), pixels(&o.bytes), "{w}x{h} q{q}");
                }
                Err(OptError::NoGain) => assert!(w * h <= 64, "tiny images may not gain"),
                Err(e) => panic!("{w}x{h}: {e:?}"),
            }
        }
    }

    /// Rebuild `src` with a different sampling layout by splicing: decode with
    /// our walker and write a new frame. Used to exercise 4:2:0 and restarts.
    pub(crate) fn rewrite_with_restart(src: &[u8], interval: u16) -> Vec<u8> {
        let p = parse(src).unwrap();
        let g = geometry(&p);
        let mut out = vec![0xff, 0xd8];
        for s in &p.segments { out.extend_from_slice(&src[s.start..s.end]); }
        out.extend_from_slice(&[0xff, 0xdd, 0, 4]);
        out.extend_from_slice(&interval.to_be_bytes());
        out.extend_from_slice(&src[p.sos.start..p.sos.end]);
        let enc_dc: Vec<Encoder> = p.comps.iter().map(|c| Encoder::new(p.dc[usize::from(c.td)].as_ref().unwrap()).unwrap()).collect();
        let enc_ac: Vec<Encoder> = p.comps.iter().map(|c| Encoder::new(p.ac[usize::from(c.ta)].as_ref().unwrap()).unwrap()).collect();
        let mut w = Writer::new(1024);
        let mut pred = vec![0i32; p.comps.len()];
        let per = g.blocks.len() * usize::from(interval);
        let (mut n, mut rst) = (0usize, 0u8);
        walk_scan(src, &p, |ci, c| {
            if n > 0 && n % per == 0 { pred.fill(0); w.marker(0xd0 + rst); rst = (rst + 1) & 7; }
            n += 1;
            symbols(c, pred[ci], |dc, sym, bits, size| { if dc { enc_dc[ci].put(&mut w, sym).unwrap() } else { enc_ac[ci].put(&mut w, sym).unwrap() }; w.put(bits, size); });
            pred[ci] = i32::from(c[0]);
            Ok(())
        }).unwrap();
        w.pad();
        out.extend_from_slice(&w.out);
        out.extend_from_slice(&[0xff, 0xd9]);
        out
    }

    #[test]
    fn restart_intervals_are_supported_and_preserved() {
        let src = encode(80, 56, 85, false);
        let with_rst = rewrite_with_restart(&src, 3);
        assert_eq!(pixels(&src), pixels(&with_rst), "independent decoder accepts our restart stream");
        let o = optimize(&with_rst).unwrap();
        assert_eq!(o.restart, 3);
        assert_eq!(pixels(&with_rst), pixels(&o.bytes));
        // Damaged restart sequence: swap RST0 for RST5.
        let mut bad = with_rst.clone();
        let pos = bad.windows(2).position(|x| x == [0xff, 0xd0]).unwrap();
        bad[pos + 1] = 0xd5;
        assert!(matches!(optimize(&bad), Err(OptError::Corrupt(_))));
    }

    #[test]
    fn refuses_unsupported_and_malformed() {
        let src = encode(32, 32, 80, false);
        // Progressive marker.
        let mut prog = src.clone();
        let sof = prog.windows(2).position(|x| x == [0xff, 0xc0]).unwrap();
        prog[sof + 1] = 0xc2;
        assert!(matches!(parse(&prog), Err(OptError::Unsupported(_))));
        // Unrecognized data after EOI parses and is kept right after the image.
        let mut trailing = src.clone(); trailing.extend_from_slice(b"MOTION");
        let p = parse(&trailing).unwrap();
        assert_eq!(&trailing[p.trailer.0..p.trailer.1], b"MOTION");
        assert!(check_exact_metadata(&trailing).unwrap().iter().any(|k| k.contains("after EOI")));
        // Truncated scan.
        assert!(optimize(&src[..src.len() - 40]).is_err());
        // Garbage.
        assert!(parse(b"\xff\xd8\xff").is_err());
        // Unknown APP segment is refused for the strict route.
        let mut app = src[..2].to_vec();
        app.extend_from_slice(&[0xff, 0xe9, 0, 6, b'a', b'b', b'c', b'd']);
        app.extend_from_slice(&src[2..]);
        assert_eq!(check_exact_metadata(&app).unwrap(), vec!["APP9".to_string(), "JFIF".to_string()]);
        // An MPF segment without a readable index cannot be rewritten: refused by `optimize`.
        let mut mpf = src[..2].to_vec();
        mpf.extend_from_slice(&[0xff, 0xe2, 0, 6, b'M', b'P', b'F', 0]);
        mpf.extend_from_slice(&src[2..]);
        assert!(matches!(optimize(&mpf), Err(OptError::Unsupported(_)) | Err(OptError::NoGain)));
    }

    /// A Samsung SEF trailer with one block, as written after EOI.
    pub(crate) fn sef_trailer() -> Vec<u8> {
        let block = b"\0\0\x01\x0a\x0e\0\0\0Image_UTC_Data1700000000000".to_vec();
        let mut dir = b"SEFH".to_vec();
        for v in [107u32, 1] { dir.extend_from_slice(&v.to_le_bytes()); }
        dir.extend_from_slice(&[0, 0, 0x01, 0x0a]);
        for v in [block.len() as u32, block.len() as u32] { dir.extend_from_slice(&v.to_le_bytes()); }
        let mut t = block;
        let n = dir.len() as u32;
        t.extend_from_slice(&dir);
        t.extend_from_slice(&n.to_le_bytes());
        t.extend_from_slice(b"SEFT");
        t
    }

    #[test]
    fn trailers_after_eoi_are_classified_conservatively() {
        assert_eq!(classify_trailer(&[0; 300], None), Ok("padding after EOI"));
        assert_eq!(classify_trailer(&[0xff; 3], None), Ok("padding after EOI"));
        let sef = sef_trailer();
        assert_eq!(classify_trailer(&sef, None), Ok("Samsung SEF trailer after EOI"));
        assert_eq!(classify_trailer(&[vec![0; 16], sef.clone()].concat(), None), Ok("Samsung SEF trailer after EOI"));
        // Damaged directory, entry pointing outside the trailer, or unexplained leading data.
        let mut d = sef.clone(); let at = d.len() - 8; d[at] ^= 1;
        assert!(classify_trailer(&d, None).is_err());
        let mut d = sef.clone(); let dir = d.len() - 8 - 24; d[dir + 16] = 0xff;
        assert!(classify_trailer(&d, None).is_err());
        assert!(classify_trailer(&[b"junk".to_vec(), sef].concat(), None).is_err());
        // A video counts only when XMP declares a motion photo.
        let mp4 = b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom".to_vec();
        assert!(classify_trailer(&mp4, None).is_err());
        assert!(classify_trailer(&mp4, Some(b"<x/>")).is_err());
        assert_eq!(classify_trailer(&mp4, Some(br#"GCamera:MotionPhoto="1""#)), Ok("motion-photo video after EOI"));
        assert_eq!(classify_trailer(&mp4, Some(br#"GCamera:MicroVideo="1""#)), Ok("motion-photo video after EOI"));
        assert!(classify_trailer(b"PK\x03\x04 appended zip", Some(br#"GCamera:MotionPhoto="1""#)).is_err());
    }

    #[test]
    fn data_after_eoi_is_kept_at_the_end_byte_for_byte() {
        let src = encode(64, 48, 90, false);
        for t in [vec![0u8; 1000], sef_trailer()] {
            let with = [src.clone(), t.clone()].concat();
            assert!(check_exact_metadata(&with).unwrap().last().unwrap().ends_with("after EOI"));
            let o = optimize(&with).unwrap().bytes;
            assert!(o.ends_with(&t) && o.len() < with.len());
            let q = parse(&o).unwrap();
            assert_eq!(&o[q.trailer.0..q.trailer.1], &t[..]);
            assert_eq!(pixels(&with), pixels(&o));
            // The verifier compares the trailer too.
            let mut bad = o.clone(); let last = bad.len() - 1; bad[last] ^= 1;
            assert!(matches!(verify_coefficients(&with, &bad), Err(OptError::Verify(_))));
        }
    }

    #[test]
    fn symbol_stream_matches_the_coefficient_by_coefficient_definition() {
        fn reference(coef: &[i16; 64], pred: i32, out: &mut Vec<(bool, u8, u32, u32)>) {
            let diff = i32::from(coef[0]) - pred;
            let s = category(diff);
            out.push((true, s as u8, if diff < 0 { (diff - 1) as u32 } else { diff as u32 }, s));
            let mut run = 0u8;
            for &v in &coef[1..] {
                if v == 0 { run += 1; continue; }
                while run > 15 { out.push((false, 0xf0, 0, 0)); run -= 16; }
                let v = i32::from(v);
                let s = category(v);
                out.push((false, (run << 4) | s as u8, if v < 0 { (v - 1) as u32 } else { v as u32 }, s));
                run = 0;
            }
            if run > 0 { out.push((false, 0x00, 0, 0)); }
        }
        let mut z = 0x1234_5678_u32;
        for case in 0..5000 {
            let mut c = [0i16; 64];
            let density = case % 9;
            for v in c.iter_mut() { z ^= z << 13; z ^= z >> 17; z ^= z << 5; if z % 8 < density { *v = (z >> 8) as i16 % 1024; } }
            if case % 7 == 0 { c[63] = 0; }
            if case % 11 == 0 { c[63] = 5; }
            let (mut a, mut b) = (Vec::new(), Vec::new());
            symbols(&c, (case as i32 % 300) - 150, |d, s, v, n| a.push((d, s, v, n)));
            reference(&c, (case as i32 % 300) - 150, &mut b);
            assert_eq!(a, b, "case {case}");
        }
    }
    #[test]
    fn verifier_detects_coefficient_tampering() {
        let src = encode(48, 48, 85, false);
        let o = optimize(&src).unwrap().bytes;
        let p = parse(&o).unwrap();
        // Flip a bit early in the entropy data; either the scan fails to decode
        // or coefficients change -> both must be rejected.
        let mut t = o.clone();
        let at = p.scan.0 + 3;
        t[at] = if t[at] == 0x00 { 0x01 } else { t[at] ^ 0x10 };
        if t[at] == 0xff { t[at] = 0xfe; }
        assert!(verify_coefficients(&src, &t).is_err());
    }

    #[test]
    fn exif_and_comment_segments_are_copied_verbatim() {
        let src = encode(40, 40, 90, false);
        let mut with = src[..2].to_vec();
        let exif = b"Exif\0\0II*\0\x08\0\0\0\0\0\0\0\0\0";
        with.extend_from_slice(&[0xff, 0xe1]); with.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes()); with.extend_from_slice(exif);
        with.extend_from_slice(&[0xff, 0xfe, 0, 7, b'h', b'e', b'l', b'l', b'o']);
        with.extend_from_slice(&src[2..]);
        let p = parse(&with).unwrap();
        assert_eq!(check_exact_metadata(&with).unwrap(), ["EXIF", "COM", "JFIF"]);
        let o = optimize(&with).unwrap();
        let q = parse(&o.bytes).unwrap();
        let segs = |p: &Parsed, b: &[u8]| -> Vec<Vec<u8>> { p.segments.iter().filter(|s| s.marker != 0xc4).map(|s| b[s.start..s.end].to_vec()).collect() };
        assert_eq!(segs(&p, &with), segs(&q, &o.bytes));
    }
}
