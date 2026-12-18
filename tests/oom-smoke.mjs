// A real out-of-memory in the compiled engine: with WASM memory grown to
// within 16 MiB of the 4 GiB limit, converting a 1080p clip must fail with
// the abort trap, and the allocator must have recorded the failed request,
// which is how the worker confirms "out of memory" (web/worker.js). The clip
// needs about 64 MiB, so 16 MiB fails clearly mid-conversion (64 MiB of
// headroom was a coin toss that depended on allocator layout).
import assert from 'node:assert/strict';
import fs from 'node:fs';
const release=JSON.parse(fs.readFileSync(new URL('../dist/release.json',import.meta.url),'utf8'));
const pkg=new URL('../dist/'+release.path+'/pkg/',import.meta.url);
const engine=await import(new URL('medafold.js',pkg));
const wasm=await engine.default({module_or_path:fs.readFileSync(new URL('medafold_bg.wasm',pkg))});
assert.equal(engine.failed_allocation_bytes(),0);
wasm.memory.grow(65536-wasm.memory.buffer.byteLength/65536-256);
let trap=null;
try{engine.convert(fs.readFileSync(process.argv[2]),'clip.mov',{videoQp:25,videoPreset:'fast'});}catch(e){trap=e;}
assert.ok(trap instanceof WebAssembly.RuntimeError&&/unreachable/.test(trap.message),'expected the abort trap, got '+trap);
assert.ok(engine.failed_allocation_bytes()>0,'the failed allocation must be recorded');
console.log('Out-of-memory abort with a recorded failed allocation of',engine.failed_allocation_bytes(),'bytes');
