// Browser boundary only: media algorithms are entirely in the Rust module.
import init, {convert} from './pkg/mediafold.js';
let ready = init();
ready.then(()=>postMessage({type:'ready'})).catch(e=>postMessage({type:'fatal',error:String(e)}));
self.onmessage=async ({data:m})=>{
  if(m.type!=='convert')return;
  let result;
  try {
    await ready;
    const bytes=new Uint8Array(await m.file.arrayBuffer());
    const originalHash=Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256',bytes)),x=>x.toString(16).padStart(2,'0')).join('');
    result=convert(bytes,m.file.name,m.settings);
    const info=result.info();
    const output=result.take_bytes();
    const hash=output.length?Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256',output)),x=>x.toString(16).padStart(2,'0')).join(''):null;
    postMessage({type:'result',id:m.id,info,originalHash,hash,output},[output.buffer]);
  } catch(e) {postMessage({type:'error',id:m.id,error:String(e)});}
  finally {result?.free();}
};
