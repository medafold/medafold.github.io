// Rust/WASM performs media algorithms; this worker transports bytes and real progress stages.
import * as engine from './pkg/medafold.js';
const ENGINE_BUILD='9d64f458b52e143816409cad1883b780';
const {convert_with_progress,convert_with_reference,preview_photo,media_kind,classify_head_bytes}=engine;
let wasm=null;
const ready=(async()=>{
 if(!self.crypto?.subtle)throw Error('Secure context required: open Medafold over HTTPS or localhost.');
 // The SIMD128 engine is the same code and gives the same bytes, about twice as
 // fast on video; browsers without WebAssembly SIMD get the scalar engine.
 const simd=WebAssembly.validate(new Uint8Array([0,97,115,109,1,0,0,0,1,5,1,96,0,1,123,3,2,1,0,10,10,1,8,0,65,0,253,15,253,98,11]));
 wasm=await engine.default({module_or_path:new URL(simd?'./pkg/medafold_simd_bg.wasm':'./pkg/medafold_bg.wasm',import.meta.url)});
 if(typeof engine.engine_revision!=='function'||engine.engine_revision()!==ENGINE_BUILD)
  throw Error('WASM engine release mismatch. Open Medafold online and reload.');
 return {revision:ENGINE_BUILD,engine:simd?'SIMD128':'scalar'};
})();
ready.then(({revision,engine})=>postMessage({type:'ready',revision,engine})).catch(e=>postMessage({type:'fatal',error:String(e)}));
const sha256=async bytes=>Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256',bytes)),x=>x.toString(16).padStart(2,'0')).join('');
// Failures arrive as different kinds of error; each keeps its original text.
// - A Rust panic: the panic hook reported its message just before the trap.
// - A failed allocation: the engine's allocator recorded its size (WASM
//   memory could not grow) and no allocation succeeded since, so out of
//   memory is confirmed (read after the trap from the still-readable instance).
// - An `unreachable` trap with neither report: possibly memory, possibly a
//   fault; other traps (division by zero, bad access) are engine faults.
// - A JS allocation failure (RangeError) while reading or hashing the file.
let panicMessage=null;
globalThis.medafoldReportPanic=message=>{panicMessage=String(message);};
const failedAllocation=()=>{try{return Number(engine.failed_allocation_bytes?.())||0;}catch{return 0;}};
const mib=n=>Math.max(1,Math.round(n/1048576))+' MiB';
const engineMemory=()=>{const n=wasm?.memory?.buffer?.byteLength;return n?mib(n)+' of engine memory in use':'';};
const explain=(e,stage)=>{
 const text=String(e?.message||e),during=' while '+stage.toLowerCase();
 if(panicMessage)return 'Engine error'+during+': '+panicMessage+' ('+text+'). Original kept.';
 // A failed allocation ends in an abort, which is an `unreachable` trap.
 const abort=e instanceof WebAssembly.RuntimeError&&/unreachable/i.test(text),failed=abort?failedAllocation():0;
 if(failed>0)
  return 'The engine ran out of memory'+during+': '+mib(failed)+' more could not be allocated'+(engineMemory()?' with '+engineMemory():'')+' ('+text+'). Original kept. Try the Small profile (smaller output), a shorter clip, or a desktop browser.';
 if(e instanceof RangeError&&/out of memory|allocation failed|could not allocate/i.test(text))
  return 'The browser ran out of memory'+during+' ('+text+'). Original kept. Try a shorter clip or a desktop browser.';
 if(abort)
  return 'The engine stopped unexpectedly'+during+' ('+text+(engineMemory()?'; '+engineMemory():'')+'). Original kept. This is possibly a memory limit: try the Small profile, a shorter clip, or a desktop browser.';
 if(e instanceof WebAssembly.RuntimeError)return 'Engine fault'+during+' ('+text+'). Original kept.';
 if(e?.name==='NotReadableError'||e?.name==='NotFoundError')
  return 'The browser could not read the file'+during+' ('+(e.name+': '+text)+'). Add it again and retry.';
 return text;
};
self.onmessage=async ({data:m})=>{
 if(!['preview','convert','source','kind'].includes(m.type))return;
 let result,stage='Starting';panicMessage=null;
 const progress=s=>{stage=String(s);postMessage({type:'progress',id:m.id,stage});};
 try{
  await ready;
  // Content classification by the engine itself: only the file head is read.
  if(m.type==='kind'){
   const head=new Uint8Array(await m.file.slice(0,classify_head_bytes()).arrayBuffer());
   postMessage({type:'result',id:m.id,kind:media_kind(head,m.file.size,m.file.name)});return;
  }
  progress('Reading source file');
  const bytes=new Uint8Array(await m.file.arrayBuffer());
  if(m.type==='source'){
   progress('Decoding source reference');
   try{const output=preview_photo(bytes,m.file.name,m.settings);postMessage({type:'source',id:m.id,output},[output.buffer]);}
   catch(err){postMessage({type:'source',id:m.id,error:String(err)});}
  }
  if(m.type==='source'){postMessage({type:'result',id:m.id});return;}
  progress('Calculating original SHA-256');
  const originalHash=await sha256(bytes);
  globalThis.medafoldReportProgress=progress;
  let referenceSent=false;
  globalThis.medafoldReportReference=bytes=>{const output=Uint8Array.from(bytes);referenceSent=true;postMessage({type:'source',id:m.id,output},[output.buffer]);};
  result=(m.source?convert_with_reference:convert_with_progress)(bytes,m.file.name,m.settings);
  if(m.source&&!referenceSent)postMessage({type:'source',id:m.id,error:'The color-profiled source reference could not be rendered.'});
  progress('Preparing output');
  const info=result.info(),output=result.take_bytes();
  progress('Calculating output SHA-256');
  const hash=output.length?await sha256(output):null;
  postMessage({type:'result',id:m.id,info,originalHash,hash,output},[output.buffer]);
 }catch(e){postMessage({type:'error',id:m.id,error:explain(e,stage)});}
 finally{delete globalThis.medafoldReportProgress;delete globalThis.medafoldReportReference;result?.free();}
};
