// Error reporting of the actual worker.js and app.js code, without a browser:
// how engine failures are explained, how a worker that dies is reported, and
// what the status line says after a batch with failed or unsupported files.
import fs from 'node:fs';
import vm from 'node:vm';
import assert from 'node:assert/strict';
const slice=(file,from,to)=>{const t=fs.readFileSync(new URL('../web/'+file,import.meta.url),'utf8');const a=t.indexOf(from),b=t.indexOf(to,a);assert.ok(a>=0&&b>a,'markers in '+file);return t.slice(a,b);};

// Genuine WASM traps from tiny hand-assembled modules.
const trap=body=>{
 const code=[0,...body,0x0b];
 const bytes=new Uint8Array([0,0x61,0x73,0x6d,1,0,0,0, 1,4,1,0x60,0,0, 3,2,1,0, 7,5,1,1,0x66,0,0, 0x0a,code.length+2,1,code.length,...code]);
 try{new WebAssembly.Instance(new WebAssembly.Module(bytes)).exports.f();}catch(e){return e;}
 throw Error('no trap');
};
const unreachable=trap([0x00]);
const divideByZero=trap([0x41,1,0x41,0,0x6d,0x1a]);
assert.ok(unreachable instanceof WebAssembly.RuntimeError&&divideByZero instanceof WebAssembly.RuntimeError);

// worker.js: explain()
let failedBytes=0;
const w=vm.createContext({WebAssembly,RangeError,String,Math,Number,engine:{failed_allocation_bytes:()=>failedBytes}});
vm.runInContext('let wasm={memory:{buffer:{byteLength:900*1048576}}};'+slice('worker.js','// Failures arrive','self.onmessage=')+';globalThis.t={explain,setPanic:m=>{panicMessage=m;}};',w);
const {explain,setPanic}=w.t;
// A bare `unreachable` trap (as from these test modules) is not claimed to be memory exhaustion.
let m=explain(unreachable,'Encoding video');
assert.match(m,/^The engine stopped unexpectedly while encoding video/);assert.match(m,/possibly a memory limit/);
assert.doesNotMatch(m,/ran out of memory/);assert.ok(m.includes(unreachable.message),'original trap text kept');
// Confirmed: the engine's allocator recorded a failed allocation.
failedBytes=64*1048576;
m=explain(unreachable,'Encoding video');
assert.match(m,/^The engine ran out of memory while encoding video: 64 MiB more could not be allocated with 900 MiB of engine memory in use/);
assert.ok(m.includes(unreachable.message));
failedBytes=0;
m=explain(divideByZero,'Encoding video');
assert.match(m,/^Engine fault while encoding video/);assert.doesNotMatch(m,/memory/i);assert.ok(m.includes(divideByZero.message));
failedBytes=64*1048576;assert.match(explain(divideByZero,'Encoding video'),/^Engine fault/,'only an abort can follow a failed allocation');failedBytes=0;
setPanic('panicked at src/video.rs:1:2:\nindex out of bounds');
m=explain(unreachable,'Encoding video');
assert.match(m,/^Engine error while encoding video: panicked at src\/video.rs/);assert.doesNotMatch(m,/memory/);
setPanic(null);
assert.match(explain(new RangeError('Array buffer allocation failed'),'Reading source file'),/browser ran out of memory while reading source file/);
const unreadable=Object.assign(Error('The I/O read operation failed.'),{name:'NotReadableError'});
assert.match(explain(unreadable,'Reading source file'),/could not read the file.*NotReadableError: The I\/O read operation failed/);
assert.equal(explain(Error('Supported video range: 1–240 fps, up to 10 minutes.'),'Encoding video'),'Supported video range: 1–240 fps, up to 10 minutes.');

// app.js: a worker that fails to load is not reported as a memory problem;
// one that dies mid-task names the step.
let workers=[],statuses=[];
const a=vm.createContext({
 performance:{now:()=>0},setInterval:()=>1,clearInterval(){},setTimeout:()=>1,clearTimeout(){},
 Worker:class{constructor(){workers.push(this);}terminate(){this.terminated=true;}postMessage(m){this.job=m;}},
 SECURE:true,ENGINE_BUILD:'r',WORKER_URL:'./worker.js',channel:null,ready:false,requestId:0,running:false,selected:null,
 isVideo:()=>true,needsRustPreview:()=>false,engineStatus:(...s)=>statuses.push(s),render(){},renderComparison(){},msg(){},$:()=>({hidden:false})
});
vm.runInContext(slice('app.js','const STARTUP_TIMEOUT_MS','function restartIdle'),a);
const fail=async(promise)=>{try{await promise;}catch(e){return e.message;}assert.fail('expected a failure');};
let p=a.request({file:{name:'clip.mov'}},{timeBudget:0},'convert');
workers[0].onerror({message:''});
m=await fail(p);
assert.match(m,/could not start \(its script failed to load\)/);assert.doesNotMatch(m,/memory/i);
p=a.request({file:{name:'clip.mov'}},{timeBudget:0},'convert');
workers[1].onerror({message:'SyntaxError: Unexpected token'});
assert.match(await fail(p),/could not start: SyntaxError: Unexpected token/);
p=a.request({file:{name:'clip.mov'}},{timeBudget:0},'convert');
workers[2].onmessage({data:{type:'ready',revision:'r'}});await new Promise(r=>setImmediate(r));
workers[2].onmessage({data:{type:'progress',id:workers[2].job.id,stage:'Encoding video'}});
workers[2].onerror({message:''});
m=await fail(p);
assert.match(m,/worker stopped while encoding video without an error message; the browser may have ended it/);

// app.js: the status line after a batch.
const b=vm.createContext({KIND_ERROR:'Not a supported photo or video',entries:[]});
vm.runInContext(slice('app.js','function batchProblems','$(\'start\').onclick'),b);
const file=(name,extra)=>({file:{name},...extra});
const bad=file('notes',{kind:'unsupported',state:'Unsupported',error:'Unrecognized file content.'});
const good=file('a.jpg',{kind:'photo',state:'Ready to save'});
const broken=file('IMG_1.MOV',{kind:'video',state:'Error',error:'Supported video range: 1–240 fps, up to 10 minutes.'});
b.entries=[bad];assert.equal(b.batchProblems([]),'notes: Unrecognized file content.');
b.entries=[good,bad];assert.equal(b.batchProblems([good]),'1 file(s) not supported. notes: Unrecognized file content.');
b.entries=[broken];assert.equal(b.batchProblems([broken]),'IMG_1.MOV: Supported video range: 1–240 fps, up to 10 minutes.');
b.entries=[good,broken,bad];assert.equal(b.batchProblems([good,broken]),'1 of 2 file(s) failed; 1 file(s) not supported. IMG_1.MOV: Supported video range: 1–240 fps, up to 10 minutes.');
b.entries=[good];assert.equal(b.batchProblems([good]),null);
console.log('Engine error explanations (memory, panic, fault, unreadable file), worker load and crash reports, and batch failure summaries passed.');
