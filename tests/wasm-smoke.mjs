import assert from 'node:assert/strict';
import fs from 'node:fs';
const release=JSON.parse(fs.readFileSync(new URL('../dist/release.json',import.meta.url),'utf8'));
const pkg=new URL('../dist/'+release.path+'/pkg/',import.meta.url);
const {default:init,convert,convert_with_progress,convert_with_reference,preview_photo,engine_revision}=await import(new URL('medafold.js',pkg));
await init({module_or_path:fs.readFileSync(new URL('medafold_bg.wasm',pkg))});
assert.equal(engine_revision(),release.id,'Published engine must match the release manifest');
// 4x4 RGB PPM isn't supported. Generate uncompressed PNG from standard bytes.
import zlib from 'node:zlib';
const crc32=b=>{let c=0xffffffff;for(const x of b){c^=x;for(let i=0;i<8;i++)c=(c>>>1)^((c&1)?0xedb88320:0);}return(c^0xffffffff)>>>0;};
function chunk(tag,data){const type=Buffer.from(tag);const len=Buffer.alloc(4),crc=Buffer.alloc(4);len.writeUInt32BE(data.length);crc.writeUInt32BE(crc32(Buffer.concat([type,data])));return Buffer.concat([len,type,data,crc]);}
const ihdr=Buffer.alloc(13);ihdr.writeUInt32BE(32,0);ihdr.writeUInt32BE(32,4);ihdr[8]=8;ihdr[9]=2;
const pixels=Buffer.alloc(32*(32*3+1));for(let y=0;y<32;y++)for(let x=0;x<32;x++){const k=y*97+1+x*3;pixels[k]=x*7;pixels[k+1]=y*7;pixels[k+2]=80;}
const png=Buffer.concat([Buffer.from([137,80,78,71,13,10,26,10]),chunk('IHDR',ihdr),chunk('IDAT',zlib.deflateSync(pixels)),chunk('IEND',Buffer.alloc(0))]);
const reference=preview_photo(png,'test.png',{});
assert.deepEqual(Array.from(reference.slice(0,8)),[137,80,78,71,13,10,26,10]);
const result=convert(png,'test.png',{photoFormat:'jpg',skipLarger:false,minPsnr:0});
const info=result.info(),bytes=result.take_bytes();result.free();
assert.ok(info.metadata);assert.equal(typeof info.metadata.exif,'string');
assert.equal(info.width,32);assert.equal(info.height,32);assert.equal(info.extension,'jpg');assert.equal(bytes[0],255);assert.equal(bytes[1],216);
const stages=[];
globalThis.medafoldReportProgress=stage=>stages.push(stage);
const progressed=convert_with_progress(png,'test.png',{photoFormat:'jpg',skipLarger:false,minPsnr:0});
assert.deepEqual(progressed.take_bytes(),bytes,'Progress bridge must not change encoded bytes');progressed.free();
let observedReference;
globalThis.medafoldReportReference=data=>{observedReference=Uint8Array.from(data);};
const observed=convert_with_reference(png,'test.png',{photoFormat:'jpg',skipLarger:true,minPsnr:0});
assert.equal(observed.info().skipped,false,'Legacy skip-larger must not prevent output');
assert.deepEqual(observed.take_bytes(),bytes,'Source reference must not change output');
observed.free();
assert.deepEqual(observedReference,reference,'Reference must use identical decoded pixels and metadata');
delete globalThis.medafoldReportReference;
delete globalThis.medafoldReportProgress;
assert.ok(stages.includes('Decoding source image'));
assert.ok(stages.some(x=>x.startsWith('Encoding JPG')));
assert.ok(stages.some(x=>x.startsWith('Comparing pixels')));
assert.ok(stages.includes('Verifying embedded metadata'));
assert.throws(()=>convert(new Uint8Array([1,2,3]),'bad.jpg',{}));
// ISO 21496-1 regression: the primary APP2 is a version identifier, NOT
// an HDR declaration. A secondary JPEG carries the binary headroom values.
const iso=Buffer.from('urn:iso:std:iso:ts:21496:-1\0','ascii');
function app2(payload){
 const n=Buffer.alloc(2);n.writeUInt16BE(payload.length+2);
 return Buffer.concat([Buffer.from([255,226]),n,payload]);
}
const primary=Buffer.concat([bytes.slice(0,2),app2(Buffer.concat([iso,Buffer.alloc(4)])),bytes.slice(2)]);
const config={photoFormat:'jpg',minPsnr:0};
const normal=convert(bytes,'ordinary.jpg',config);
const baselineBytes=normal.take_bytes();normal.free();
const baselineRef=preview_photo(bytes,'ordinary.jpg',config);
const markerOnly=convert(primary,'iso-version-only.jpg',config);
assert.deepEqual(markerOnly.take_bytes(),baselineBytes,'Version-only marker must not alter primary pixels or block conversion');
markerOnly.free();
assert.deepEqual(preview_photo(primary,'iso-version-only.jpg',config),baselineRef);
for(const common of [false,true]){
 const header=Buffer.from([0,0,0,0,0x40|(common?8:0)]);
 const words=common?[1,0,3,0,3,1,0,0]:[0,1,3,1,0,1,3,1,1,1,0,1,0,1];
 const fractions=Buffer.alloc(words.length*4);words.forEach((v,i)=>fractions.writeUInt32BE(v,i*4));
 const aux=Buffer.concat([bytes.slice(0,2),app2(Buffer.concat([iso,header,fractions])),bytes.slice(2)]);
 // Also exercise an indexed MPF layout: a false SOI in padding deliberately
 // prevents sequential discovery, so the real secondary must come from MPF.
 const index=Buffer.alloc(58);
 index.write('MM',0);index.writeUInt16BE(42,2);index.writeUInt32BE(8,4);
 index.writeUInt16BE(1,8);index.writeUInt16BE(0xb002,10);index.writeUInt16BE(7,12);
 index.writeUInt32BE(32,14);index.writeUInt32BE(26,18);
 const padding=Buffer.from([255,216,1,2,3,4]);
 const mpfPrimaryLength=primary.length+66;
 index.writeUInt32BE(mpfPrimaryLength,30);
 index.writeUInt32BE(aux.length,46);
 index.writeUInt32BE(mpfPrimaryLength+padding.length-10,50);
 const indexed=Buffer.concat([primary.slice(0,2),app2(Buffer.concat([Buffer.from('MPF\0'),index])),primary.slice(2),padding,aux]);
 for(const fixture of [Buffer.concat([primary,Buffer.alloc(4),aux]),indexed]){
 const r=convert(fixture,'iso-sdr-base.jpg',config);
 assert.ok(r.info().notes.some(x=>x.includes('SDR base confirmed')), 'Read direction from auxiliary JPEG, not primary marker');
 assert.deepEqual(r.take_bytes(),baselineBytes,'Confirmed SDR base must produce same pixels and encoded result');
 r.free();
 assert.deepEqual(preview_photo(fixture,'iso-sdr-base.jpg',config),baselineRef);
 }
}

