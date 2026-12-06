// Peak WASM linear memory for one conversion in a fresh instance (test-only).
// usage: node tests/bench/wasm_memory.mjs DIST_ROOT IMAGE profile
// Linear memory only grows, so its size after the call is the peak inside
// WASM. The JS heap (input copy, output Blob) and the browser's own image
// decode for the preview pane are not included; process RSS is reported too.
import fs from 'node:fs';
const [root,file,profile]=process.argv.slice(2);
const release=JSON.parse(fs.readFileSync(root+'/release.json','utf8'));
const pkg=root+'/'+release.path+'/pkg/';
const {default:init,convert}=await import(pkg+'medafold.js');
const w=await init({module_or_path:fs.readFileSync(pkg+'medafold_bg.wasm')});
const P={detail:{},balanced:{jpegQuality:90,photoMaxEdge:2560,minPsnr:35},small:{jpegQuality:84,photoMaxEdge:1920,minPsnr:30}}[profile];
const b=fs.readFileSync(file);const before=w.memory.buffer.byteLength;
const t=performance.now();let row;
try{const r=convert(b,file.split('/').pop(),{photoFormat:'auto',...P});const i=r.info(),n=r.take_bytes().length;r.free();
 row={decision:i.photoAudit?.decision??(i.skipped?'retained_original':'encoded'),reason:i.photoAudit?.reasonCode,method:i.photoAudit?.method,out_bytes:n,dims:i.width+'x'+i.height};}
catch(e){row={decision:'error',notes:String(e).slice(0,160)};}
const ms=performance.now()-t;
console.log(JSON.stringify({file:file.split('/').pop(),profile,source_bytes:b.length,...row,elapsed_ms:+ms.toFixed(0),wasm_initial_mib:+(before/2**20).toFixed(1),wasm_peak_mib:+(w.memory.buffer.byteLength/2**20).toFixed(1),rss_mib:+(process.memoryUsage().rss/2**20).toFixed(0)}));
