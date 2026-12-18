const RELEASE_ID="9d64f458b52e143816409cad1883b780";
const ASSET_HASHES={"./guide.html":"eefeee80d504e9c33344cb62bfb7f26fc7d2a7a62f476714edb46931a9d0477e","./icon-180.png":"d9514caa3faabb3913fdd5aef16037711277758e1ba1d82103191bee680bdd59","./icon-192.png":"6b631ca7669c0be8b0836786c410406f10e60eb28da97465d4586bd959cdaf7a","./icon-512.png":"eb90c63031a7ecda0a85a01c1181ef62bad902249580bd09dcfc701c7765f482","./icon-maskable-512.png":"36faf5f076fa15d2fb1b232bdfd22e6ff85bab6490be08ceb8a41ee01b57123d","./icon.svg":"18186fa147b1c3f79305f3b41222cb3f058b9c3588ef0ce647d2e0f7e23a9715","./index.html":"a11dbb0bcf2f3184cd577fac4e660d49a9963e12138583794ac8fc65d6365b4e","./manifest.webmanifest":"b40364af61aa86f38714dbd8143b0e6853b82de1e099a378f53d5a7b729c93cb","./release.json":"1b4c727417773b4db0f4b5506ad7cbba017cf460cc2a6c205571c83265114f3d","./releases/9d64f458b52e143816409cad1883b780/app.js":"dc6c353a15c63afe9550338d3f420477032b6b15e4cf5e02873e340cf92d44fb","./releases/9d64f458b52e143816409cad1883b780/pkg/medafold.js":"5533057fe1e8d0267d17212c19ef01750852a26994f3baea8be49149332bec04","./releases/9d64f458b52e143816409cad1883b780/pkg/medafold_bg.wasm":"3cca89423087a65d1035ee7b6da56db3952b39da6cd33d5939f7279ce4b89553","./releases/9d64f458b52e143816409cad1883b780/pkg/medafold_simd_bg.wasm":"4c9dce2cb5e292b84eef3bc197e3c728b37393c30d121285111d593c9db36a6c","./releases/9d64f458b52e143816409cad1883b780/style.css":"94efcff2be86d74c3afac9fa2220bc3bac772d1160f299e665c1d7e0a8065c35","./releases/9d64f458b52e143816409cad1883b780/worker.js":"b7389e34a044a06f23b70c653995487d920469265540a3865f3d3e5912218664"};
// RELEASE_ID and ASSET_HASHES are embedded by scripts/release.py.
// Only application assets are cached; user documents are never cached.
const CACHE='medafold-release-'+RELEASE_ID;
const SCOPE=self.registration.scope;
const URLS=new Map(Object.entries(ASSET_HASHES).map(([path,hash])=>[new URL(path,SCOPE).href,hash]));
// Install time is recorded inside each release cache; Cache Storage key order is not specified.
const INSTALLED=new URL('./.medafold-installed',SCOPE).href;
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
  await cache.put(INSTALLED,new Response(String(Date.now())));
 }catch(error){await caches.delete(CACHE);throw error;}
 await self.skipWaiting();
})()));

self.addEventListener('activate',event=>event.waitUntil((async()=>{
 // Preserve a bounded number of previous releases for already-open tabs.
 // Versioned paths cannot select bytes belonging to a different release.
 const old=[];
 for(const key of (await caches.keys()).filter(k=>k.startsWith('medafold-')&&k!==CACHE)){
  const marker=await (await caches.open(key)).match(INSTALLED);
  old.push({key,time:Number(marker?await marker.text():0)||0});
 }
 old.sort((a,b)=>a.time-b.time);
 for(const {key} of old.slice(0,Math.max(0,old.length-2)))await caches.delete(key);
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
   // Re-fill an evicted entry so the next offline start works again.
   const copy=response.clone();
   event.waitUntil(caches.open(CACHE).then(c=>c.put(url.href,copy)).catch(()=>{}));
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
