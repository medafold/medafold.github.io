// Generated asset manifest is written by scripts/build.sh. Cache contains only
// application assets, never user media or job data.
importScripts('./assets.js');
const CACHE='mediafold-'+self.BUILD_ID;
const URLS=self.ASSETS.map(p=>new URL(p,self.registration.scope).href);
self.addEventListener('install',event=>event.waitUntil((async()=>{
 const cache=await caches.open(CACHE);
 await cache.addAll(URLS);
 await self.skipWaiting();
})()));
self.addEventListener('activate',event=>event.waitUntil((async()=>{
 for(const key of await caches.keys())if(key.startsWith('mediafold-')&&key!==CACHE)await caches.delete(key);
 await self.clients.claim();
})()));
self.addEventListener('fetch',event=>{
 if(event.request.method!=='GET')return;
 const url=new URL(event.request.url);
 if(!url.href.startsWith(self.registration.scope))return;
 if(event.request.mode==='navigate'){event.respondWith((async()=>{
  const cache=await caches.open(CACHE);
  const path=url.pathname.endsWith('guide.html')?'./guide.html':'./index.html';
  return (await cache.match(new URL(path,self.registration.scope).href))||fetch(event.request);
 })());return;}
 if(URLS.includes(url.href))event.respondWith((async()=>{
 const cache=await caches.open(CACHE);return (await cache.match(event.request))||fetch(event.request);
 })());
});
