const RELEASE_ID="41eece4195585bb6afc1d9caf3761cdc";
const ASSET_HASHES={"./guide.html":"0f66831ceb71476e9739b7b6d7c557c3f9a2fa828a28a5294bb8e46fd8c62f83","./icon.svg":"18186fa147b1c3f79305f3b41222cb3f058b9c3588ef0ce647d2e0f7e23a9715","./index.html":"834ccb10357d9099cc6536a971b2cb8cef9a8bac7944b8e0c80c8967ed9a6226","./manifest.webmanifest":"b129b3723482297b6ac110dc301d438cd9160a248be54ffeb93c7b736077fe89","./release.json":"5c3c776ff792080706c13e11a66663b94c93f3a9f4848a0d4bc14c62b33e6a81","./releases/41eece4195585bb6afc1d9caf3761cdc/app.js":"70c203764ca299f7d5b743c25c4308083bea5023482247dc1dd638fac55397d5","./releases/41eece4195585bb6afc1d9caf3761cdc/pkg/medafold.js":"3b2b8054b27fc3ebb0a1883568bdb7831ef61717364e53b0601ae1051ea698c8","./releases/41eece4195585bb6afc1d9caf3761cdc/pkg/medafold_bg.wasm":"639938946a888872bbfe7d5bdf5e1c08a1c81e0c6cd43a6006b1836f68221739","./releases/41eece4195585bb6afc1d9caf3761cdc/style.css":"a7c817a01d1341e87e4cc347eca6e77f5e0c0d430a3c739c8cfe000967833ddb","./releases/41eece4195585bb6afc1d9caf3761cdc/worker.js":"859e5473931e41a9824e014a884e03a2442f198aa87dbfd6d61cb58a0fac0dd9"};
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
