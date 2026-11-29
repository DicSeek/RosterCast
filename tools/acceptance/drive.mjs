import fs from 'node:fs';
const [command, ...args] = process.argv.slice(2);
const targets = await fetch(`http://127.0.0.1:${process.env.MR_GUI_CDP_PORT || 19223}/json/list`).then(r=>r.json());
if (command === 'targets') { console.log(JSON.stringify(targets,null,2)); process.exit(0); }
const target = targets.find(t=>t.type==='page' && !t.url.startsWith('devtools:'));
if (!target) throw new Error('No native WebView page');
const ws = new WebSocket(target.webSocketDebuggerUrl);
await new Promise((resolve,reject)=>{ws.onopen=resolve;ws.onerror=reject;});
let sequence=0;
const pending=new Map();
ws.onmessage=event=>{const msg=JSON.parse(event.data);const item=pending.get(msg.id);if(item){pending.delete(msg.id);msg.error?item.reject(new Error(JSON.stringify(msg.error))):item.resolve(msg.result);}};
function call(method,params={}) { return new Promise((resolve,reject)=>{const id=++sequence;pending.set(id,{resolve,reject});ws.send(JSON.stringify({id,method,params}));}); }
async function evaluate(expression) { const r=await call('Runtime.evaluate',{expression,returnByValue:true,awaitPromise:true,userGesture:true});if(r.exceptionDetails)throw new Error(JSON.stringify(r.exceptionDetails));return r.result.value; }
const timeout=setTimeout(()=>{console.error('CDP operation timed out');process.exit(1);},45000);
try {
 if(command==='eval') console.log(JSON.stringify(await evaluate(args.join(' ')),null,2));
 else if(command==='text') console.log(await evaluate('document.body.innerText'));
 else if(command==='screenshot') {const r=await call('Page.captureScreenshot',{format:'png',captureBeyondViewport:false});fs.writeFileSync(args[0],Buffer.from(r.data,'base64'));console.log(args[0]);}
 else throw new Error('Commands: targets, eval, text, screenshot');
} finally {clearTimeout(timeout);ws.close();}
