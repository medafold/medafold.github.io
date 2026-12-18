// Browser boundary: workspace state, file permissions and presentation only.
// All decoding, encoding, pixel comparison and embedded metadata inspection are Rust/WASM.
const $=id=>document.getElementById(id);
const ENGINE_BUILD='9d64f458b52e143816409cad1883b780';
const WORKER_URL=new URL('./worker.js',import.meta.url);
const controls=['photoFormat','jpegSearch','jpegQuality','jpegReencode','photoFidelity','photoMaxEdge','minPsnr','preserveMetadata','timeBudget','allowColorLoss','videoQp','videoMaxEdge','videoPreset','videoBitrate','autoSave','suffix'];
// [jpegQuality, photoMaxEdge, minPsnr, videoQp, videoMaxEdge, videoPreset, photoFidelity, jpegSearch, jpegReencode]
// Detail is lossless in Auto (its JPEG quality is a minimum for explicit JPEG).
// Balanced/Small search for the smallest JPEG that passes their calibrated
// guards; the quality is only the starting estimate there.
const profiles={quality:[94,0,38,20,0,'balanced','strict','floor',false],balanced:[85,2560,35,24,1920,'balanced','balanced','adaptive',true],compact:[75,1920,30,29,1280,'fast','compact','adaptive',true]};
let entries=[],dest=null,selected=null,channel=null,ready=false,running=false,cancelling=false,sequence=0,requestId=0,previewEpoch=0,previewTimer=null,previewBusy=false,previewMessage='',sync=true,nativeZoom=false;
// Web Crypto, workers and the service worker require a secure context.
const SECURE=window.isSecureContext&&!!crypto?.subtle&&typeof crypto.randomUUID==='function';
const INSECURE_MESSAGE='Open Medafold over HTTPS (or localhost). This page was loaded without a secure context, so hashing and saving are unavailable.';
const MAX_FILES=100,MAX_BYTES=350*1024*1024;
// The engine identifies every file by its content; name and MIME type only
// decide what is queued. Aliases (.jfif, .jpe, .qt, .3gp) and files a share
// sheet delivers with a type but an unusual name are accepted.
const MEDIA_EXT=/\.(heics?|heifs?|hif|jpe?g|jpe|jfif|jif|png|webp|tiff?|gif|bmp|dib|mp4|mov|m4v|qt|3gp|3g2)$/i;
const MEDIA_MIME=/^(image\/(p?jpeg|png|webp|heic|heif|heic-sequence|heif-sequence|tiff|gif|bmp|x-ms-bmp)|video\/(mp4|quicktime|x-m4v|3gpp2?))$/i;
const fileSupported=f=>MEDIA_EXT.test(f.name)||MEDIA_MIME.test(f.type||'');
// A file the user picked or dropped that has neither an extension nor a
// specific type (browsers report none, or the generic octet-stream) is queued
// too: the engine identifies it. Folder scans stay extension-based.
const pickedSupported=f=>fileSupported(f)||(!/\.[^./]+$/.test(f.name)&&(!f.type||f.type==='application/octet-stream'));
// `e.kind` is set by the engine from the file content (`classify`) before any
// preview or conversion; until then an entry is neither photo nor video.
const isVideo=e=>e.kind==='video';
const needsRustPreview=e=>e.kind==='photo';
const formatBytes=n=>n===0?'0 B':n>=1e9?(n/1e9).toFixed(2)+' GB':n>=1e6?(n/1e6).toFixed(2)+' MB':n>=1e3?(n/1e3).toFixed(1)+' KB':n+' B';
const msg=s=>{$('notice').textContent=s;};
const make=(tag,cl,txt)=>{const el=document.createElement(tag);if(cl)el.className=cl;if(txt!==undefined)el.textContent=txt;return el;};
const fileDate=f=>Number.isFinite(f.lastModified)?new Date(f.lastModified).toISOString():null;
const needsSave=e=>!!e.output&&!e.mediaWritten&&e.state!=='Downloaded';
const retainedBytes=()=>entries.reduce((n,e)=>n+(e.output?.size||0)+(e.preview?.output?.size||0)+(e.sourcePreview?.size||0),0);
function settings(){return {photoFormat:$('photoFormat').value,jpegSearch:$('jpegSearch').value,jpegReencode:$('jpegReencode').checked,photoFidelity:$('photoFidelity').value,jpegQuality:+$('jpegQuality').value,photoMaxEdge:+$('photoMaxEdge').value,minPsnr:+$('minPsnr').value,preserveMetadata:$('preserveMetadata').checked,timeBudget:+$('timeBudget').value,allowColorLoss:$('allowColorLoss').checked,videoQp:+$('videoQp').value,videoMaxEdge:+$('videoMaxEdge').value,videoPreset:$('videoPreset').value,videoBitrate:Math.round(+$('videoBitrate').value*1e6),autoSave:$('autoSave').checked,suffix:$('suffix').value};}
// Cache keys follow the operation that will actually run. Auto at original
// size, or with a size cap the image already fits (known after the first
// result), is exact optimization unless a JPEG may be re-encoded at its own
// size: then JPEG quality, search mode, fidelity, PSNR and the cap cannot
// change it. Source dimensions and format are learnt from the first result.
// HEIC/TIFF/GIF/BMP are converted by Auto, so every photo setting applies to them.
const convertedByAuto=e=>/\.(heics?|heifs?|hif|tiff?|gif|bmp|dib)$/i.test(e.file.name)||['HEIF','TIFF','GIF','BMP'].includes(e.sourceFormat);
const exactAuto=(e,s)=>s.photoFormat==='auto'&&!convertedByAuto(e)&&(s.photoMaxEdge===0||(e.maxDim>0&&e.maxDim<=s.photoMaxEdge))&&(!s.jpegReencode||(!!e.sourceFormat&&e.sourceFormat!=='JPEG'));
function learn(e,info){const a=info?.photoAudit;if(a?.sourceFormat)e.sourceFormat=a.sourceFormat;if(a?.sourceWidth&&a?.sourceHeight)e.maxDim=Math.max(a.sourceWidth,a.sourceHeight);}
function mediaKey(e,s){return JSON.stringify(!e.kind?['unclassified']:isVideo(e)?[s.videoQp,s.videoMaxEdge,s.videoPreset,s.videoBitrate,s.preserveMetadata,s.allowColorLoss]:exactAuto(e,s)?['auto-exact',s.preserveMetadata,s.allowColorLoss]:[s.photoFormat,s.jpegQuality,s.jpegSearch,s.jpegReencode,s.photoFidelity,s.photoMaxEdge,s.minPsnr,s.preserveMetadata,s.allowColorLoss]);}
const lossText=l=>l.map(x=>({audio:'no audio',audio_partial:'some audio tracks left out',video:'additional video tracks left out',animation:'no animation (first frame only)',images:'only the primary image'})[x]||x).join(', ');
const retainedReason=info=>(info?.notes?.find(n=>n.startsWith('Original retained:'))||'Original retained: no verified size benefit.').replace(/^Original retained:\s*/,'');
function qualityLabel(info){const a=info?.photoAudit;if(!a||a.decision!=='encoded')return info?.psnr!=null?info.psnr.toFixed(1)+' dB':null;if(a.qualityKind==='exact_coefficients')return 'Exact JPEG';if(a.qualityKind==='exact_samples')return 'Exact samples';return info.psnr!=null?info.psnr.toFixed(1)+' dB':null;}
function valid(s){return Number.isFinite(s.videoBitrate)&&s.videoBitrate>=0&&s.videoBitrate<=1e8;}
function showValues(){const name=$('preset').value;for(const b of document.querySelectorAll('button[data-profile]'))b.setAttribute('aria-pressed',String(b.dataset.profile===name));$('profile-hint').textContent=({quality:'Full resolution. Lossless in Auto where supported; HEIC/TIFF/GIF/BMP are converted, and HEIC to JPEG is lossy. JPEGs are not re-encoded.',balanced:'Up to 2560 px. Smallest tested JPEG that passes the Balanced checks and saves enough. PNG/WebP stay lossless.',compact:'Up to 1920 px. Smallest tested JPEG that passes the Compact checks and saves enough. PNG/WebP stay lossless.',custom:'Custom settings.'})[name];const adaptive=$('jpegSearch').value==='adaptive';$('jpegRole').textContent=adaptive?'starting point':'minimum';$('jpegHint').textContent=adaptive?'Searches for the smallest tested JPEG that passes the quality checks and saves enough. Info shows the quality used.':'Raised only if a quality check fails. Info shows the quality used.';$('jpegValue').textContent=$('jpegQuality').value;$('psnrValue').textContent=$('minPsnr').value==='0'?'Off':$('minPsnr').value+' dB';$('qpValue').textContent=$('videoQp').value;}
function profile(name){const p=profiles[name];if(!p)return;['jpegQuality','photoMaxEdge','minPsnr','videoQp','videoMaxEdge','videoPreset','photoFidelity','jpegSearch'].forEach((k,i)=>$(k).value=p[i]);$('jpegReencode').checked=p[8];$('photoFormat').value='auto';$('videoBitrate').value='0';showValues();}
$('preset').onchange=()=>{profile($('preset').value);settingsChanged();};
for(const b of document.querySelectorAll('button[data-profile]'))b.onclick=()=>{$('preset').value=b.dataset.profile;profile(b.dataset.profile);settingsChanged();};
controls.forEach(k=>$(k).addEventListener('input',()=>{if(!['autoSave','suffix','timeBudget'].includes(k))$('preset').value='custom';showValues();settingsChanged();}));
$('reset').onclick=()=>{$('preset').value='quality';profile('quality');for(const k of ['preserveMetadata','autoSave'])$(k).checked=true;$('allowColorLoss').checked=false;$('timeBudget').value='0';$('suffix').value='_fold';settingsChanged();};
function settingsChanged(){if(running)return;if(selected){selected.autoPreviewBlocked=false;selected.sourceError=null;selected.previewError=null;}if(selected&&selected.preview?.key!==mediaKey(selected,settings())){selected.preview=null;previewMessage='';}schedulePreview();render();}
function engineStatus(state,label){$('engine').className='status '+state;$('engine').lastElementChild.textContent=' '+label;}
// Bounds are wall-clock safeguards, not estimated encode duration.
const STARTUP_TIMEOUT_MS=30_000;
function jobLimits(e,type,conf){
 const minutes=Number(conf.timeBudget)||0;
 return minutes>0?minutes*60_000:isVideo(e)?30*60_000:type==='convert'?600_000:180_000;
}
function closeChannel(reason='Cancelled'){
 const c=channel;channel=null;ready=false;
 if(c){c.worker.terminate();c.fail(Error(reason));}if(SECURE)engineStatus('','Engine stopped');
}
function openChannel(){
 if(!SECURE)throw Error(INSECURE_MESSAGE);
 if(channel)return channel;
 const w=new Worker(WORKER_URL,{type:'module'});let resolveReady,rejectReady;
 const c={worker:w,task:null,startTimer:null,
  ready:new Promise((res,rej)=>{resolveReady=res;rejectReady=rej;}),
  fail(err){clearTimeout(c.startTimer);rejectReady(err);if(c.task){const t=c.task;c.task=null;clearInterval(t.timer);t.reject(err);}}
 };
 channel=c;engineStatus('','Starting engine');
 c.startTimer=setTimeout(()=>{
  if(channel===c&&!ready){engineStatus('failed','Engine unavailable');closeChannel('WASM engine initialization timed out. Reload the application online and retry.');}
 },STARTUP_TIMEOUT_MS);
 w.onmessage=({data:m})=>{
  if(channel!==c)return;
  if(m.type==='ready'&&m.revision!==ENGINE_BUILD){closeChannel('Engine release mismatch. Open Medafold online and reload to install the current release.');engineStatus('failed','Update required');return;}
  if(m.type==='ready'){clearTimeout(c.startTimer);ready=true;c.started=true;engineStatus('ready','Engine ready');$('engine').title='Rust/WASM release '+ENGINE_BUILD+(m.engine?' · '+m.engine+' engine':'');resolveReady();render();return;}
  if(m.type==='fatal'){closeChannel(String(m.error));engineStatus('failed','Engine unavailable');return;}
  if(!c.task||m.id!==c.task.id)return;
  const t=c.task;
  if(t.expired()){t.abortTimeout();return;}
  if(m.type==='progress'){t.stage=String(m.stage||'Processing');t.notify(t.stage,true);return;}
  if(m.type==='source'){t.onSource?.(m);return;}
  if(!['result','error'].includes(m.type))return;
  clearInterval(t.timer);c.task=null;m.type==='error'?t.reject(Error(m.error)):t.resolve(m);
 };
 // A worker that never became ready failed to load (missing or blocked
 // module, unsupported browser); one that stops mid-task with no message was
 // ended by the browser, which on phones is usually its memory limit.
 w.onerror=e=>{if(channel!==c)return;engineStatus('failed','Engine unavailable');
  const detail=e.message||'';
  closeChannel(!c.started?'The engine could not start'+(detail?': '+detail:' (its script failed to load)')+'. Reload the page online and retry.'
   :'The engine worker stopped'+(c.task?' while '+c.task.stage.toLowerCase():'')+(detail?': '+detail+'.':' without an error message; the browser may have ended it, for example for using too much memory. Try the Small profile, a shorter clip, or a desktop browser.'));};
 w.onmessageerror=()=>{if(channel===c){engineStatus('failed','Engine unavailable');closeChannel('Could not receive a worker message. Please retry.');}};
 c.ready.catch(()=>{});return c;
}
function progressUpdate(e,type,stage,elapsed,changed,total){
 if(type==='convert'&&running&&changed)msg(e.file.name+' · '+stage);
 if(selected!==e)return;
 if(changed){previewMessage=stage+'…';renderComparison();}
 const el=$('preview-elapsed');el.hidden=false;el.textContent=elapsed+' / '+Math.ceil(total/1000)+' s';
}
async function request(e,conf,type,onSource){
 const started=performance.now(),total=jobLimits(e,type,conf),deadline=started+total;
 const timeoutReason=stage=>'Timed out after '+Math.ceil(total/1000)+' s while '+stage.toLowerCase()+'. Original kept. Increase the processing time limit in Advanced, or reduce output resolution.';
 progressUpdate(e,type,'Starting WASM engine',0,true,total);
 const c=openChannel();try{await c.ready;}catch(err){if(c===channel)closeChannel(err.message);throw err;}if(c!==channel)throw Error('Cancelled');
 if(performance.now()>=deadline){const reason=timeoutReason('starting WASM engine');closeChannel(reason);throw Error(reason);}
 if(c.task)throw Error('Engine is busy');
 return new Promise((resolve,reject)=>{
  const id=++requestId;
  const t={id,resolve,reject,onSource,stage:'Sending file to worker',timer:null,
   expired(){return performance.now()>=deadline;},
   abortTimeout(){if(channel===c&&c.task===t)closeChannel(timeoutReason(t.stage));},
   notify(stage,changed){progressUpdate(e,type,stage,Math.floor((performance.now()-started)/1000),changed,total);}
  };
  c.task=t;t.notify(t.stage,true);
  t.timer=setInterval(()=>{
   if(channel!==c||c.task!==t)return;
   if(t.expired()){t.abortTimeout();return;}
   t.notify(t.stage,false);
  },250);
  try{c.worker.postMessage({type,id,file:e.file,settings:conf,source:e===selected&&needsRustPreview(e)&&!e.sourcePreview});}
  catch(err){clearInterval(t.timer);c.task=null;reject(err);}
 });
}
function restartIdle(){if(SECURE&&!channel){try{const c=openChannel();c.ready.catch(err=>{if(ready||(channel&&channel!==c)||err.message==='Cancelled')return;msg('Engine could not load: '+err.message);render();});}catch(err){engineStatus('failed','Engine unavailable');msg('Engine could not load: '+err.message);}}}
function clearPreviewJob(){clearTimeout(previewTimer);previewTimer=null;previewEpoch++;if(previewBusy){previewBusy=false;closeChannel();} $('preview-elapsed').hidden=true;}
function select(e){if(e===selected)return;clearPreviewJob();if(selected){selected.preview=null;selected.sourcePreview=null;selected.sourceError=null;}selected=e;previewMessage=e?.previewError||'';nativeZoom=false;$('stage').classList.remove('native');$('zoom').setAttribute('aria-pressed','false');render();schedulePreview();}
// Ask the engine what the file is (photo, video or unsupported) from its
// content. Name and MIME type never decide; the answer drives previews,
// time limits and cache keys.
const KIND_ERROR='Not a supported photo or video';
function setKind(e,kind){
 if(kind==='photo'||kind==='video'){e.kind=kind;return;}
 e.kind='unsupported';e.error=String(kind).replace(/^unsupported:/,'')||KIND_ERROR+'.';e.state='Unsupported';e.autoPreviewBlocked=true;e.previewError=e.error;
}
async function classify(e){if(!e.kind)setKind(e,(await request(e,settings(),'kind')).kind);return e.kind;}
async function classifySelected(e){
 if(running||selected!==e||previewBusy||e.kind)return;
 const epoch=++previewEpoch;previewBusy=true;previewMessage='Identifying file…';renderComparison();
 try{await classify(e);}catch(err){if(epoch===previewEpoch&&err.message!=='Cancelled'){e.autoPreviewBlocked=true;e.previewError='Could not identify the file: '+err.message;previewMessage=e.previewError;}}
 finally{if(epoch===previewEpoch){previewBusy=false;$('preview-elapsed').hidden=true;if(e.kind==='unsupported')msg(e.file.name+': '+e.error);render();if(selected===e&&e.kind&&e.kind!=='unsupported')schedulePreview();}}
}
function schedulePreview(){
 clearTimeout(previewTimer);
 if(!selected||running)return;
 const e=selected,s=settings(),key=mediaKey(e,s);
 if(!e.kind&&!e.autoPreviewBlocked){if(!previewBusy)classifySelected(e);return;}
 if(e.autoPreviewBlocked){previewMessage=e.previewError||e.error||'Preview stopped. Press Refresh preview to retry.';renderComparison();return;}
 if(e.preview?.key===key||e.committedKey===key){if(needsRustPreview(e)&&!e.sourcePreview&&!e.sourceError&&!previewBusy)previewTimer=setTimeout(()=>sourceOnly(e),250);return;}
 if(isVideo(e)){if(previewBusy&&(e.pendingKey!==key||e.pendingBudget!==s.timeBudget))clearPreviewJob();else if(previewBusy)return;previewMessage='Video preview encodes the full clip. Press Preview when ready.';renderComparison();return;}
 // Do not cancel/restart an identical running preview on UI-only changes.
 if(previewBusy&&e.pendingKey===key&&e.pendingBudget===s.timeBudget)return;
 if(previewBusy)clearPreviewJob();
 previewMessage='Preparing preview…';renderComparison();
 previewTimer=setTimeout(()=>preview(e),550);
}
async function sourceOnly(e){
 if(running||selected!==e||previewBusy)return;
 const epoch=++previewEpoch;previewBusy=true;
 try{await request(e,settings(),'source',m=>{if(epoch!==previewEpoch||selected!==e)return;if(m.output)e.sourcePreview=new Blob([m.output],{type:'image/png'});else e.sourceError=m.error;renderComparison();});}
 catch(err){if(epoch===previewEpoch){e.sourceError=err.message;e.autoPreviewBlocked=true;e.previewError=err.message;}}
 finally{if(epoch===previewEpoch){previewBusy=false;previewMessage=e.sourceError||'Source reference ready.';$('preview-elapsed').hidden=true;closeChannel();restartIdle();render();}}
}
function outcome(r,key){const mime=r.info.extension==='mp4'?'video/mp4':r.info.extension==='jpg'?'image/jpeg':'image/'+r.info.extension;return {key,info:r.info,originalHash:r.originalHash,hash:r.hash,output:r.info.skipped?null:new Blob([r.output],{type:mime})};}
async function preview(e){
 if(running||selected!==e)return;
 if(!e.kind){await classifySelected(e);if(selected!==e||!e.kind)return;}
 if(e.kind==='unsupported'){previewMessage=e.error;renderComparison();return;}
 clearPreviewJob();const epoch=previewEpoch,conf=settings(),key=mediaKey(e,conf);
 if(!valid(conf)){previewMessage='Invalid bitrate.';renderComparison();return;}
 if(e.committedKey===key&&e.info){renderComparison();return;}
 if(retainedBytes()>400*1024*1024){previewMessage='Preview memory budget reached. Remove completed files.';renderComparison();return;}
 previewBusy=true;e.pendingKey=key;e.pendingBudget=conf.timeBudget;e.previewError=null;e.sourceError=null;previewMessage=isVideo(e)?'Encoding full video locally… this can take several minutes.':'Encoding actual output in WASM…';render();
 try{
  const r=await request(e,conf,'preview',m=>{if(epoch!==previewEpoch||selected!==e)return;if(m.output)e.sourcePreview=new Blob([m.output],{type:'image/png'});else e.sourceError=m.error;renderComparison();});
  if(epoch!==previewEpoch||selected!==e)return;
  e.preview=outcome(r,key);learn(e,r.info);e.preview.key=mediaKey(e,conf);previewMessage='Actual encoded output. Nothing saved yet.'+(r.output.length>=e.file.size?' Output is not smaller than the original.':'');
 }catch(err){if(epoch===previewEpoch){previewMessage='Preview unavailable: '+err.message;e.previewError=previewMessage;e.autoPreviewBlocked=true;if(!e.sourcePreview)e.sourceError=err.message;msg(previewMessage);}}
 // WASM memory only grows; a fresh worker returns the decode/encode peak to the OS.
 finally{if(epoch===previewEpoch){previewBusy=false;e.pendingKey=null;$('preview-elapsed').hidden=true;closeChannel();restartIdle();render();}}
}
function addFiles(files,dir=null,note=''){if(running){msg('Finish or cancel the current batch before adding files.');return;}let rejected=0;const added=[];for(const f of files){if(!pickedSupported(f)||entries.length>=MAX_FILES||f.size>MAX_BYTES||!f.size){rejected++;continue;}const e={id:++sequence,file:f,dir,state:'Queued',output:null,info:null};entries.push(e);added.push(e);}if(!selected&&added.length)select(added[0]);else render();msg((added.length?added.length+' file(s) added. ':'No files added. ')+(rejected?rejected+' skipped: not a supported photo/video type (JPEG, PNG, WebP, HEIC, TIFF, GIF, BMP, MP4, MOV), empty, over 350 MB or over the '+MAX_FILES+'-file limit. ':'')+note);}
$('add').onclick=$('welcome-add').onclick=()=>$('files').click();
$('files').onchange=e=>{addFiles(e.target.files);e.target.value='';};
let dragDepth=0;
for(const ev of ['dragover','drop'])window.addEventListener(ev,e=>{if(!$('drop').contains(e.target))e.preventDefault();});
for(const ev of ['dragenter','dragover'])$('drop').addEventListener(ev,e=>{e.preventDefault();if(ev==='dragenter')dragDepth++;if(!running)$('drop').classList.add('drag');});
$('drop').addEventListener('dragleave',()=>{if(--dragDepth<=0){dragDepth=0;$('drop').classList.remove('drag');}});
$('drop').addEventListener('drop',async e=>{
 e.preventDefault();dragDepth=0;$('drop').classList.remove('drag');if(running)return;
 const items=Array.from(e.dataTransfer.items||[]),fallback=Array.from(e.dataTransfer.files);
 try{const handles=await Promise.all(items.map(i=>i.getAsFileSystemHandle?.().catch(()=>null)||null));
  if(handles.some(h=>h?.kind==='directory')){for(const h of handles.filter(h=>h?.kind==='directory'))await scanFolder(h);const others=handles.filter(h=>h?.kind==='file');if(others.length){const got=await Promise.allSettled(others.map(h=>h.getFile())),lost=got.filter(x=>x.status!=='fulfilled').length;addFiles(got.filter(x=>x.status==='fulfilled').map(x=>x.value),null,lost?'Note: '+lost+' dropped file(s) could not be read.':'');}}
  else addFiles(fallback);
 }catch(err){msg('Drop unavailable: '+err.message);}
});
async function scanFolder(dir){
 const files=[],room=Math.max(0,MAX_FILES-entries.length);let subfolders=0,more=false,unreadable=0;
 for await(const entry of dir.values()){
  if(entry.kind==='directory'){subfolders++;continue;}
  if(!fileSupported(entry))continue;
  if(files.length>=room){more=true;continue;}
  try{files.push(await entry.getFile());}catch{unreadable++;}
 }
 const notes=[];
 if(more)notes.push('only the first '+MAX_FILES+' files fit in the workspace');
 if(subfolders)notes.push(subfolders+' subfolder(s) not scanned');
 if(unreadable)notes.push(unreadable+' file(s) could not be read');
 addFiles(files,dir,'Results save beside the originals in “'+dir.name+'”.'+(notes.length?' Note: '+notes.join('; ')+'.':''));
}
function updateDestination(){ $('dest-label').textContent=dest?dest.name:'Downloads';$('dest-detail').textContent=dest?'Folder access selected. Source-folder files keep their own destination.':'Choose the source folder to save alongside originals.';render();}
async function pickFolder(scan){if(!window.showDirectoryPicker){msg('Folder saving is not supported here. Choose files and download outputs instead.');return;}try{const d=await showDirectoryPicker({mode:'readwrite'});dest=d;updateDestination();if(scan)await scanFolder(d);else msg('Output folder selected. Originals will not be replaced.');}catch(err){if(err.name!=='AbortError')msg('Folder unavailable: '+err.message);}}
$('folder').onclick=()=>pickFolder(true);$('destination').onclick=()=>pickFolder(false);
const utf8=new TextEncoder();
function nameFor(e){
 const suffix=e.config.suffix.replace(/[^A-Za-z0-9_-]/g,'').slice(0,32)||'_fold';
 // Common filesystems allow 255 UTF-8 bytes; stay well below that.
 const tail=suffix+'_'+crypto.randomUUID().replaceAll('-','').slice(0,16)+'.'+e.info.extension;
 const chars=[...e.file.name.replace(/\.[^.]+$/,'').replace(/[<>:"/\\|?*\u0000-\u001f\u007f]/g,'_')];
 let bytes=utf8.encode(chars.join('')+tail).length;
 while(chars.length&&bytes>200)bytes-=utf8.encode(chars.pop()).length;
 return (chars.join('').replace(/[. ]+$/,'')||'media')+tail;
}
function download(blob,name){const url=URL.createObjectURL(blob);const a=make('a');a.href=url;a.download=name;document.body.append(a);a.click();a.remove();setTimeout(()=>URL.revokeObjectURL(url),30000);}
function provenance(e){return {version:'0.2.0',original:{name:e.file.name,size:e.file.size,lastModified:fileDate(e.file),sha256:e.originalHash??null},output:{name:e.name??null,size:e.output?.size??null,sha256:e.hash??null},settings:e.config,result:e.info??null,status:e.state,error:e.error??null,filesystemTimestamps:'Browser cannot read filesystem creation time or restore modification time.'};}
const jsonBlob=v=>new Blob([JSON.stringify(v,null,2)],{type:'application/json'});
async function safeWrite(dir,filename,blob){
 // High-entropy names + existence check. Browser API has no atomic exclusive-create option.
 let exists=true;
 try{await dir.getFileHandle(filename);}catch(e){if(e.name!=='NotFoundError')throw e;exists=false;}
 if(exists)throw Error('Output filename exists; refusing to replace it.');
 const h=await dir.getFileHandle(filename,{create:true});let w=null;
 try{w=await h.createWritable({keepExistingData:false});await w.write(blob);await w.close();}
 catch(e){
  // getFileHandle({create:true}) already created an empty file. Remove only the
  // file this call created, so a retry is not blocked by its own leftover.
  if(w)await w.abort().catch(()=>{});
  await dir.removeEntry(filename).catch(()=>{});
  throw e;
 }
}
function downloadEntry(e){if(!e.output)return;download(e.output,e.name);}
async function save(e,interactive=false){
 if(e.saving||!e.output)return;e.saving=true;e.saveError=null;render();
 try{const dir=e.dir||dest;if(!dir){downloadEntry(e);e.state='Downloaded';return;}
  if(await dir.queryPermission({mode:'readwrite'})!=='granted'&&(!interactive||await dir.requestPermission({mode:'readwrite'})!=='granted'))throw Error('Folder write permission unavailable. Use Download instead.');
  if(!e.mediaWritten){await safeWrite(dir,e.name,e.output);e.mediaWritten=true;}
  e.state='Saved';
 }catch(err){e.saveError=String(err);e.state='Ready to save';}
 finally{e.saving=false;render();}
}
function currentResult(e){const key=mediaKey(e,settings());if(e.preview?.key===key)return e.preview;if(e.committedKey===key&&e.info)return e;return null;}
function eligible(e,s){if(e.kind==='unsupported')return false;return !e.info||e.committedKey!==mediaKey(e,s)||['Error','Cancelled','Timed out'].includes(e.state);}
function remove(e){if(running||e.saving)return;const i=entries.indexOf(e);entries=entries.filter(x=>x!==e);if(selected===e)select(entries[Math.min(i,entries.length-1)]||null);else render();msg('File removed from workspace. Existing saved files are unchanged.');
 // Keep keyboard focus in the queue instead of dropping it on <body>.
 const next=entries[Math.min(i,entries.length-1)];(next?$('queue').querySelector('[data-file-id="'+next.id+'"]'):$('add'))?.focus();}
function renderQueue(){
 $('count').textContent=entries.length;$('empty').hidden=entries.length>0;const q=$('queue'),focused=document.activeElement?.dataset?.fileId;q.replaceChildren();
 for(const e of entries){const row=make('li','queue-row'+(e===selected?' selected':''));const b=make('button','queue-select');b.dataset.fileId=String(e.id);b.setAttribute('aria-pressed',String(e===selected));b.title=e.file.name;b.onclick=()=>select(e);
  const icon=make('span','file-icon',e.file.name.split('.').pop().toUpperCase().slice(0,5));const txt=make('span','queue-text');txt.append(make('strong','',e.file.name),make('small','',formatBytes(e.file.size)+' · '+e.state));b.append(icon,txt);
  const x=make('button','quiet remove','×');x.setAttribute('aria-label','Remove '+e.file.name);x.disabled=running||e.saving;x.onclick=()=>remove(e);row.append(b,x);q.append(row);
 }if(focused)q.querySelector('[data-file-id="'+focused+'"]')?.focus({preventScroll:true});
}
const slots={};
function clearMedia(id){const old=slots[id];if(old?.url)URL.revokeObjectURL(old.url);if(old?.node?.tagName==='VIDEO'){old.node.pause();old.node.removeAttribute('src');old.node.load();}delete slots[id];$(id).replaceChildren();}
function placeholder(id,key,title,detail){if(slots[id]?.key===key)return;clearMedia(id);const el=make('div','placeholder');el.append(make('strong','',title),make('span','',detail));if(id==='result-media'&&title==='Working…'){const bar=make('progress','work-progress');bar.setAttribute('aria-label','Processing, duration unknown');el.append(bar);}$(id).append(el);slots[id]={key};}
function showMedia(id,blob,video,label){
 if(slots[id]?.key===blob)return;
 clearMedia(id);const url=URL.createObjectURL(blob);const node=make(video?'video':'img');node.title=label;if(video){node.controls=true;node.preload='metadata';node.playsInline=true;node.muted=id==='result-media';}else node.alt=label;
 slots[id]={key:blob,url,node};node.onerror=()=>{if(slots[id]?.node!==node)return;clearMedia(id);placeholder(id,blob,'Preview unavailable','This browser cannot display this media. HEVC playback depends on platform codecs; originals remain untouched.');};node.src=url;$(id).append(node);
 if(video)wireVideo(node,id);else node.onload=()=>{if(id==='source-media'&&slots[id]?.node===node&&selected){$('source-caption').textContent=node.naturalWidth+' × '+node.naturalHeight+(selected.sourcePreview?' · SDR reference':selected.sourceError?' · browser display, not a comparison reference':'');}};
}
function wireVideo(node,id){const other=()=>slots[id==='source-media'?'result-media':'source-media']?.node;for(const kind of ['play','pause','seeked'])node.addEventListener(kind,()=>{const o=other();if(!sync||o?.tagName!=='VIDEO'||!Number.isFinite(o.duration))return;if(kind==='play'){if(Math.abs(o.currentTime-node.currentTime)>.25)o.currentTime=Math.min(node.currentTime,o.duration);if(o.paused)o.play().catch(()=>{});}if(kind==='pause'&&!o.paused)o.pause();if(kind==='seeked'&&Math.abs(o.currentTime-node.currentTime)>.25)o.currentTime=Math.min(node.currentTime,o.duration);});node.addEventListener('loadedmetadata',()=>{if(slots[id]?.node===node&&id==='source-media')$('source-caption').textContent=node.videoWidth+' × '+node.videoHeight+' · '+node.duration.toFixed(1)+' s';});}
function renderComparison(){
 const e=selected;const active=!!e&&(previewBusy||e.state==='Processing');$('preview-elapsed').hidden=!active;$('welcome').hidden=!!e;$('comparison').hidden=!e;$('preview').disabled=!e||running;$('sync').hidden=!e||!isVideo(e);$('zoom').hidden=!!e&&isVideo(e);
 if(!e){$('preview').textContent='Preview';clearMedia('source-media');clearMedia('result-media');$('selected-name').textContent='Your media, in focus.';$('selected-subtitle').textContent='Compare the original with a real encoded result.';$('file-savings').textContent='—';$('file-quality').textContent='—';$('preview-note').textContent='Select a supported media file.';$('download-selected').disabled=true;return;}
 const r=currentResult(e),video=isVideo(e);
 $('selected-name').textContent=e.file.name;$('selected-name').title=e.file.name;$('selected-subtitle').textContent=formatBytes(e.file.size)+' · '+(video?'Video':e.kind==='photo'?'Photograph':e.kind?'Unsupported':'Identifying')+' · '+e.state;$('source-size').textContent=formatBytes(e.file.size);$('source-label').textContent=video?'ORIGINAL':'SOURCE · SDR';
 if(e.sourcePreview){showMedia('source-media',e.sourcePreview,false,'Source reference decoded by WASM (1800 px maximum)');if(slots['source-media']?.node?.naturalWidth)$('source-caption').textContent=slots['source-media'].node.naturalWidth+' × '+slots['source-media'].node.naturalHeight+' · SDR reference';}
 else if(needsRustPreview(e)&&e.sourceError){
  $('source-label').textContent='ORIGINAL · NATIVE';
  showMedia('source-media',e.file,false,'Original browser rendering; not a verified SDR comparison');
  const n=slots['source-media']?.node;
  $('source-caption').textContent=(n?.naturalWidth?n.naturalWidth+' × '+n.naturalHeight+' · ':'')+'Browser display only · not a comparison reference';
 }
 else if(!e.kind||e.kind==='unsupported'){placeholder('source-media','kind-'+e.id,e.kind?'Not supported':'Identifying file',e.kind?e.error:'Reading the file header to tell photo from video.');$('source-caption').textContent=e.kind?'Unsupported file':'Identifying…';}
 else if(needsRustPreview(e)){placeholder('source-media','rust-'+e.id,'Color-managed source','Decoding the same source pixels used by the encoder.');$('source-caption').textContent='SDR comparison reference';}
 else{showMedia('source-media',e.file,video,'Original '+e.file.name);const n=slots['source-media']?.node;if(n?.naturalWidth)$('source-caption').textContent=n.naturalWidth+' × '+n.naturalHeight;else if(n?.videoWidth)$('source-caption').textContent=n.videoWidth+' × '+n.videoHeight+' · '+n.duration.toFixed(1)+' s';else $('source-caption').textContent='Original file';}
 const retained=!r?.output&&!!r?.info?.skipped;$('result-label').textContent=retained?'ORIGINAL RETAINED':'ENCODED';const losses=!retained&&r?.info?.losses?.length?r.info.losses:null;$('result-notice').hidden=!retained&&!losses;$('result-notice').textContent=retained?'No new file — the original is kept unchanged. '+retainedReason(r.info):losses?'Warning: the new file has '+lossText(losses)+'. The original keeps it; check Info before saving.':'';
 if(retained){
  // Mirror the source pane: same bounded SDR reference, native rendering only if that reference failed.
  if(!video&&e.sourcePreview)showMedia('result-media',e.sourcePreview,false,'Original retained (unchanged) · SDR reference');
  else if(!video&&needsRustPreview(e)&&!e.sourceError)placeholder('result-media','retained-'+e.id,'Original retained','Preparing the same SDR reference as the source.');
  else showMedia('result-media',e.file,video,'Original retained (unchanged)');
  $('result-size').textContent=formatBytes(e.file.size);$('result-caption').textContent='Original retained · no new file';$('file-savings').textContent='0%';}
 else if(r?.output){showMedia('result-media',r.output,video,'Actual encoded result');$('result-size').textContent=formatBytes(r.output.size);$('result-caption').textContent=r.info.extension.toUpperCase()+' · '+r.info.width+' × '+r.info.height;const saving=100*(1-r.output.size/e.file.size);$('file-savings').textContent=(saving>=0?'−':'+')+Math.abs(saving).toFixed(1)+'%';}
 else{placeholder('result-media','output-'+e.id+'-'+previewMessage,active?'Working…':'No encoded preview',previewMessage||(video?'Press Preview to encode this clip.':'Adjust settings or wait for the preview.'));$('result-size').textContent='—';$('result-caption').textContent='Actual output will appear here';$('file-savings').textContent='—';}
 $('file-quality').textContent=!video&&r?.output&&qualityLabel(r.info)?qualityLabel(r.info):r?.info?.psnr!=null?r.info.psnr.toFixed(1)+' dB':r?.output&&video?'QP '+(r===e?e.config.videoQp:settings().videoQp):'—';
 const baseNote=r===e?(e.saveError||e.error||e.state):previewMessage||'Preview reflects current settings.';
 const gainNote=r?.info?.notes?.find(n=>n.startsWith('HDR gain map detected')||n.startsWith('HDR gain-map signaling')||n.startsWith('HDR-base JPEG'));
 $('preview-note').textContent=baseNote+(gainNote?' · '+(gainNote.startsWith('HDR-base JPEG')?'Approximate base-only rendering.':gainNote.startsWith('HDR gain-map signaling')?'Primary JPEG used; gain-map direction unavailable.':'SDR rendition; HDR enhancement omitted.'):'');
 $('download-selected').disabled=!e.output||r!==e||e.saving;
 $('preview').textContent=previewBusy?'Cancel preview':video?'Preview video':'Refresh preview';
}
function addFact(dl,k,v){dl.append(make('dt','',k),make('dd','',v??'Unavailable'));}
const AUDIT_TEXT={encoded:'New file encoded',retained_original:'Original retained',exact_samples:'Exact samples (decoded pixels identical)',exact_coefficients:'Exact JPEG (DCT coefficients identical)',perceptual_checked:'Lossy; every fidelity guard passed',lossless_prepared:'Lossless relative to the prepared image',not_verified:'Not verified'};
const SEARCH_TEXT={accepted:'Smallest tested passing candidate delivered',no_candidate_passed:'No tried quality passed every guard',not_smaller_than_source:'Passing candidate not smaller than the original',below_minimum_gain:'Passing candidate less than 5 % smaller than the baseline',not_attempted:'Not attempted'};
function renderAudit(root,a,e){
 root.append(make('h3','','Optimization'));const dl=make('dl');
 addFact(dl,'Decision',AUDIT_TEXT[a.decision]||a.decision);if(a.decision==='retained_original')addFact(dl,'Reason',a.reasonCode.replaceAll('_',' '));
 addFact(dl,'Method',a.method.replaceAll('_',' '));addFact(dl,'Verification',AUDIT_TEXT[a.qualityKind]||a.qualityKind);
 addFact(dl,'Source',a.sourceFormat+(a.sourceWidth?' · '+a.sourceWidth+' × '+a.sourceHeight:'')+(a.nativeBitDepth?' · '+a.nativeBitDepth+'-bit':''));
 if(a.actualJpegQuality!=null)addFact(dl,'JPEG quality used',String(a.actualJpegQuality)+(a.jpegSampling?' · '+(a.jpegSampling==='grayscale'?'grayscale':a.jpegSampling+' chroma'):''));
 if(a.acceptedBytes!=null)addFact(dl,'Accepted size',formatBytes(a.acceptedBytes)+' of '+formatBytes(a.sourceBytes));
 const sr=a.search,det=make('dl');
 if(sr){addFact(dl,'Search result',SEARCH_TEXT[sr.outcome]||sr.outcome);addFact(det,'JPEG search',sr.policyVersion+' · '+sr.jpegSearch+' · start q'+sr.startQuality+(sr.startQuality!==sr.selectedQuality?' (selected '+sr.selectedQuality+')':'')+' · floor q'+sr.qualityFloor+' · requested PSNR '+(sr.requestedMinPsnr>0?'≥ '+sr.requestedMinPsnr+' dB':'off'));
  if(sr.baselineBytes!=null)addFact(det,'Size comparison',sr.baseline+' '+formatBytes(sr.baselineBytes)+' vs best passing candidate '+(sr.bestBytes!=null?formatBytes(sr.bestBytes)+' (q'+sr.bestQuality+(sr.bestSampling&&sr.bestSampling!=='grayscale'?' '+sr.bestSampling:'')+', '+(sr.bestBytes<sr.baselineBytes?(100*(1-sr.bestBytes/sr.baselineBytes)).toFixed(1)+' % smaller':(100*(sr.bestBytes/sr.baselineBytes-1)).toFixed(1)+' % larger')+')':'none')+(sr.requiredSavingPct!=null?' · required saving ≥ '+sr.requiredSavingPct+' %':' · must be smaller'));
  const bm=sr.bestMetrics,att=(sr.trials||[]).filter(t=>t.psnr!=null&&isFinite(t.psnr)).sort((x,y)=>y.psnr-x.psnr)[0];
  if(bm)addFact(det,'Best passing fidelity',(bm.psnr!=null&&isFinite(bm.psnr)?'PSNR '+bm.psnr.toFixed(2)+' dB · ':'')+(bm.ssimMean!=null?'SSIM '+bm.ssimMean.toFixed(4)+' · ':'')+'max error '+bm.maxError);
  else if(att)addFact(det,'Best attempted fidelity','q'+att.quality+' · PSNR '+att.psnr.toFixed(2)+' dB'+(att.ssim!=null?' · SSIM '+att.ssim.toFixed(4):'')+' · rejected: '+att.detail);
  const th=sr.thresholds;if(th)addFact(det,'Active thresholds','PSNR ≥ '+(th.minPsnr>0?th.minPsnr+' dB':'off')+' · SSIM mean ≥ '+th.minSsimMean+', 1st-pct tile ≥ '+th.minTileSsimP1+', worst tile ≥ '+th.minTileSsim+' · p99 error ≤ '+th.maxP99Error+', max ≤ '+th.maxAbsError+' · tile RMSE p99 ≤ '+th.maxTileRmseP99+', worst ≤ '+th.maxTileRmse+' · edge ≤ '+th.maxEdgeError+', tile p99 ≤ '+th.maxTileEdgeErrorP99+', worst ≤ '+th.maxTileEdgeError+' · smooth RMSE ≤ '+th.maxSmoothRmse+', p99 ≤ '+th.maxSmoothRmseP99+(th.maxSmoothBlocking<1e9?' · blocking ≤ '+th.maxSmoothBlocking:'')+(th.maxDetailLoss<1e9?' · faint-detail loss ≤ '+th.maxDetailLoss+', dark regions ≤ '+th.maxDarkDetailLoss:''));}
 const trials=sr?.trials||a.trials;
 if(trials?.length){const ul=make('ul','trials');for(const t of trials)ul.append(make('li','','q'+t.quality+(t.sampling&&t.sampling!=='grayscale'?' '+t.sampling:'')+' · '+formatBytes(t.bytes)+(t.encoderBytes!=null&&t.encoderBytes!==t.bytes?' (encoder '+formatBytes(t.encoderBytes)+')':'')+(t.psnr!=null&&isFinite(t.psnr)?' · '+t.psnr.toFixed(2)+' dB':'')+(t.ssim!=null?' · SSIM '+t.ssim.toFixed(4):'')+(t.passed?' · ✓ all guards passed':' · ✗ '+t.detail)));const dd=make('dd');dd.append(ul);det.append(make('dt','','Quality trials'),dd);}
 if(a.metrics)addFact(dl,'Fidelity',(a.metrics.psnr!=null&&isFinite(a.metrics.psnr)?'PSNR '+a.metrics.psnr.toFixed(2)+' dB · ':'')+'SSIM '+a.metrics.ssimMean.toFixed(4)+' · max error '+a.metrics.maxError);
 addFact(dl,'Metadata',a.metadataStatus.replaceAll('_',' '));if(a.policyVersion)addFact(dl,'Policy',a.policyVersion);
 root.append(dl);if(det.childElementCount){const d=make('details');d.id='search-details';d.open=!!e?.searchDetailsOpen;d.addEventListener('toggle',()=>{if(e)e.searchDetailsOpen=d.open;});d.append(make('summary','','JPEG search details'),det);root.append(d);}if(a.limitations?.length){const ul=make('ul','warning');for(const n of a.limitations)ul.append(make('li','',n));root.append(ul);}
}
function renderInfo(){
 const root=$('file-info');root.replaceChildren();if(!selected){root.append(make('p','','Select a file to inspect its attributes.'));return;}
 const e=selected,r=currentResult(e),info=r?.info,meta=info?.metadata;
 let dl=make('dl');addFact(dl,'Original name',e.file.name);addFact(dl,'File size',formatBytes(e.file.size));addFact(dl,'Filesystem modified',fileDate(e.file)?new Date(e.file.lastModified).toLocaleString():'Unavailable');addFact(dl,'Filesystem creation','Not exposed by browser');root.append(dl);
 root.append(make('h3','','Embedded metadata'));
 dl=make('dl');
 if(meta){addFact(dl,'Capture time',meta.captureTime);addFact(dl,'Camera',meta.camera);addFact(dl,'EXIF',meta.exif);addFact(dl,'ICC profile',meta.icc);addFact(dl,'XMP',meta.xmp);addFact(dl,'Source GPS tags',meta.gps);if(meta.movieCreatedUnix!=null)addFact(dl,'Movie creation',new Date(Number(meta.movieCreatedUnix)*1000).toISOString());}
 else root.append(make('p','','Encode or preview the file to inspect supported embedded metadata.'));
 root.append(dl);if(info){root.append(make('h3','','Result'));dl=make('dl');addFact(dl,'Dimensions',info.width+' × '+info.height);addFact(dl,'Format',info.extension.toUpperCase());if(r.output)addFact(dl,'Output size',formatBytes(r.output.size));if(info.psnr!=null)addFact(dl,'RGB PSNR',info.psnr.toFixed(2)+' dB (not a visual guarantee)');root.append(dl);if(info.photoAudit)renderAudit(root,info.photoAudit,e);if(info.notes?.length){const ul=make('ul','warning');for(const n of info.notes)ul.append(make('li','',n));root.append(ul);}}
 if(e.name){root.append(make('h3','','Saved output'));dl=make('dl');addFact(dl,'Filename',e.name);addFact(dl,'Status',e.state);addFact(dl,'Original SHA-256',e.originalHash);addFact(dl,'Output SHA-256',e.hash);root.append(dl);}
 if(e.error||e.saveError)root.append(make('p','warning',e.error||e.saveError));
 root.append(make('p','description','Filesystem timestamps cannot be restored by a website, including WASM. Original modification time and hashes can be exported with Report.'));
}
function render(){
 renderQueue();renderComparison();renderInfo();const total=entries.reduce((n,e)=>n+e.file.size,0),done=entries.filter(e=>e.output),inDone=done.reduce((n,e)=>n+e.file.size,0),out=done.reduce((n,e)=>n+e.output.size,0);
 $('original-total').textContent=entries.length?formatBytes(total):'—';$('output-total').textContent=done.length?formatBytes(out):'—';$('saved-total').textContent=done.length?(inDone>=out?'':'−')+formatBytes(Math.abs(inDone-out)):'—';
 const conf=settings(),hasWork=entries.some(e=>eligible(e,conf)),hasSave=entries.some(needsSave);
 $('start').disabled=running||(!hasWork&&!hasSave);$('start').textContent=hasWork?(entries.length>1?'Compress all →':selected?.preview?.output?(conf.autoSave?'Save result →':'Use result →'):(conf.autoSave?'Compress & save →':'Compress →')):(hasSave?'Save / download →':'All done');
 $('cancel').hidden=!running;$('clear').disabled=running;$('report').disabled=!entries.some(e=>e.config);for(const id of ['add','welcome-add','folder','destination','preset','reset',...controls])$(id).disabled=running;for(const b of document.querySelectorAll('button[data-profile]'))b.disabled=running;
}
let previewClicked=-Infinity;
$('preview').onclick=()=>{const now=performance.now();if(now-previewClicked<500)return;previewClicked=now;if(previewBusy){clearPreviewJob();previewMessage='Preview cancelled.';selected.autoPreviewBlocked=true;selected.previewError=previewMessage;render();restartIdle();}else if(selected){selected.autoPreviewBlocked=false;selected.previewError=null;selected.sourceError=null;selected.preview=null;if(selected.committedKey===mediaKey(selected,settings())&&selected.info){if(needsRustPreview(selected)){selected.sourcePreview=null;sourceOnly(selected);}else render();}else preview(selected);}};
$('download-selected').onclick=()=>{if(selected?.output){downloadEntry(selected);if(!selected.mediaWritten&&!selected.dir&&!dest)selected.state='Downloaded';render();}};
for(const b of document.querySelectorAll('button[data-view]'))b.onclick=()=>{for(const x of document.querySelectorAll('button[data-view]'))if(x.tagName==='BUTTON')x.setAttribute('aria-pressed',String(x===b));$('stage').dataset.view=b.dataset.view;};
$('zoom').onclick=()=>{nativeZoom=!nativeZoom;$('stage').classList.toggle('native',nativeZoom);$('zoom').setAttribute('aria-pressed',String(nativeZoom));};
for(const id of ['source-media','result-media'])$(id).addEventListener('scroll',()=>{
 if(!nativeZoom)return;const a=$(id),b=$(id==='source-media'?'result-media':'source-media');
 const nx=a.scrollWidth-a.clientWidth,ny=a.scrollHeight-a.clientHeight;
 if(nx>0){const x=a.scrollLeft/nx*(b.scrollWidth-b.clientWidth);if(Math.abs(b.scrollLeft-x)>2)b.scrollLeft=x;}
 if(ny>0){const y=a.scrollTop/ny*(b.scrollHeight-b.clientHeight);if(Math.abs(b.scrollTop-y)>2)b.scrollTop=y;}
});
$('sync').onclick=()=>{sync=!sync;$('sync').setAttribute('aria-pressed',String(sync));};
for(const b of document.querySelectorAll('[data-tab]'))b.onclick=()=>{for(const x of document.querySelectorAll('[data-tab]'))x.setAttribute('aria-pressed',String(x===b));$('quality-tab').hidden=b.dataset.tab!=='quality';$('file-tab').hidden=b.dataset.tab!=='file';};
// On narrow screens the inspector is a modal drawer: background is inert and a scrim closes it.
const drawerQuery=matchMedia('(max-width:900px)');
function settingsOpen(on){
 const modal=on&&drawerQuery.matches,inspector=$('inspector');
 inspector.classList.toggle('open',on);$('settings-toggle').setAttribute('aria-expanded',String(on));
 if(modal){inspector.setAttribute('role','dialog');inspector.setAttribute('aria-modal','true');}else{inspector.removeAttribute('role');inspector.removeAttribute('aria-modal');}
 for(const el of document.querySelectorAll('.toolbar,.library,.workbench,.bottom-bar,.micro-footer'))el.inert=modal;
 $('scrim').hidden=!modal;
 if(on)$('close-settings').focus();else $('settings-toggle').focus();
}
$('scrim').onclick=()=>settingsOpen(false);
drawerQuery.addEventListener('change',()=>{if(!$('inspector').classList.contains('open'))return;settingsOpen(false);if(!drawerQuery.matches)$('add').focus();});
// Keep Tab inside the modal drawer (inert removes the background, not the browser chrome).
$('inspector').addEventListener('keydown',e=>{
 if(e.key!=='Tab'||$('inspector').getAttribute('aria-modal')!=='true')return;
 const items=[...$('inspector').querySelectorAll('button,select,input,summary,a[href],[tabindex]:not([tabindex="-1"])')].filter(x=>!x.disabled&&x.getClientRects().length);
 if(!items.length)return;const first=items[0],last=items[items.length-1];
 if(e.shiftKey&&document.activeElement===first){e.preventDefault();last.focus();}
 else if(!e.shiftKey&&document.activeElement===last){e.preventDefault();first.focus();}
});
$('settings-toggle').onclick=()=>settingsOpen(!$('inspector').classList.contains('open'));$('close-settings').onclick=()=>settingsOpen(false);document.addEventListener('keydown',e=>{if(e.key==='Escape'&&$('inspector').classList.contains('open'))settingsOpen(false);});
// Status line after a batch: failures and unsupported files stay visible
// there, because on phones the per-file note and the Info tab are easy to
// miss. `processed` are the files this batch tried to convert; unsupported
// files in the queue are never converted and are reported with them.
function batchProblems(processed){
 const failed=processed.filter(e=>e.kind!=='unsupported'&&['Error','Timed out'].includes(e.state));
 const refused=entries.filter(e=>e.kind==='unsupported');
 const first=failed[0]||refused[0];if(!first)return null;
 const reason=first.file.name+': '+(first.error||KIND_ERROR+'.');
 if(failed.length+refused.length===1&&entries.length===1)return reason;
 const tried=processed.filter(e=>e.kind!=='unsupported').length;
 return [failed.length?failed.length+' of '+tried+' file(s) failed':'',refused.length?refused.length+' file(s) not supported':''].filter(Boolean).join('; ')+'. '+reason;
}
$('start').onclick=async()=>{
 if(running)return;const conf=settings();if(!valid(conf)){msg('Invalid bitrate.');return;}
 clearPreviewJob();running=true;cancelling=false;render();
 // Identify new files first, so an unsupported one is never counted as pending work.
 for(const e of entries){if(e.kind||cancelling)continue;try{await classify(e);}catch(err){e.error='Could not identify the file: '+(err.message||err);e.state='Error';}}
 closeChannel();render();
 const pending=entries.filter(e=>eligible(e,conf));const singleDownload=entries.length===1&&pending.length===1&&conf.autoSave&&!pending[0].dir&&!dest;
 if(!pending.length){for(const e of entries.filter(needsSave)){if(cancelling)break;await save(e,true);}running=false;render();const problems=cancelling?null:batchProblems([]);if(problems)msg(problems);return;}
 for(const e of pending){
  if(cancelling)break;if(retainedBytes()>400*1024*1024){msg('Output memory limit reached. Save and remove completed files before resuming.');break;}
  if(!e.kind){try{await classify(e);}catch(err){e.error='Could not identify the file: '+(err.message||err);e.state=cancelling?'Cancelled':'Error';closeChannel();render();continue;}}
  if(e.kind==='unsupported'){render();continue;}
  const key=mediaKey(e,conf),cached=e.preview?.key===key?e.preview:null;
  e.config={...conf};e.autoPreviewBlocked=false;e.previewError=null;e.error=null;e.saveError=null;e.state='Processing';e.info=null;e.output=null;e.name=null;e.mediaWritten=false;e.committedKey=null;render();msg('Processing '+e.file.name+' locally.');
  try{let result=cached;
   if(!result){const raw=await request(e,conf,'convert',m=>{if(selected===e){if(m.output)e.sourcePreview=new Blob([m.output],{type:'image/png'});else e.sourceError=m.error;renderComparison();}});result=outcome(raw,key);}
   if(cancelling)throw Error('Cancelled');
   e.info=result.info;e.originalHash=result.originalHash;e.hash=result.hash;e.output=result.output;e.preview=null;learn(e,result.info);e.committedKey=mediaKey(e,conf);
   if(e.info.skipped)e.state='Original retained';else{e.name=nameFor(e);e.state='Ready to save';
    // A result missing content of the original (audio, animation, images) is never saved automatically.
    if(e.info.losses?.length){e.state='Review: '+lossText(e.info.losses);msg(e.file.name+': the new file has '+lossText(e.info.losses)+'. Not saved automatically; check Info, then save it yourself if acceptable.');}
    else if(e.config.autoSave&&(e.dir||dest))await save(e);else if(singleDownload){downloadEntry(e);e.state='Downloaded';}}
  }catch(err){e.error=String(err.message||err);e.state=cancelling?'Cancelled':e.error.startsWith('Timed out')?'Timed out':'Error';e.preview=null;e.autoPreviewBlocked=true;e.previewError=e.error;if(!e.sourcePreview)e.sourceError=e.error;if(!cancelling)msg(e.file.name+': '+e.error);}
  finally{closeChannel();$('preview-elapsed').hidden=true;render();}
 }
 running=false;previewMessage='';render();msg(cancelling?'Batch cancelled. Completed files are available.':retainedBytes()>400*1024*1024?'Output memory budget reached. Save and remove completed files.':batchProblems(pending)||'Batch finished. Review file info and quality.');restartIdle();schedulePreview();
};
$('cancel').onclick=()=>{cancelling=true;closeChannel('Cancelled by user');msg('Cancelling after any active file write…');};
$('clear').onclick=()=>{if(!running&&!entries.some(e=>e.saving)){clearPreviewJob();entries=[];select(null);render();msg('Workspace cleared. Saved files are unaffected.');restartIdle();}};
$('report').onclick=()=>download(jsonBlob(entries.filter(e=>e.config).map(provenance)),'medafold_report_'+new Date().toISOString().slice(0,10)+'.json');
window.addEventListener('beforeunload',e=>{if(running||entries.some(x=>needsSave(x)||x.saving)){e.preventDefault();e.returnValue='';}});
// L. Web Crypto, workers and the service worker require a secure context.
if(!SECURE){engineStatus('failed','Secure context required');msg(INSECURE_MESSAGE);}
else restartIdle();
render();
// The service worker is rooted at the site, not the immutable release folder.
if('serviceWorker'in navigator){
 const sw=navigator.serviceWorker;
 const offline=$('offline');
 let probeEpoch=0;
 async function checkOffline(worker){
  const epoch=++probeEpoch;
  if(!worker){offline.textContent='Offline assets installing';return;}
  const revision=await new Promise(resolve=>{
   const port=new MessageChannel();
   const finish=value=>{clearTimeout(timer);port.port1.close();resolve(value);};
   const timer=setTimeout(()=>finish(null),1800);
   port.port1.onmessage=e=>finish(e.data?.revision||null);
   try{worker.postMessage({type:'medafold-release'},[port.port2]);}
   catch{finish(null);}
  });
  if(epoch!==probeEpoch)return;
  if(revision===ENGINE_BUILD){
   offline.textContent='Offline assets installed';
   offline.title='Verified release '+revision;
  }else if(revision){
   offline.textContent='New release installed · reload when finished';
   offline.title='Finish or save current work before refreshing. Your files are not stored by Medafold.';
  }else{
   offline.textContent='Offline update pending · keep online';
   offline.title='Waiting for the verified release to install.';
  }
 }
 sw.addEventListener('controllerchange',()=>checkOffline(sw.controller));
 sw.register('./sw.js',{updateViaCache:'none'}).then(async registration=>{
  const watch=w=>w?.addEventListener('statechange',()=>{if(w.state==='redundant'&&!sw.controller){offline.textContent='Offline install failed · reload online';offline.title='The release could not be verified and cached. The app still works while online.';}});
  watch(registration.installing);registration.addEventListener('updatefound',()=>watch(registration.installing));
  if(navigator.onLine)registration.update().catch(()=>{});
  await sw.ready;
  checkOffline(sw.controller||registration.active);
 }).catch(()=>{offline.textContent='Offline install unavailable';});
}else $('offline').textContent='Offline install unsupported';
