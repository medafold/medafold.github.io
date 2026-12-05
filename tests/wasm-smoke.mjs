import assert from 'node:assert/strict';
import fs from 'node:fs';
import init,{convert,convert_with_progress,convert_with_reference,preview_photo} from '../dist/pkg/medafold.js';
await init({module_or_path:fs.readFileSync(new URL('../dist/pkg/medafold_bg.wasm',import.meta.url))});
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
console.log('WASM smoke: PNG-to-JPEG and corrupt-input rejection passed');

await import("./timeout-unit.mjs");
