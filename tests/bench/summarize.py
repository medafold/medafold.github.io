import json,sys,statistics as st,collections
rows=[json.loads(l) for l in open(sys.argv[1])]
def p95(v): v=sorted(v); return v[min(len(v)-1,int(round(0.95*(len(v)-1))))]
viol=[r for r in rows if r.get('decision')=='encoded' and r['effective_retained_bytes']>=r['source_bytes']]
badexact=[r['id'] for r in rows if (r.get('exact_native_samples') or r.get('exact_coefficients')) and r.get('independent_decode_ok') is not True]
badout=[r['id'] for r in rows if r.get('decision')=='encoded' and r.get('independent_decode_ok') is not True]
print('rows',len(rows),'| auto outputs >= source:',len(viol),'| exact rows failing independent decode:',badexact,'| encoded rows failing decode:',badout)
print('errors:',[(r['id'],r['settings'],r.get('notes','')[:80]) for r in rows if r.get('decision') in ('error','crashed')])
for prof in dict.fromkeys(r['settings'] for r in rows):
  print(f'\n### {prof}\n| Category | N | Input bytes | Effective bytes | Savings % | Encoded (exact / guarded / lossless-prepared) | Retained (reasons) | Errors | Median / p95 ms | Peak RSS max MiB |\n|---|---:|---:|---:|---:|---|---|---|---|---:|')
  by=collections.defaultdict(list)
  for r in rows:
    if r['settings']==prof: by[r['category']].append(r)
  tot=[0,0,0]
  for c,rs in sorted(by.items()):
    ok=[r for r in rs if r.get('decision') in ('encoded','retained_original')]
    i=sum(r['source_bytes'] for r in ok); o=sum(r['effective_retained_bytes'] for r in ok)
    tot[0]+=i; tot[1]+=o; tot[2]+=len(rs)
    enc=[r for r in rs if r.get('decision')=='encoded']
    ex=sum(1 for r in enc if r.get('exact_native_samples') or r.get('exact_coefficients'))
    gl=sum(1 for r in enc if r.get('actual_jpeg_quality') is not None)
    lp=len(enc)-ex-gl
    ret=collections.Counter(r.get('reason_code') for r in rs if r.get('decision')=='retained_original')
    err=sum(1 for r in rs if r.get('decision') in ('error','crashed'))
    t=[r['elapsed_ms'] for r in rs]; m=max((r.get('peak_memory_bytes') or 0) for r in rs)/2**20
    print(f"| {c} | {len(rs)} | {i:,} | {o:,} | {100*(1-o/i) if i else 0:.2f} | {len(enc)} ({ex}/{gl}/{lp}) | {sum(ret.values())} {dict(ret) if ret else ''} | {err} | {st.median(t):.0f} / {p95(t):.0f} | {m:.0f} |")
  print(f"| **All** | {tot[2]} | {tot[0]:,} | {tot[1]:,} | {100*(1-tot[1]/tot[0]):.2f} | | | | | |")
  sav=[100*(1-r['effective_retained_bytes']/r['source_bytes']) for r in rows if r['settings']==prof and r.get('decision') in ('encoded','retained_original')]
  print(f'median per-file savings {st.median(sav):.2f}% (n={len(sav)})')
lossy=[r for r in rows if r.get('actual_jpeg_quality') is not None]
if lossy:
  print('\nGuarded JPEG accepted:',len(lossy),'min SSIM',min(r['ssim_mean'] for r in lossy),'min worst-tile SSIM',min(r['worst_tile_ssim'] for r in lossy),'max p99',max(r['p99_rgb_error'] for r in lossy),'max err',max(r['max_rgb_error'] for r in lossy),'min PSNR',min(r['psnr_db'] for r in lossy if r['psnr_db']),'qualities',collections.Counter(r['actual_jpeg_quality'] for r in lossy))
