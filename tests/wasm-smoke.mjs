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
console.log('WASM smoke: PNG/JPEG, ISO gain-map regression, corrupt-input rejection passed');

await import("./timeout-unit.mjs");
