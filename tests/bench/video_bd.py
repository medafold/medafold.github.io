#!/usr/bin/env python3
"""Video encoder comparison: BD-rate and encode time of two Medafold builds.

Test-only tooling (needs ffmpeg and numpy); nothing here ships.

    python3 -I tests/bench/video_bd.py BASE_BIN NEW_BIN WORKDIR CLIP.mp4 [CLIP.mp4 ...]
            [--preset fast|balanced|quality] [--identical]

BASE_BIN and NEW_BIN are `video_bench` examples (`cargo build --release
--example video_bench`) from the two revisions. Each clip is converted at QP
18/22/26/30 on one preset (default Balanced; run once per preset); PSNR-Y and
SSIM-Y are measured against the source with ffmpeg. Prints per clip the Bjøntegaard rate difference (negative:
NEW needs fewer bits for the same PSNR or SSIM) and the encode-time ratio.
`--identical` instead asserts that both builds write the same bytes. A clip
whose quality is not finite (lossless) or whose two curves do not overlap
reports its BD-rate as unavailable rather than a misleading number.
"""
import json, math, os, re, subprocess, sys
import numpy as np

QPS = [18, 22, 26, 30]


def encode(binary, clip, out, preset, qp):
    r = subprocess.run([binary, clip, out, preset, str(qp)], capture_output=True, text=True, check=True)
    _, _, _, secs, size = r.stdout.strip().split(',')
    return float(secs), int(size)


def quality(out, clip):
    lavfi = '[0:v]split[a][b];[1:v]split[c][d];[a][c]psnr;[b][d]ssim'
    log = subprocess.run(['ffmpeg', '-v', 'info', '-i', out, '-i', clip, '-lavfi', lavfi, '-f', 'null', '-'],
                         capture_output=True, text=True, check=True).stderr
    psnr = re.search(r'PSNR y:([\d.]+|inf)', log)
    ssim = re.search(r'SSIM Y:([\d.]+)', log)
    if not psnr or not ssim:
        raise RuntimeError(f'ffmpeg printed no PSNR/SSIM for {out}')
    psnr, ssim = float(psnr.group(1)), float(ssim.group(1))
    # SSIM in dB, so both curves are log-like; SSIM 1 (identical) is infinite.
    return psnr, (-10 * math.log10(1 - ssim) if ssim < 1 else math.inf)


def bd_rate(r1, q1, r2, q2):
    """Average log-rate difference over the overlapping quality range (cubic fit).

    None when it is undefined: a non-finite or non-positive input, or curves
    whose quality ranges do not overlap (hi <= lo)."""
    if not all(np.isfinite(a).all() for a in (r1, q1, r2, q2)) or min(r1.min(), r2.min()) <= 0:
        return None
    p1, p2 = np.polyfit(q1, np.log(r1), 3), np.polyfit(q2, np.log(r2), 3)
    lo, hi = max(min(q1), min(q2)), min(max(q1), max(q2))
    if hi <= lo:
        return None
    i1, i2 = np.polyint(p1), np.polyint(p2)
    d = (np.polyval(i2, hi) - np.polyval(i2, lo) - np.polyval(i1, hi) + np.polyval(i1, lo)) / (hi - lo)
    return (np.exp(d) - 1) * 100


def main():
    args = sys.argv[1:]
    identical = '--identical' in args
    args = [a for a in args if a != '--identical']
    preset = 'balanced'
    if '--preset' in args:
        i = args.index('--preset')
        preset = args[i + 1] if i + 1 < len(args) else ''
        del args[i:i + 2]
    if preset not in ('fast', 'balanced', 'quality'):
        raise SystemExit('--preset must be fast, balanced or quality')
    if len(args) < 4:
        raise SystemExit(__doc__)
    base, new, work, clips = args[0], args[1], args[2], args[3:]
    os.makedirs(work, exist_ok=True)
    rows = []
    for clip in clips:
        name = os.path.splitext(os.path.basename(clip))[0]
        res = {}
        for tag, binary in (('base', base), ('new', new)):
            res[tag] = []
            for qp in QPS:
                out = os.path.join(work, f'{name}-{preset}-{tag}-{qp}.mp4')
                secs, size = encode(binary, clip, out, preset, qp)
                res[tag].append((qp, secs, size, *([] if identical else quality(out, clip))))
        if identical:
            for qp in QPS:
                a, b = (open(os.path.join(work, f'{name}-{preset}-{t}-{qp}.mp4'), 'rb').read() for t in ('base', 'new'))
                assert a == b, f'{clip} QP {qp}: outputs differ'
            print(f'{name} ({preset}): identical at QP {QPS}')
            continue
        col = lambda t, i: np.array([r[i] for r in res[t]], dtype=float)
        row = dict(clip=name, preset=preset,
                   bd_psnr=bd_rate(col('base', 2), col('base', 3), col('new', 2), col('new', 3)),
                   bd_ssim=bd_rate(col('base', 2), col('base', 4), col('new', 2), col('new', 4)),
                   time_ratio=col('new', 1).sum() / col('base', 1).sum(), runs=res)
        rows.append(row)
        bd = lambda v: 'n/a' if v is None else '%+6.2f %%' % v
        print('%-24s %-8s BD-rate PSNR-Y %8s  SSIM-Y %8s  time x%.2f'
              % (name, preset, bd(row['bd_psnr']), bd(row['bd_ssim']), row['time_ratio']))
    if rows:
        # inf (lossless quality) is not JSON: store it as null.
        clean = lambda v: None if isinstance(v, float) and not math.isfinite(v) else v
        for row in rows:
            row['runs'] = {t: [[clean(x) for x in r] for r in rs] for t, rs in row['runs'].items()}
        json.dump(rows, open(os.path.join(work, f'video_bd-{preset}.json'), 'w'), indent=1)


if __name__ == '__main__':
    main()
