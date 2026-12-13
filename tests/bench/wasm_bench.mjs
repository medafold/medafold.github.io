// usage: node wasmbench.mjs DIST_ROOT MANIFEST OUT.jsonl profile
import fs from 'node:fs';
import {createHash} from 'node:crypto';
const [root,manifest,out,profile]=process.argv.slice(2);
const release=JSON.parse(fs.readFileSync(root+'/release.json','utf8'));
const pkg=root+'/'+release.path+'/pkg/';
const {default:init,convert}=await import(pkg+'medafold.js');
const t0=performance.now();await init({module_or_path:fs.readFileSync(pkg+'medafold_bg.wasm')});const initMs=performance.now()-t0;
// Current web presets; *-pr2 are the presets before guarded re-encoding (for
// paired runs against an older engine, which ignores the newer fields).
const P={detail:{},balanced:{jpegQuality:85,photoMaxEdge:2560,minPsnr:35,photoFidelity:'balanced',jpegSearch:'adaptive',jpegReencode:true},small:{jpegQuality:75,photoMaxEdge:1920,minPsnr:30,photoFidelity:'compact',jpegSearch:'adaptive',jpegReencode:true},
 'balanced-original':{jpegQuality:85,photoMaxEdge:0,minPsnr:35,photoFidelity:'balanced',jpegSearch:'adaptive',jpegReencode:true},
 'balanced-pr2':{jpegQuality:90,photoMaxEdge:2560,minPsnr:35},'small-pr2':{jpegQuality:84,photoMaxEdge:1920,minPsnr:30}}[profile];
if(!P)throw Error('unknown profile '+profile);
const lines=fs.readFileSync(manifest,'utf8').split('\n').filter(l=>l&&!l.startsWith('id,'));
const o=fs.createWriteStream(out);
for(const l of lines){const [id,cat,path]=l.split(',');const b=fs.readFileSync(path);
 const ext=b[0]===0xff?'jpg':b[0]===0x89?'png':'bin';const times=[];let row={id,category:cat,source_bytes:b.length,settings:profile};
 for(let k=0;k<4;k++){const t=performance.now();try{const r=convert(b,'input.'+ext,{photoFormat:'auto',...P});const i=r.info(),ob=r.take_bytes(),n=ob.length;r.free();
  row={...row,skipped:i.skipped,output_format:i.extension,output_dimensions:i.width+'x'+i.height,emitted_bytes:n,output_sha256:i.skipped?null:createHash('sha256').update(ob).digest('hex'),effective_retained_bytes:i.skipped?b.length:n,psnr:i.psnr,decision:i.photoAudit?.decision,quality_kind:i.photoAudit?.qualityKind,actual_jpeg_quality:i.photoAudit?.actualJpegQuality,jpeg_sampling:i.photoAudit?.jpegSampling,trial_count:i.photoAudit?.trials?.length,metrics:i.photoAudit?.metrics};}
  catch(e){row={...row,decision:'error',notes:String(e).slice(0,120)};}
  if(k)times.push(performance.now()-t);}
 times.sort((a,b)=>a-b);row.elapsed_ms=+times[1].toFixed(1);o.write(JSON.stringify(row)+'\n');}
o.end();console.error('init ms',initMs.toFixed(0),'wasm bytes',fs.statSync(pkg+'medafold_bg.wasm').size);