// Independent PNG reader for 8-bit-aligned, non-interlaced images: returns unfiltered samples.
function pngSamples(buf){let o=8,ihdr,idat=[];while(o<buf.length){const n=buf.readUInt32BE(o),t=buf.toString('latin1',o+4,o+8),d=buf.subarray(o+8,o+8+n);if(t==='IHDR')ihdr=d;if(t==='IDAT')idat.push(d);o+=12+n;}
 const w=ihdr.readUInt32BE(0),h=ihdr.readUInt32BE(4),ch={0:1,2:3,4:2,6:4}[ihdr[9]],bpp=ch*ihdr[8]/8,stride=w*bpp,f=zlib.inflateSync(Buffer.concat(idat)),out=Buffer.alloc(h*stride);
 for(let y=0;y<h;y++){const t=f[y*(stride+1)];for(let x=0;x<stride;x++){const r=f[y*(stride+1)+1+x],a=x>=bpp?out[y*stride+x-bpp]:0,u=y?out[(y-1)*stride+x]:0,c=x>=bpp&&y?out[(y-1)*stride+x-bpp]:0;
  const p=a+u-c,pa=Math.abs(p-a),pb=Math.abs(p-u),pc=Math.abs(p-c),pr=pa<=pb&&pa<=pc?a:pb<=pc?u:c;out[y*stride+x]=(r+[0,a,u,(a+u)>>1,pr][t])&255;}}
 return {ihdr,data:out};}
