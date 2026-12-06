const RELEASE_ID="1295544247a131bbcf520fdd8247cabe";
const ASSET_HASHES={"./guide.html":"073b88359be92f82202fc69d0bf9ab5b393465c2cb861e078d50c4bbce9e4db1","./icon.svg":"18186fa147b1c3f79305f3b41222cb3f058b9c3588ef0ce647d2e0f7e23a9715","./index.html":"85cf39dc9e660d8dd1eb538d45368fb9480af40aad85f7233f30c5ffa20c9525","./manifest.webmanifest":"b129b3723482297b6ac110dc301d438cd9160a248be54ffeb93c7b736077fe89","./release.json":"53056f2bd11a8ba78ce3edf0124e9edbb32bfd76a6f35498eab976d835895fa3","./releases/1295544247a131bbcf520fdd8247cabe/app.js":"2b05e1a8b4b9622db106233ec39fd110e8c591ebf3e34144d8f49fa6417f3f3f","./releases/1295544247a131bbcf520fdd8247cabe/pkg/medafold.js":"20f424a67b9fae83d12e1c9a4ccbbb96bdedc845e67c8e3f6f39f746c99d2830","./releases/1295544247a131bbcf520fdd8247cabe/pkg/medafold_bg.wasm":"ef35fa786fc8324b04a445968f22e46cbd5cd4b4ec6daf7ebf8347fbca66f933","./releases/1295544247a131bbcf520fdd8247cabe/style.css":"ae74a8e54dee50265abce1548a2eb6ad70bddcdcc3bd702fc89be9ac983007e9","./releases/1295544247a131bbcf520fdd8247cabe/worker.js":"592660bd472c0d43fc004b69e55b294f292f6c407f2dc481a79085570f9990af"};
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
