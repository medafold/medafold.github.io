// Rust/WASM performs media algorithms; this worker transports bytes and real progress stages.
import * as engine from './pkg/medafold.js';
const ENGINE_BUILD='__MEDAFOLD_ENGINE_BUILD__';
const {convert_with_progress,convert_with_reference,preview_photo,media_kind,classify_head_bytes}=engine;
const ready=(async()=>{
 if(!self.crypto?.subtle)throw Error('Secure context required: open Medafold over HTTPS or localhost.');
 await engine.default();
 if(typeof engine.engine_revision!=='function'||engine.engine_revision()!==ENGINE_BUILD)
  throw Error('WASM engine release mismatch. Open Medafold online and reload.');
 return ENGINE_BUILD;
})();
ready.then(revision=>postMessage({type:'ready',revision})).catch(e=>postMessage({type:'fatal',error:String(e)}));
const sha256=async bytes=>Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256',bytes)),x=>x.toString(16).padStart(2,'0')).join('');
self.onmessage=async ({data:m})=>{
 if(!['preview','convert','source','kind'].includes(m.type))return;
 let result;
 const progress=stage=>postMessage({type:'progress',id:m.id,stage:String(stage)});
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
 }catch(e){postMessage({type:'error',id:m.id,error:String(e)});}
 finally{delete globalThis.medafoldReportProgress;delete globalThis.medafoldReportReference;result?.free();}
};
