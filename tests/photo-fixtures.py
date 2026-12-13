"""Independent verification of strict-Auto photo results on committed fixtures.

The production WASM in dist/ converts each fixture; this script then checks the
emitted bytes with its own standard-library PNG and JPEG decoders
(no Rust code involved): PNG samples and ancillary chunks must be identical;
JPEG DCT coefficients (baseline, extended or progressive source and output),
the frame header, quantization tables and APPn/COM segments must be
identical. Run after scripts/build.sh."""
import base64, json, pathlib, struct, subprocess, sys, zlib
root = pathlib.Path(__file__).resolve().parents[1]
fx = root / 'tests' / 'fixtures' / 'photo'
NODE = r"""
import fs from 'node:fs';
const root=process.argv[1],file=process.argv[2];
const release=JSON.parse(fs.readFileSync(root+'/dist/release.json','utf8'));
const pkg=root+'/dist/'+release.path+'/pkg/';
const {default:init,convert}=await import(pkg+'medafold.js');
await init({module_or_path:fs.readFileSync(pkg+'medafold_bg.wasm')});
const b=fs.readFileSync(file);
try{const r=convert(b,file.split('/').pop(),{});const info=r.info(),out=r.take_bytes();r.free();
 console.log(JSON.stringify({info,bytes:Buffer.from(out).toString('base64')}));}
catch(e){console.log(JSON.stringify({error:String(e)}));}
"""
def engine(path):
    out = subprocess.run(['node', '--input-type=module', '-e', NODE, str(root), str(path)], capture_output=True, text=True, check=True).stdout
    return json.loads(out)

# ---------- PNG ----------
def png_chunks(b):
    assert b[:8] == b'\x89PNG\r\n\x1a\n'
    o, out = 8, []
    while o < len(b):
        n, = struct.unpack('>I', b[o:o+4]); t = b[o+4:o+8]; d = b[o+8:o+8+n]
        assert struct.unpack('>I', b[o+8+n:o+12+n])[0] == zlib.crc32(t + d) & 0xffffffff, 'CRC'
        out.append((t, d)); o += 12 + n
    return out
