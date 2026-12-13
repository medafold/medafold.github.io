// Peak WASM linear memory, measured in one engine instance (test-only).
// usage: node tests/bench/wasm_memory.mjs DIST_ROOT profile mode IMAGE [IMAGE...]
//   mode convert   - convert_with_progress only (the engine alone)
//   mode browser   - what the web app runs per selected photo, in the same
//                    instance as the browser worker: preview_photo (source
//                    pane), convert_with_reference (preview), then
//                    convert_with_progress (commit/download). With several
//                    images this is a batch in one worker.
// Linear memory only grows, so its size after each step is the running peak
// inside WASM. The JS heap (input copies, Blobs) and the browser's own image
// decoding for display are not included; process RSS is reported too.
import fs from 'node:fs';
const [root,profile,mode,...files]=process.argv.slice(2);
const release=JSON.parse(fs.readFileSync(root+'/release.json','utf8'));
const pkg=root+'/'+release.path+'/pkg/';
const engine=await import(pkg+'medafold.js');
const w=await engine.default({module_or_path:fs.readFileSync(pkg+'medafold_bg.wasm')});
// Current web presets; *-pr2 are the presets before guarded re-encoding (for
// paired runs against an older engine, which ignores the newer fields).
const P={detail:{},balanced:{jpegQuality:85,photoMaxEdge:2560,minPsnr:35,photoFidelity:'balanced',jpegSearch:'adaptive',jpegReencode:true},small:{jpegQuality:75,photoMaxEdge:1920,minPsnr:30,photoFidelity:'compact',jpegSearch:'adaptive',jpegReencode:true},
 'balanced-original':{jpegQuality:85,photoMaxEdge:0,minPsnr:35,photoFidelity:'balanced',jpegSearch:'adaptive',jpegReencode:true},
 'balanced-pr2':{jpegQuality:90,photoMaxEdge:2560,minPsnr:35},'small-pr2':{jpegQuality:84,photoMaxEdge:1920,minPsnr:30}}[profile];
if(!P)throw Error('unknown profile '+profile);
const settings={photoFormat:'auto',...P};
globalThis.medafoldReportReference=()=>{};
globalThis.medafoldReportProgress=()=>{};
const mib=()=>+(w.memory.buffer.byteLength/2**20).toFixed(1);
const has=n=>typeof engine[n]==='function';
for(const file of files){
 const b=fs.readFileSync(file);const name=file.split('/').pop();
 const steps=mode==='browser'?['preview_photo','convert_with_reference','convert_with_progress']:['convert_with_progress'];
 for(const step of steps){
  const fn=has(step)?engine[step]:engine.convert;
  const t=performance.now();let row;
  try{
   const r=fn(new Uint8Array(b),name,settings);
   if(step==='preview_photo')row={out_bytes:r.length};
   else{const i=r.info(),n=r.take_bytes().length;r.free();row={decision:i.photoAudit?.decision??(i.skipped?'retained_original':'encoded'),reason:i.photoAudit?.reasonCode,out_bytes:n,dims:i.width+'x'+i.height};}
  }catch(e){row={decision:'error',notes:String(e).slice(0,160)};}
  console.log(JSON.stringify({file:name,profile,step,source_bytes:b.length,...row,elapsed_ms:Math.round(performance.now()-t),wasm_peak_mib:mib(),rss_mib:Math.round(process.memoryUsage().rss/2**20)}));
 }
}
