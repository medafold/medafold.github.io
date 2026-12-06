const RELEASE_ID="470b28622c0b717c07a6c0e69d1b4e8d";
const ASSET_HASHES={"./guide.html":"8bf93aab809fb8b7df4ef98c6fbc8701bc471cd1075429a5e6070a100e8ae461","./icon.svg":"18186fa147b1c3f79305f3b41222cb3f058b9c3588ef0ce647d2e0f7e23a9715","./index.html":"3b6da9727b67ec789e51abe53c1b9f3f906021183b276e85fa75b41eb9af1462","./manifest.webmanifest":"b129b3723482297b6ac110dc301d438cd9160a248be54ffeb93c7b736077fe89","./release.json":"2dbfe24f4edf09b1401d2fbbc3981df1db163878b5d745f949c50ca948ec0887","./releases/470b28622c0b717c07a6c0e69d1b4e8d/app.js":"56d272cff9c23840f9db2e3a1fac66f9ffdce0c03e239a6c029b51b1315caf15","./releases/470b28622c0b717c07a6c0e69d1b4e8d/pkg/medafold.js":"3b2b8054b27fc3ebb0a1883568bdb7831ef61717364e53b0601ae1051ea698c8","./releases/470b28622c0b717c07a6c0e69d1b4e8d/pkg/medafold_bg.wasm":"95907386960d00e8f331f05c7c2a1fa3411bc0572da734ca88bd63be76ee9d3f","./releases/470b28622c0b717c07a6c0e69d1b4e8d/style.css":"ae74a8e54dee50265abce1548a2eb6ad70bddcdcc3bd702fc89be9ac983007e9","./releases/470b28622c0b717c07a6c0e69d1b4e8d/worker.js":"15c08ab48a9e66d9c02935ceb0230a08eb8a2a8432ec8cbe9915418206a7fdec"};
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
