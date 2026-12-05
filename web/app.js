// DOM, file permissions, and worker transport only. No media algorithms,
// network upload, telemetry or persistent user-data storage.
const $=id=>document.getElementById(id);
const controls=['photoFormat','jpegQuality','photoMaxEdge','minPsnr','preserveMetadata','skipLarger','allowColorLoss','videoQp','videoMaxEdge','videoPreset','videoBitrate','sidecar','autoSave','suffix'];
const profiles={quality:[94,0,38,20,0,'balanced'],balanced:[90,2560,35,24,1920,'balanced'],compact:[84,1920,30,29,1280,'fast']};
let entries=[],dest=null,active=null,worker=null,ready=false,running=false,cancelling=false,sequence=0;
const retainedBytes=()=>entries.reduce((n,e)=>n+(e.output?.size||0),0);
const fileSupported=f=>/\.(heic|heif|hif|jpe?g|png|webp|tiff?|mp4|mov|m4v)$/i.test(f.name);
const formatBytes=n=>n===0?'0 B':n>=1e9?(n/1e9).toFixed(2)+' GB':n>=1e6?(n/1e6).toFixed(2)+' MB':n>=1e3?(n/1e3).toFixed(1)+' KB':n+' B';
const msg=s=>{$('notice').textContent=s;};
const make=(tag,cl,txt)=>{const el=document.createElement(tag);if(cl)el.className=cl;if(txt!==undefined)el.textContent=txt;return el;};
const time=f=>new Date(f.lastModified).toISOString();
function settings(){return {photoFormat:$('photoFormat').value,jpegQuality:+$('jpegQuality').value,photoMaxEdge:+$('photoMaxEdge').value,minPsnr:+$('minPsnr').value,preserveMetadata:$('preserveMetadata').checked,skipLarger:$('skipLarger').checked,allowColorLoss:$('allowColorLoss').checked,videoQp:+$('videoQp').value,videoMaxEdge:+$('videoMaxEdge').value,videoPreset:$('videoPreset').value,videoBitrate:Math.round(+$('videoBitrate').value*1e6),sidecar:$('sidecar').checked,autoSave:$('autoSave').checked,suffix:$('suffix').value};}
function showValues(){$('jpegValue').textContent=$('jpegQuality').value;$('psnrValue').textContent=$('minPsnr').value==='0'?'Off':$('minPsnr').value+' dB';$('qpValue').textContent=$('videoQp').value;}
function profile(name){const p=profiles[name];if(!p)return;['jpegQuality','photoMaxEdge','minPsnr','videoQp','videoMaxEdge','videoPreset'].forEach((k,i)=>$(k).value=p[i]);$('photoFormat').value='auto';$('videoBitrate').value='0';showValues();}
$('preset').addEventListener('change',()=>profile($('preset').value));
controls.forEach(k=>$(k).addEventListener('input',()=>{$('preset').value='custom';showValues();}));
$('reset').onclick=()=>{$('preset').value='quality';profile('quality');for(const k of ['preserveMetadata','skipLarger','sidecar','autoSave'])$(k).checked=true;$('allowColorLoss').checked=false;$('suffix').value='_fold';};
function addFiles(files,dir=null){if(running){msg('Finish or cancel the current batch before adding files.');return;}let rejected=0;for(const f of files){if(!fileSupported(f)){rejected++;continue;}if(entries.length>=100){rejected++;continue;}entries.push({id:++sequence,file:f,dir,state:'Queued',info:null,output:null});}render();msg(rejected?rejected+' unsupported or excess file(s) skipped. Maximum 100 per batch.':'Ready to compress.');}
$('add').onclick=e=>{e.stopPropagation();$('files').click();};
$('files').onchange=e=>{addFiles(e.target.files);e.target.value='';};
$('drop').onclick=e=>{if(e.target.closest('button'))return;$('files').click();};
$('drop').onkeydown=e=>{if(e.target===$('drop')&&['Enter',' '].includes(e.key)){e.preventDefault();$('files').click();}};
for(const ev of ['dragenter','dragover'])$('drop').addEventListener(ev,e=>{e.preventDefault();$('drop').classList.add('drag');});
$('drop').addEventListener('dragleave',()=> $('drop').classList.remove('drag'));
$('drop').addEventListener('drop',async e=>{e.preventDefault();$('drop').classList.remove('drag');if(running)return;
 const items=Array.from(e.dataTransfer.items||[]);const fallback=Array.from(e.dataTransfer.files);const handles=await Promise.all(items.map(i=>i.getAsFileSystemHandle?.().catch(()=>null)||null));
 if(handles.some(h=>h?.kind==='directory')){for(const h of handles.filter(h=>h?.kind==='directory')){try{await scanFolder(h);}catch(err){msg(String(err));}}const others=handles.filter(h=>h?.kind==='file');addFiles(await Promise.all(others.map(h=>h.getFile())));}
 else addFiles(fallback);
});
async function scanFolder(dir){const files=[];for await(const entry of dir.values()){if(entry.kind==='file'){const f=await entry.getFile();if(fileSupported(f))files.push(f);}if(files.length>=100)break;}addFiles(files,dir);msg('Folder files queued. Grant write access with Change if required; otherwise download results.');}
function updateDestination(){ $('dest-label').textContent=dest?dest.name:'Downloads';$('dest-detail').textContent=dest?'Folder selected; unique filenames will be created.':'Choose the original folder to save beside your files.'; }
$('folder').onclick=async e=>{e.stopPropagation();if(!window.showDirectoryPicker){msg('This browser cannot write to source folders. Choose files and use Downloads instead.');return;}try{const d=await showDirectoryPicker({mode:'readwrite'});dest=d;updateDestination();await scanFolder(d);}catch(err){if(err.name!=='AbortError')msg('Folder unavailable: '+err.message);}};
$('destination').onclick=async()=>{if(!window.showDirectoryPicker){msg('Folder saving needs a supported desktop browser. Download buttons remain available.');return;}try{dest=await showDirectoryPicker({mode:'readwrite'});updateDestination();msg('Output folder selected.');}catch(err){if(err.name!=='AbortError')msg('Cannot access folder: '+err.message);}};
function nameFor(e){const stem=e.file.name.replace(/\.[^.]+$/,'').replace(/[<>:"/\\|?*\u0000-\u001f]/g,'_').slice(0,150).replace(/[. ]+$/,'')||'media';const suffix=e.config.suffix.replace(/[^A-Za-z0-9_-]/g,'').slice(0,32)||'_fold';return stem+suffix+'_'+crypto.randomUUID().slice(0,12)+'.'+e.info.extension;}
function download(blob,name){const url=URL.createObjectURL(blob);const a=make('a');a.href=url;a.download=name;document.body.append(a);a.click();a.remove();setTimeout(()=>URL.revokeObjectURL(url),30000);}
function provenance(e){return {version:'0.1.0',original:{name:e.file.name,size:e.file.size,lastModified:time(e.file),sha256:e.originalHash??null},output:{name:e.name??null,size:e.output?.size??null,sha256:e.hash??null},settings:e.config,result:e.info??null,status:e.state,error:e.error??null,filesystemTimestamps:'Browser cannot read creation time or restore modification time.'};}
const jsonBlob=v=>new Blob([JSON.stringify(v,null,2)],{type:'application/json'});
async function safeWrite(dir,filename,blob){ // random suffix + existence check, never intentionally open an existing file to truncate it
  try{await dir.getFileHandle(filename);throw Error('Output filename already exists; no file overwritten.');}catch(e){if(e.name!=='NotFoundError')throw e;}
  const h=await dir.getFileHandle(filename,{create:true});const w=await h.createWritable({keepExistingData:false});
  try{await w.write(blob);await w.close();}catch(e){await w.abort().catch(()=>{});throw e;}
}
async function save(e,interactive=false){if(e.saving||!e.output)return;e.saving=true;render();try{
 const dir=e.dir||dest;
 if(!dir){download(e.output,e.name);if(e.config.sidecar)download(jsonBlob(provenance(e)),e.name+'.json');e.state='Downloaded';return;}
 if(await dir.queryPermission({mode:'readwrite'})!=='granted'&&(!interactive||await dir.requestPermission({mode:'readwrite'})!=='granted'))throw Error('Folder write permission unavailable. Use Download or select output folder again.');
 if(!e.mediaWritten){await safeWrite(dir,e.name,e.output);e.mediaWritten=true;}
 e.state='Saved';if(e.config.sidecar&&!e.sidecarWritten){await safeWrite(dir,e.name+'.json',jsonBlob(provenance(e)));e.sidecarWritten=true;}
 }catch(err){e.saveError=String(err);e.state=e.mediaWritten?'Saved (sidecar failed)':'Ready to save';}
 finally{e.saving=false;render();}}
function render(){const q=$('queue');q.replaceChildren();$('empty').hidden=entries.length>0;$('count').textContent=entries.length;
 for(const e of entries){const item=make('article','item');const type=make('span','type',e.file.name.split('.').pop().toUpperCase().slice(0,5));const main=make('div');main.append(make('strong','',e.file.name));const desc=[formatBytes(e.file.size),e.info?.width?e.info.width+' × '+e.info.height:'',e.output? '→ '+formatBytes(e.output.size):'',e.info?.psnr!=null?e.info.psnr.toFixed(1)+' dB':''].filter(Boolean).join(' · ');main.append(make('small','',desc));
  if(e.state==='Processing'){const p=make('progress');p.setAttribute('aria-label','Encoding in progress');main.append(p);}
  if(e.name)main.append(make('small','',e.name));
  for(const note of [...(e.info?.notes||[]),e.error,e.saveError].filter(Boolean))main.append(make('small','warning',note));
  const actions=make('div','item-actions');actions.append(make('span','file-status '+(e.state==='Error'?'error':e.output?'good':''),e.saving?'Saving…':e.state));
  if(e.output&&!e.mediaWritten){const b=make('button','subtle','Save');b.disabled=e.saving;b.onclick=()=>save(e,true);actions.append(b);}
  if(e.output){const b=make('button','textbutton','Download');b.onclick=()=>{download(e.output,e.name);if(e.config.sidecar)download(jsonBlob(provenance(e)),e.name+'.json');};actions.append(b);}
  if(!running){const b=make('button','textbutton','Remove');b.onclick=()=>{entries=entries.filter(x=>x!==e);render();};actions.append(b);}
  item.append(type,main,actions);q.append(item);
 }
 const total=entries.reduce((n,e)=>n+e.file.size,0),done=entries.filter(e=>e.output),originalDone=done.reduce((n,e)=>n+e.file.size,0),out=done.reduce((n,e)=>n+e.output.size,0);
 $('original-total').textContent=entries.length?formatBytes(total):'—';$('output-total').textContent=done.length?formatBytes(out):'—';$('saved-total').textContent=done.length?(originalDone>=out?formatBytes(originalDone-out):'−'+formatBytes(out-originalDone)):'—';
 $('start').disabled=!ready||running||!entries.some(e=>['Queued','Error','Cancelled'].includes(e.state));$('cancel').disabled=!running;$('clear').disabled=running;$('report').disabled=!entries.some(e=>e.config);$('add').disabled=running;$('folder').disabled=running;$('destination').disabled=running;controls.forEach(k=>$(k).disabled=running);$('preset').disabled=running;$('reset').disabled=running;
}
function spawn(){return new Promise((resolve,reject)=>{ready=false;worker?.terminate();worker=new Worker('./worker.js',{type:'module'});const w=worker;w.onmessage=({data:m})=>{if(m.type==='ready'){ready=true;$('engine').className='status ready';$('engine').lastChild.textContent=' Engine ready';render();resolve();}
 else if(m.type==='fatal'){const error=Error(m.error);if(active)active.reject(error);else reject(error);}
 else if(active&&m.id===active.id){const a=active;active=null;m.type==='error'?a.reject(Error(m.error)):a.resolve(m);}};
 w.onerror=e=>{ready=false;const error=Error(e.message||'Worker stopped. This file may exceed device memory.');if(active){active.reject(error);active=null;}else reject(error);};
 });}
function processFile(e){return new Promise((resolve,reject)=>{active={id:e.id,resolve,reject};worker.postMessage({type:'convert',id:e.id,file:e.file,settings:e.config});});}
$('start').onclick=async()=>{if(running||!ready)return;const conf=settings();if(!Number.isFinite(conf.videoBitrate)||conf.videoBitrate<0||conf.videoBitrate>1e8){msg('Invalid video bitrate');return;}running=true;cancelling=false;render();
 for(const e of entries.filter(x=>['Queued','Error','Cancelled'].includes(x.state))){if(cancelling)break;if(retainedBytes()>400*1024*1024){msg('Output memory limit reached. Save and remove completed files before resuming.');break;}e.config={...conf};e.error=null;e.saveError=null;e.state='Processing';render();msg('Processing '+e.file.name+' locally. Video encoding can take several minutes.');
 try{if(!ready)await spawn();const r=await processFile(e);e.info=r.info;e.originalHash=r.originalHash;e.hash=r.hash;if(r.info.skipped){e.state='Skipped';}
 else{e.output=new Blob([r.output],{type:r.info.extension==='mp4'?'video/mp4':r.info.extension==='jpg'?'image/jpeg':'image/'+r.info.extension});e.name=nameFor(e);e.state='Ready to save';if(e.config.autoSave&&(e.dir||dest)&&!cancelling)await save(e);}}
 catch(err){e.state=cancelling?'Cancelled':'Error';e.error=String(err.message||err);}
 finally{if(!cancelling){worker?.terminate();ready=false;}render();}
 }
 running=false;render();msg(cancelling?'Batch cancelled; completed files remain available.':retainedBytes()>400*1024*1024?'Output memory budget reached. Save and remove completed files before continuing.':'Batch finished. Review any warnings before using converted files.');if(!ready)spawn().catch(engineError);
};
$('cancel').onclick=()=>{cancelling=true;if(active){const a=active;active=null;worker.terminate();ready=false;a.reject(Error('Cancelled by user.'));}msg('Cancelling after any active file write…');};
$('clear').onclick=()=>{if(!running){entries=[];render();msg('Queue cleared. Saved files are unaffected.');}};
$('report').onclick=()=>download(jsonBlob(entries.filter(e=>e.config).map(provenance)),'mediafold_report_'+new Date().toISOString().slice(0,10)+'.json');
function engineError(e){ready=false;$('engine').className='status failed';$('engine').lastChild.textContent=' Engine unavailable';msg('WASM engine could not load. Deploy the compiled package or check the connection for first load: '+e.message);render();}
spawn().catch(engineError);render();
if('serviceWorker'in navigator){navigator.serviceWorker.register('./sw.js').then(async()=>{await navigator.serviceWorker.ready;$('offline').textContent='Offline assets installed';}).catch(()=>{$('offline').textContent='Offline install unavailable';});}else $('offline').textContent='Offline install unsupported';
