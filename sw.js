const RELEASE_ID="43485df6cb55a5998be1ba71af718b24";
const ASSET_HASHES={"./guide.html":"79c099288761777b0ca5ccd2145bb79d91b0e1b6cda3408364ade06f302c6ad7","./icon.svg":"18186fa147b1c3f79305f3b41222cb3f058b9c3588ef0ce647d2e0f7e23a9715","./index.html":"d4c5b0999e11973be32f9c69691c791465f1b71427788f62a1a7119ec8c89d92","./manifest.webmanifest":"b129b3723482297b6ac110dc301d438cd9160a248be54ffeb93c7b736077fe89","./release.json":"841e3ae0ad25ace1896f652c1f8b42c0a88e3bab6370db3123bd33cfea8ca0ef","./releases/43485df6cb55a5998be1ba71af718b24/app.js":"e7136d5e6e39466ba9466bc5d25b25d2240ceea4c4fa0101647b4862f1be4784","./releases/43485df6cb55a5998be1ba71af718b24/pkg/medafold.js":"3b2b8054b27fc3ebb0a1883568bdb7831ef61717364e53b0601ae1051ea698c8","./releases/43485df6cb55a5998be1ba71af718b24/pkg/medafold_bg.wasm":"1ded3346d2cf51c65e8e881129ae405febb8bad7219ea5a89e25288571b318f9","./releases/43485df6cb55a5998be1ba71af718b24/style.css":"d26fba5b4ede0819694f33f62595b1f8b2b4e99182b65795c7f234bccb43af82","./releases/43485df6cb55a5998be1ba71af718b24/worker.js":"fb93df43c5d6907b43dabea66aaaa3d3c0565ebd0f0d759cd9ecb73f2b997737"};
// RELEASE_ID and ASSET_HASHES are embedded by scripts/release.py.
// Only application assets are cached; user documents are never cached.
const CACHE='medafold-release-'+RELEASE_ID;
const SCOPE=self.registration.scope;
const URLS=new Map(Object.entries(ASSET_HASHES).map(([path,hash])=>[new URL(path,SCOPE).href,hash]));
const hex=buffer=>Array.from(new Uint8Array(buffer),b=>b.toString(16).padStart(2,'0')).join('');

self.addEventListener('install',event=>event.waitUntil((async()=>{
 const cache=await caches.open(CACHE);
 try{
  // Bypass the ordinary HTTP cache, validate every byte before activation.
  // Sequential validation limits memory use, particularly on mobile.
  for(const [url,expected] of URLS){
   const response=await fetch(url,{cache:'no-store',credentials:'same-origin'});
   if(!response.ok||response.redirected)throw Error('Release asset unavailable: '+url);
   const actual=hex(await crypto.subtle.digest('SHA-256',await response.clone().arrayBuffer()));
   if(actual!==expected)throw Error('Release integrity mismatch: '+url);
   await cache.put(url,response);
  }
 }catch(error){await caches.delete(CACHE);throw error;}
 await self.skipWaiting();
})()));

self.addEventListener('activate',event=>event.waitUntil((async()=>{
 // Preserve a bounded number of previous releases for already-open tabs.
 // Versioned paths cannot select bytes belonging to a different release.
 const old=(await caches.keys()).filter(k=>k.startsWith('medafold-')&&k!==CACHE);
 for(const key of old.slice(0,Math.max(0,old.length-2)))await caches.delete(key);
 await self.clients.claim();
})()));

self.addEventListener('message',event=>{
 if(event.data?.type==='medafold-release'&&event.ports[0])
  event.ports[0].postMessage({revision:RELEASE_ID});
});

self.addEventListener('fetch',event=>{
 const request=event.request;
 if(request.method!=='GET'||!request.url.startsWith(SCOPE))return;
 const url=new URL(request.url);
 if(request.mode==='navigate'){
  const local=url.pathname.endsWith('/guide.html')?'./guide.html':'./index.html';
  event.respondWith((async()=>{
   const cache=await caches.open(CACHE);
   return await cache.match(new URL(local,SCOPE).href)||fetch(request,{cache:'no-store'});
  })());return;
 }
 // Current release assets are served only from their verified bundle.
 if(URLS.has(url.href)){
  event.respondWith((async()=>{
   const cached=await (await caches.open(CACHE)).match(request);
   if(cached)return cached;
   // Cache storage can be evicted. Validate an online recovery before serving.
   const response=await fetch(request,{cache:'no-store'});
   if(!response.ok||response.redirected||hex(await crypto.subtle.digest('SHA-256',await response.clone().arrayBuffer()))!==URLS.get(url.href))
    return new Response('Medafold release unavailable. Reload online.',{status:503});
   return response;
  })());return;
 }
 // Explicitly versioned requests from a tab opened before a release update
 // may use their old verified cache. On a miss fetch the exact immutable URL.
 const path=url.href.slice(SCOPE.length);
 if(path.startsWith('releases/')||/^(app\.js|worker\.js|pkg\/[^?]+)$/.test(path)){
  event.respondWith((async()=>{
   const keys=(await caches.keys()).filter(k=>k.startsWith('medafold-')&&k!==CACHE).reverse();
   for(const key of keys){const cached=await (await caches.open(key)).match(request);if(cached)return cached;}
   return fetch(request,{cache:'no-store'});
  })());
 }
});