// Quality-first Auto: original size is strictly lossless and format-preserving.
const auto={photoFormat:'auto',photoMaxEdge:0,jpegQuality:94,minPsnr:38};
const pngAuto=convert(png,'exact.png',auto);const pa=pngAuto.info(),pb=pngAuto.take_bytes();pngAuto.free();
if(pa.skipped){assert.equal(pb.length,0,'Retained original must not produce bytes');assert.equal(pa.photoAudit.decision,'retained_original');}
else{assert.equal(pa.extension,'png');assert.ok(pb.length<png.length,'Auto PNG output must be smaller');assert.equal(pa.photoAudit.qualityKind,'exact_samples');
 assert.deepEqual(preview_photo(pb,'x.png',{}),preview_photo(png,'x.png',{}),'Exact PNG must decode to identical pixels');}
// Auto must ignore the JPEG quality and PSNR controls at original size.
for(const q of [1,60,100])for(const m of [0,50]){const r=convert(png,'exact.png',{...auto,jpegQuality:q,minPsnr:m});assert.deepEqual(r.take_bytes(),pb);r.free();}
const jpgAuto=convert(bytes,'exact.jpg',auto);const ja=jpgAuto.info(),jb=jpgAuto.take_bytes();jpgAuto.free();
assert.ok(ja.photoAudit);
if(!ja.skipped){assert.equal(ja.extension,'jpg');assert.ok(jb.length<bytes.length);assert.equal(ja.photoAudit.qualityKind,'exact_coefficients');
 assert.deepEqual(preview_photo(jb,'x.jpg',{}),preview_photo(bytes,'x.jpg',{}),'Exact JPEG must decode identically');
 // A second pass has nothing left to gain: the original is retained.
 const again=convert(jb,'again.jpg',auto);assert.equal(again.info().skipped,true);assert.equal(again.take_bytes().length,0);
 assert.match(again.info().notes[0],/^Original retained:/);again.free();}
assert.throws(()=>convert(bytes.slice(0,bytes.length>>1),'truncated.jpg',auto),'Truncated JPEG must be an error, not a retained original');
assert.throws(()=>convert(png.slice(0,png.length-20),'truncated.png',auto));
// 16-bit RGBA PNG stays exact (never reduced to 8-bit in Auto).
{const h=Buffer.alloc(13);h.writeUInt32BE(16,0);h.writeUInt32BE(16,4);h[8]=16;h[9]=6;
 const raw=Buffer.alloc(16*(16*8+1));for(let y=0;y<16;y++)for(let x=0;x<16;x++){const k=y*(16*8+1)+1+x*8;raw.writeUInt16BE(x*4097,k);raw.writeUInt16BE(y*4097,k+2);raw.writeUInt16BE(1234,k+4);raw.writeUInt16BE(65535-x*100,k+6);}
 const p16=Buffer.concat([Buffer.from([137,80,78,71,13,10,26,10]),chunk('IHDR',h),chunk('IDAT',zlib.deflateSync(raw,{level:1})),chunk('IEND',Buffer.alloc(0))]);
 const r=convert(p16,'deep.png',auto);const i=r.info(),b=r.take_bytes();r.free();
 if(!i.skipped){assert.equal(i.photoAudit.qualityKind,'exact_samples');assert.equal(i.photoAudit.nativeBitDepth,16);
  const {ihdr:oh,data}=pngSamples(Buffer.from(b));assert.equal(oh[8],16);assert.equal(oh[9],6);
  assert.deepEqual(data,pngSamples(p16).data,'16-bit samples must be identical');}}
console.log('WASM smoke: strict Auto exact PNG/JPEG, retention, truncation and 16-bit/alpha passed');
console.log('WASM smoke: PNG/JPEG, ISO gain-map regression, corrupt-input rejection passed');

await import("./timeout-unit.mjs");
