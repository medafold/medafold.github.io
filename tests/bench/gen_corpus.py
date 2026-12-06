"""Build the reproducible benchmark corpus (test-only; needs Pillow).
usage: python3 -I gen_corpus.py WORK_DIR SKIMAGE_DATA_DIR GO_DIR
Sources: scikit-image 0.26 skimage/data (BSD-3 / public-domain images), Go 1.25
src/image/testdata and src/image/png/testdata/pngsuite (BSD-3), both copied
into GO_DIR. Writes
WORK_DIR/corpus/manifest.csv (id,category,path) and licenses.csv."""
import sys, os, io
from PIL import Image
S=sys.argv[1]; sk=sys.argv[2]; go=sys.argv[3]; g=S+'/corpus/gen'; os.makedirs(g, exist_ok=True)
rows=[]
def add(i,cat,p,src): rows.append((i,cat,p,src))
lic={'skimage':'scikit-image 0.26 data (BSD-3 / public-domain sources per skimage/data/README)','go':'Go 1.25 image testdata (BSD-3)','gen':'derived by tests/bench/gen_corpus.py (Pillow) from listed skimage image'}
for f in sorted(os.listdir(sk)):
    cat='skimage-jpeg' if f.endswith('.jpg') else 'skimage-png'
    add('sk-'+f,cat,f'{sk}/{f}','skimage')
for f in ['video-001.jpeg','video-001.221212.jpeg','video-001.q50.420.jpeg','video-001.q50.444.jpeg','video-001.restart2.jpeg','video-001.rgb.jpeg','video-005.gray.jpeg','video-001.progressive.jpeg','video-001.cmyk.jpeg','video-001.png','video-005.gray.png','basn0g16.png','basn2c16.png','basn4a16.png','basn6a08.png','basn6a16.png','basn3p08.png','basn3p04-31i.png','basi0g08.png']:
    if os.path.exists(f'{go}/{f}'): add('go-'+f,'go-testdata',f'{go}/{f}','go')
big=Image.open(f'{sk}/astronaut.png').convert('RGB')
for base in ['astronaut','coffee','chelsea','motorcycle_left']:
    im=Image.open(f'{sk}/{base}.png').convert('RGB')
    for q in (60,75,85,95):
        p=f'{g}/{base}-q{q}-std.jpg'; im.save(p,quality=q,optimize=False,subsampling=2); add(os.path.basename(p),'jpeg-standard-tables',p,'gen')
    p=f'{g}/{base}-q85-opt.jpg'; im.save(p,quality=85,optimize=True); add(os.path.basename(p),'jpeg-already-optimized',p,'gen')
    p=f'{g}/{base}-q85-prog.jpg'; im.save(p,quality=85,progressive=True); add(os.path.basename(p),'jpeg-progressive',p,'gen')
    p=f'{g}/{base}-fast.png'; im.save(p,compress_level=1); add(os.path.basename(p),'png-photo-fast-deflate',p,'gen')
    p=f'{g}/{base}-max.png'; im.save(p,compress_level=9,optimize=True); add(os.path.basename(p),'png-photo-max-deflate',p,'gen')
# 16 MP stress case (tile astronaut 8x8 = 4096x4096)
st=Image.new('RGB',(4096,4096))
for y in range(8):
    for x in range(8): st.paste(big,(x*512,y*512))
p=f'{g}/stress-16mp-q92.jpg'; st.save(p,quality=92); add('stress-16mp-q92.jpg','stress-16mp',p,'gen')
p=f'{g}/stress-16mp.png'; st.save(p,compress_level=6); add('stress-16mp.png','stress-16mp',p,'gen')
# RGBA with hidden colors, 16-bit gray, text-like
rgba=Image.open(f'{sk}/coffee.png').convert('RGBA'); a=rgba.split()[3].point(lambda v:0); 
px=rgba.load(); w,h=rgba.size
for yy in range(h):
    for xx in range(w):
        r,gg,b,_=px[xx,yy]; px[xx,yy]=(r,gg,b,255 if (xx//40+yy//40)%2 else (xx*255//w))
p=f'{g}/coffee-rgba.png'; rgba.save(p,compress_level=6); add('coffee-rgba.png','png-rgba',p,'gen')
cam=Image.open(f'{sk}/camera.png').convert('I;16'); cam=cam.point(lambda v:v*257)
p=f'{g}/camera-16bit.png'; cam.save(p); add('camera-16bit.png','png-16bit-gray',p,'gen')
txt=Image.open(f'{sk}/text.png').convert('RGB'); p=f'{g}/text-q90.jpg'; txt.save(p,quality=90,optimize=False); add('text-q90.jpg','jpeg-text-drawing',p,'gen')
ex=Image.open(f'{sk}/chelsea.png').convert('RGB'); exif=Image.Exif(); exif[0x0112]=6; exif[0x010f]='Synthetic'
p=f'{g}/chelsea-exif-orient6.jpg'; ex.save(p,quality=90,exif=exif.tobytes()); add('chelsea-exif-orient6.jpg','jpeg-exif-orientation',p,'gen')
with open(S+'/corpus/manifest.csv','w') as m:
    m.write('id,category,path\n')
    for r in rows: m.write(f'{r[0]},{r[1]},{r[2]}\n')
with open(S+'/corpus/licenses.csv','w') as m:
    for r in rows: m.write(f'{r[0]},{lic[r[3]]}\n')
print(len(rows))
