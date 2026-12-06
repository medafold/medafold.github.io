// Exercise the actual production service-worker body with deterministic Cache
// Storage, network and cryptographic verification; no browser is required.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';
import {webcrypto,createHash} from 'node:crypto';
const source=fs.readFileSync(new URL('../web/sw.js',import.meta.url),'utf8');
const root='https://test.invalid/';
const rel='a'.repeat(32);
const index='<script src="./releases/'+rel+'/app.js"></script>';
const app='current app';
const worker='current worker';
const wasm='current wasm';
const files=new Map([
 [root+'index.html',index],
 [root+'releases/'+rel+'/app.js',app],
 [root+'releases/'+rel+'/worker.js',worker],
 [root+'releases/'+rel+'/pkg/medafold_bg.wasm',wasm]
]);
const hashes=Object.fromEntries([...files].map(([url,body])=>['./'+url.slice(root.length),createHash('sha256').update(body).digest('hex')]));
const cacheData=new Map();
const requests=[];
let handlers={},claimed=0,skipped=0,network=true;
const key=request=>typeof request==='string'?request:request.url;
const caches={
 async open(name){
  if(!cacheData.has(name))cacheData.set(name,new Map());
  const map=cacheData.get(name);
  return {
   async put(url,res){map.set(key(url),res.clone());},
   async match(url){return map.get(key(url))?.clone();}
  };
 },
 async keys(){return [...cacheData.keys()];},
 async delete(name){return cacheData.delete(name);}
};
const context=vm.createContext({
 URL,Response,crypto:webcrypto,caches,Uint8Array,
 self:{registration:{scope:root},addEventListener:(name,fn)=>handlers[name]=fn,
       skipWaiting:async()=>skipped++,clients:{claim:async()=>claimed++}},
 fetch:async(request,options)=>{
  const url=key(request);requests.push({url,...options});
  if(!network)throw Error('offline');
  return files.has(url)?new Response(files.get(url)):new Response('missing',{status:404});
 }
});
vm.runInContext('const RELEASE_ID='+JSON.stringify(rel)+';const ASSET_HASHES='+JSON.stringify(hashes)+';\n'+source,context);
const lifecycle=type=>new Promise((resolve,reject)=>handlers[type]({waitUntil:p=>p.then(resolve,reject)}));
const background=[];
const fetchEvent=(url,mode='same-origin')=>new Promise((resolve,reject)=>{
 handlers.fetch({request:{url,method:'GET',mode},respondWith:p=>p.then(resolve,reject),waitUntil:p=>background.push(p)});
});
// Several older releases with recorded install times, created out of order:
// retention must keep the two most recent by install time, not key order.
const marker=root+'.medafold-installed';
for(const [name,time] of [['medafold-release-newer',3000],['medafold-release-oldest',1000]])
 await (await caches.open(name)).put(marker,new Response(String(time)));
const old=await caches.open('medafold-legacy');
await old.put(marker,new Response('2000'));
await old.put(root+'worker.js',new Response('obsolete worker'));
await old.put(root+'pkg/medafold_bg.wasm',new Response('obsolete wasm'));
const wasmURL=root+'releases/'+rel+'/pkg/medafold_bg.wasm';
// CDN supplies stale bytes during installation. Never activate this release.
files.set(wasmURL,'obsolete wasm');
await assert.rejects(lifecycle('install'),/Release integrity mismatch/);
assert.equal(skipped,0);
assert.ok(!cacheData.has('medafold-release-'+rel));
assert.ok(cacheData.has('medafold-legacy'));
// Exact bytes become available. Install atomically and keep old clients alive.
files.set(wasmURL,wasm);
await lifecycle('install');
await lifecycle('activate');
assert.equal(skipped,1);
assert.equal(claimed,1);
assert.deepEqual([...cacheData.keys()].filter(k=>k!=='medafold-release-'+rel).sort(),['medafold-legacy','medafold-release-newer'],
 'Activation keeps exactly the two most recently installed previous releases');
assert.ok(await (await caches.open('medafold-release-'+rel)).match(marker),'Install time is recorded');
let reported;handlers.message({data:{type:'medafold-release'},ports:[{postMessage:r=>reported=r.revision}]});
assert.equal(reported,rel);
assert.ok(requests.every(r=>r.cache==='no-store'));
network=false;
assert.equal(await (await fetchEvent(root,'navigate')).text(),index);
assert.equal(await (await fetchEvent(wasmURL)).text(),wasm);
assert.equal(await (await fetchEvent(root+'worker.js')).text(),'obsolete worker');
// A missing current cache entry must fail closed if an online stale response
// is received; never return unverified bytes to the new worker.
network=true;
cacheData.get('medafold-release-'+rel).delete(wasmURL);
files.set(wasmURL,'wrong engine');
assert.equal((await fetchEvent(wasmURL)).status,503);
files.set(wasmURL,wasm);
assert.equal(await (await fetchEvent(wasmURL)).text(),wasm);
await Promise.all(background);
// The verified online recovery re-fills the evicted entry, so the next start works offline.
network=false;
assert.equal(await (await fetchEvent(wasmURL)).text(),wasm);
console.log('Atomic install, stale CDN rejection, old/new isolation, ordered retention, offline navigation, recovery integrity and cache re-fill passed.');
