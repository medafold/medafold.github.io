// Deterministic tests of actual app.js watchdog, no media codec or browser required.
import fs from 'node:fs';
import vm from 'node:vm';
import assert from 'node:assert/strict';
const app=fs.readFileSync(new URL('../web/app.js',import.meta.url),'utf8');
const code=app.slice(app.indexOf('const STARTUP_TIMEOUT_MS'),app.indexOf('function restartIdle'));
let now=0,workers=[],intervals=new Map(),timers=new Map(),serial=0,nextRevision='test-release';
const ctx=vm.createContext({
 performance:{now:()=>now}, setInterval:f=>{intervals.set(++serial,f);return serial;},clearInterval:i=>intervals.delete(i),
 setTimeout:f=>{timers.set(++serial,f);return serial;},clearTimeout:i=>timers.delete(i),
 Worker:class{
  constructor(){workers.push(this);queueMicrotask(()=>this.onmessage({data:{type:'ready',revision:nextRevision}}));}
  terminate(){this.terminated=true;}
  postMessage(m){this.job=m;this.emit('progress',{stage:'Encoding JPG'});}
  emit(type,extra={}){this.onmessage({data:{type,id:this.job.id,...extra}});}
 },
 SECURE:true,ENGINE_BUILD:'test-release',WORKER_URL:'./worker.js',channel:null,ready:false,requestId:0,running:false,selected:null,
 isVideo:e=>e.video===true,needsRustPreview:()=>true,engineStatus(){},render(){},renderComparison(){},msg(){},$:()=>({hidden:false})
});
vm.runInContext(code,ctx);
const start=async (minutes=0,type='preview',video=false)=>{
 const promise=ctx.request({file:{name:'test.jpg',size:1},video},{timeBudget:minutes},type);
 promise.catch(()=>{});
 await new Promise(r=>setImmediate(r));
 return {promise,worker:workers.at(-1)};
};
const tick=()=>{for(const f of [...intervals.values()])f();};
let a=await start();
now=61_000;tick();assert.ok(!a.worker.terminated,'A silent codec must receive its full deadline');
now=179_999;tick();assert.ok(!a.worker.terminated);
now=180_000;tick();await assert.rejects(a.promise,/Timed out after 180 s/);
assert.equal(a.worker.terminated,true);assert.equal(intervals.size,0);
let b=await start(1);
now+=59_999;b.worker.emit('result',{output:new Uint8Array([1])});
assert.equal((await b.promise).output[0],1);
assert.ok(!b.worker.terminated);assert.equal(intervals.size,0);
let c=await start(1);
// Simulate a throttled timer: message arrives after deadline before next interval.
now+=60_001;c.worker.emit('result',{output:new Uint8Array([1])});
await assert.rejects(c.promise,/Timed out after 60 s/);
assert.equal(c.worker.terminated,true);assert.equal(intervals.size,0);
let d=await start(3);ctx.closeChannel('Cancelled by user');
await assert.rejects(d.promise,/Cancelled by user/);assert.equal(d.worker.terminated,true);
assert.equal(ctx.jobLimits({video:false},'convert',{timeBudget:0}),600_000);
assert.equal(ctx.jobLimits({video:true},'preview',{timeBudget:0}),1_800_000);
ctx.closeChannel();
nextRevision='obsolete-release';
let mismatch=await start();
await assert.rejects(mismatch.promise,/Engine release mismatch/);
assert.equal(mismatch.worker.terminated,true);
assert.equal(mismatch.worker.job,undefined,'Wrong release must never receive media bytes');
console.log('Release handshake, deadline, no idle cutoff, late result rejection, cancellation, and worker cleanup passed.');