def png_samples(b):
    ch = png_chunks(b); ihdr = ch[0][1]
    w, h, depth, ctype, _, _, inter = struct.unpack('>IIBBBBB', ihdr)
    assert inter == 0
    chans = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}[ctype]
    bpp = max(1, chans * depth // 8); stride = (w * chans * depth + 7) // 8
    f = zlib.decompress(b''.join(d for t, d in ch if t == b'IDAT'))
    assert len(f) == h * (stride + 1), 'filtered length'
    out = bytearray(h * stride)
    for y in range(h):
        t = f[y*(stride+1)]; row = f[y*(stride+1)+1:(y+1)*(stride+1)]
        for x in range(stride):
            a = out[y*stride+x-bpp] if x >= bpp else 0
            u = out[(y-1)*stride+x] if y else 0
            c = out[(y-1)*stride+x-bpp] if x >= bpp and y else 0
            if t == 0: p = 0
            elif t == 1: p = a
            elif t == 2: p = u
            elif t == 3: p = (a + u) >> 1
            elif t == 4:
                pp = a + u - c; pa, pb, pc = abs(pp - a), abs(pp - u), abs(pp - c)
                p = a if pa <= pb and pa <= pc else u if pb <= pc else c
            else: raise AssertionError('filter type')
            out[y*stride+x] = (row[x] + p) & 255
    meta = [(t, d) for t, d in ch if t != b'IDAT']
    return ihdr, bytes(out), meta

# ---------- JPEG (baseline, extended sequential, progressive) ----------
ZZ = [0,1,8,16,9,2,3,10,17,24,32,25,18,11,4,5,12,19,26,33,40,48,41,34,27,20,13,6,7,14,21,28,35,42,49,56,57,50,43,36,29,22,15,23,30,37,44,51,58,59,52,45,38,31,39,46,53,60,61,54,47,55,62,63]
class R:
    """MSB-first bit reader over entropy-coded data (0xFF00 unstuffing)."""
    def __init__(s, b, p): s.d, s.p, s.acc, s.n = b, p, 0, 0
    def bit(s):
        if s.n == 0:
            x = s.d[s.p]; s.p += 1
            if x == 0xff:
                if s.d[s.p] == 0: s.p += 1
                else: raise EOFError('marker inside entropy data')
            s.acc, s.n = x, 8
        s.n -= 1; return (s.acc >> s.n) & 1
    def get(s, k):
        v = 0
        for _ in range(k): v = (v << 1) | s.bit()
        return v
    def restart(s):
        s.n = 0
        assert s.d[s.p] == 0xff and 0xd0 <= s.d[s.p+1] <= 0xd7, 'RST'
        s.p += 2
def ext(v, s): return v - (1 << s) + 1 if s and v < (1 << (s - 1)) else v
def jpeg_coefficients(b):
    """Every in-image quantized coefficient (natural order) per component,
    the kept segments (DQT, APPn, COM) in order, and the SOF payload."""
    assert b[:2] == b'\xff\xd8'
    o, dht, keep, dri, sof, prog, comps, coef = 2, {}, [], 0, None, False, None, None
    while True:
        while b[o] == 0xff and b[o+1] == 0xff: o += 1
        assert b[o] == 0xff, 'marker expected'
        m = b[o+1]
        if m == 0xd9: break
        n, = struct.unpack('>H', b[o+2:o+4]); d = b[o+4:o+2+n]
        if m == 0xc4:
            p = 0
            while p < len(d):
                tc, counts = d[p], d[p+1:p+17]; tot = sum(counts); vals = d[p+17:p+17+tot]
                code, k, table = 0, 0, {}
                for ln in range(1, 17):
                    for _ in range(counts[ln-1]): table[(ln, code)] = vals[k]; k += 1; code += 1
                    code <<= 1
                dht[tc] = table; p += 17 + tot
        elif m in (0xc0, 0xc1, 0xc2):
            sof, prog = d, m == 0xc2
            _, h, w, nc = struct.unpack('>BHHB', d[:6])
            comps = [dict(id=d[6+3*i], h=d[7+3*i] >> 4, v=d[7+3*i] & 15) for i in range(nc)]
            hmax = max(c['h'] for c in comps); vmax = max(c['v'] for c in comps)
            mcux, mcuy = -(-w // (8 * hmax)), -(-h // (8 * vmax))
            for c in comps:
                c['bw'], c['bh'] = mcux * c['h'], mcuy * c['v']
                c['cw'] = -(-(-(-w * c['h'] // hmax)) // 8); c['ch'] = -(-(-(-h * c['v'] // vmax)) // 8)
            coef = [[[0] * 64 for _ in range(c['bw'] * c['bh'])] for c in comps]
        elif m in (0xc3, 0xc5, 0xc6, 0xc7, 0xc9, 0xca, 0xcb, 0xcd, 0xce, 0xcf):
            raise ValueError('unsupported JPEG process')
        elif m == 0xdd:
            dri, = struct.unpack('>H', d[:2])
        elif m == 0xda:
            o = scan(b, o + 2 + n, d, comps, coef, dht, dri, prog, mcux, mcuy); continue
        else:
            keep.append((m, d))
        o += 2 + n
    inside = [[tuple(coef[i][by * c['bw'] + bx]) for by in range(c['ch']) for bx in range(c['cw'])] for i, c in enumerate(comps)]
    return inside, keep, sof
def scan(b, start, d, comps, coef, dht, dri, prog, mcux, mcuy):
    ns = d[0]
    sc = []
    for i in range(ns):
        ci = next(j for j, c in enumerate(comps) if c['id'] == d[1+2*i])
        sc.append((ci, d[2+2*i] >> 4, d[2+2*i] & 15))
    ss, se, ah, al = d[1+2*ns], d[2+2*ns], d[3+2*ns] >> 4, d[3+2*ns] & 15
    r = R(b, start)
    def huff(t):
        code, ln = 0, 0
        while True:
            code = (code << 1) | r.bit(); ln += 1
            if (ln, code) in t: return t[(ln, code)]
            assert ln < 16, 'bad code'
    if ns == 1:
        ci, td, ta = sc[0]; c = comps[ci]
        mcus = [[(ci, td, ta, by * c['bw'] + bx)] for by in range(c['ch']) for bx in range(c['cw'])]
    else:
        mcus = [[(ci, td, ta, (my * comps[ci]['v'] + y) * comps[ci]['bw'] + mx * comps[ci]['h'] + x)
                 for ci, td, ta in sc for y in range(comps[ci]['v']) for x in range(comps[ci]['h'])]
                for my in range(mcuy) for mx in range(mcux)]
    pred = [0] * len(comps); eobrun = 0
    for mi, units in enumerate(mcus):
        if dri and mi and mi % dri == 0:
            r.restart(); pred = [0] * len(comps); eobrun = 0
        for ci, td, ta, bi in units:
            blk = coef[ci][bi]
            if not prog:
                s = huff(dht[td]); pred[ci] += ext(r.get(s), s); blk[0] = pred[ci]; k = 1
                while k < 64:
                    rs = huff(dht[16 | ta]); run, s = rs >> 4, rs & 15
                    if s == 0:
                        if run == 15: k += 16; continue
                        break
                    k += run; blk[ZZ[k]] = ext(r.get(s), s); k += 1
            elif ss == 0:
                if ah == 0:
                    s = huff(dht[td]); pred[ci] += ext(r.get(s), s); blk[0] = pred[ci] << al
                elif r.bit():
                    blk[0] |= 1 << al
            elif ah == 0:
                if eobrun: eobrun -= 1; continue
                k = ss
                while k <= se:
                    rs = huff(dht[16 | ta]); run, s = rs >> 4, rs & 15
                    if s == 0:
                        if run < 15: eobrun = (1 << run) + r.get(run) - 1; break
                        k += 16; continue
                    k += run; blk[ZZ[k]] = ext(r.get(s), s) * (1 << al); k += 1
            else:
                p1, m1 = 1 << al, -1 << al
                def refine(z):
                    if r.bit() and blk[z] & p1 == 0: blk[z] += p1 if blk[z] >= 0 else m1
                k = ss
                if eobrun == 0:
                    while k <= se:
                        rs = huff(dht[16 | ta]); run, s = rs >> 4, rs & 15; val = 0
                        if s:
                            val = p1 if r.bit() else m1
                        elif run != 15:
                            eobrun = (1 << run) + (r.get(run) if run else 0); break
                        while k <= se:
                            z = ZZ[k]
                            if blk[z]: refine(z)
                            else:
                                run -= 1
                                if run < 0: break
                            k += 1
                        if val: blk[ZZ[k]] = val
                        k += 1
                if eobrun:
                    while k <= se:
                        if blk[ZZ[k]]: refine(ZZ[k])
                        k += 1
                    eobrun -= 1
    return r.p

failures = []
def check(name, cond, msg):
    print(('ok   ' if cond else 'FAIL ') + name + ': ' + msg)
    if not cond: failures.append(name)
def verify(name, src, res):
    info = res['info']; out = base64.b64decode(res['bytes']); a = info.get('photoAudit', {})
    if info['skipped']:
        check(name, len(out) == 0 and a.get('decision') == 'retained_original', f"original retained ({a.get('reasonCode')}), no bytes")
        return 'retained'
    check(name, len(out) < len(src), f'{len(src)} -> {len(out)} bytes')
    if src[:4] == b'\x89PNG':
        i1, s1, m1 = png_samples(src); i2, s2, m2 = png_samples(out)
        check(name, i1 == i2 and s1 == s2, 'IHDR and decoded samples identical (independent PNG decoder)')
        check(name, m1 == m2, 'all non-IDAT chunks identical and in order')
        check(name, a.get('qualityKind') == 'exact_samples', a.get('qualityKind'))
    else:
        c1, g1, f1 = jpeg_coefficients(src); c2, g2, f2 = jpeg_coefficients(out)
        check(name, c1 == c2, f'{sum(map(len, c1))} DCT blocks identical (independent JPEG decoder)')
        # The scan layout (baseline/progressive), Huffman tables and restart
        # markers may change; the frame header and every other segment may not.
        check(name, f1 == f2 and g1 == g2, 'frame header and DQT/APPn/COM segments identical and in order')
        check(name, a.get('qualityKind') == 'exact_coefficients', a.get('qualityKind'))
    return 'encoded'

expect = {'rgb8-fast.png': 'encoded', 'rgba16.png': 'encoded', 'palette-trns.png': None,
          'std-420.jpg': 'encoded', 'std-444-restart.jpg': 'encoded', 'gray.jpg': 'encoded',
          'optimized.jpg': None, 'progressive.jpg': 'encoded', 'truncated.jpg': 'error'}
for name, want in expect.items():
    src = (fx / name).read_bytes(); res = engine(fx / name)
    if 'error' in res:
        check(name, want == 'error', 'error: ' + res['error'][:100]); continue
    got = verify(name, src, res)
    check(name, want in (None, got), f'expected {want}, got {got}')
# Self-test: the independent decoders must notice a changed sample/coefficient.
src = bytearray((fx / 'std-420.jpg').read_bytes()); c0, _, _ = jpeg_coefficients(bytes(src))
src[len(src) // 2] ^= 0x10
try: changed = jpeg_coefficients(bytes(src))[0] != c0
except Exception: changed = True
check('jpeg-decoder-self-test', changed, 'altered entropy byte is detected')
p = (fx / 'rgb8-fast.png').read_bytes(); _, s0, _ = png_samples(p)
ch = png_chunks(p); raw = bytearray(zlib.decompress(b''.join(d for t, d in ch if t == b'IDAT'))); raw[100] ^= 1
alt = p[:8] + b''.join(struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d) & 0xffffffff) for t, d in [(t, zlib.compress(bytes(raw)) if t == b'IDAT' else d) for t, d in ch])
check('png-decoder-self-test', png_samples(alt)[1] != s0, 'altered sample is detected')
print(f'{len(failures)} failure(s)')
sys.exit(1 if failures else 0)
