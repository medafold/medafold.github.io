import assert from 'node:assert/strict';
import fs from 'node:fs';
const release=JSON.parse(fs.readFileSync(new URL('../dist/release.json',import.meta.url),'utf8'));
const pkg=new URL('../dist/'+release.path+'/pkg/',import.meta.url);
const {default:init,convert,engine_revision}=await import(new URL('medafold.js',pkg));
await init({module_or_path:fs.readFileSync(new URL('medafold_bg.wasm',pkg))});
assert.equal(engine_revision(),release.id);
const input=fs.readFileSync(process.argv[2]);
const name='fixture.'+(process.argv[2].split('.').pop().toLowerCase());
const result=convert(input,name,{skipLarger:false,videoQp:25,videoPreset:'fast',preserveMetadata:true});
const info=result.info(),bytes=result.take_bytes();result.free();
assert.equal(info.extension,'mp4');assert.ok(bytes.length>100);
fs.writeFileSync(process.argv[3],bytes);
console.log(info);
// The SIMD128 engine (what browsers with WebAssembly SIMD run) must write the
// same bytes as the scalar engine, on the default preset whose motion search
// uses every SIMD kernel. A query string gives a second module instance.
const simd=await import(new URL('medafold.js?simd',pkg));
await simd.default({module_or_path:fs.readFileSync(new URL('medafold_simd_bg.wasm',pkg))});
assert.equal(simd.engine_revision(),release.id);
const both=[convert,simd.convert].map(run=>{const r=run(input,name,{skipLarger:false,videoPreset:'balanced',preserveMetadata:true});const b=r.take_bytes();r.free();return Buffer.from(b);});
assert.ok(both[0].equals(both[1]),'SIMD128 and scalar engines wrote different video bytes');
// Optional third path: keep the SIMD128 Balanced output so FFmpeg can decode it
// independently (scripts/verify-media.sh).
if(process.argv[4])fs.writeFileSync(process.argv[4],both[1]);
