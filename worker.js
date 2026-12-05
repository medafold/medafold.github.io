// Rust/WASM performs all media algorithms. The worker owns byte transport and hashes.
import init,{convert,preview_photo} from './pkg/medafold.js';
const ready=init();
ready.then(()=>postMessage({type:'ready'})).catch(e=>postMessage({type:'fatal',error:String(e)}));
const sha256=async bytes=>Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256',bytes)),x=>x.toString(16).padStart(2,'0')).join('');
self.onmessage=async ({data:m})=>{
 if(!['preview','convert','source'].includes(m.type))return;
 let result;
 try{
  await ready;
  const bytes=new Uint8Array(await m.file.arrayBuffer());
  if(m.source||m.type==='source'){
   try{const output=preview_photo(bytes,m.file.name,m.settings);postMessage({type:'source',id:m.id,output},[output.buffer]);}
   catch(err){postMessage({type:'source',id:m.id,error:String(err)});}
  }
  if(m.type==='source'){postMessage({type:'result',id:m.id});return;}
  const originalHash=await sha256(bytes);
  result=convert(bytes,m.file.name,m.settings);
  const info=result.info(),output=result.take_bytes(),hash=output.length?await sha256(output):null;
  postMessage({type:'result',id:m.id,info,originalHash,hash,output},[output.buffer]);
 }catch(e){postMessage({type:'error',id:m.id,error:String(e)});}
 finally{result?.free();}
};
