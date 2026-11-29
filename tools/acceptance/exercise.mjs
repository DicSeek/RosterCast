import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
const dir=path.dirname(new URL(import.meta.url).pathname).replace(/^\/([A-Z]:)/,'$1');
const evidenceDir=decodeURIComponent(dir);
const session=JSON.parse(fs.readFileSync(path.join(evidenceDir,'session-19223.json'),'utf8').replace(/^﻿/,''));
const configPath=path.join(session.data,'config.toml');
const hash=()=>crypto.createHash('sha256').update(fs.readFileSync(configPath)).digest('hex');
const initialHash=hash();
const targets=await fetch('http://127.0.0.1:19223/json/list').then(r=>r.json());
const target=targets.find(t=>t.type==='page' && t.url==='http://tauri.localhost/');
if(!target)throw new Error('Not the native Tauri WebView');
const ws=new WebSocket(target.webSocketDebuggerUrl);
await new Promise((ok,fail)=>{ws.onopen=ok;ws.onerror=fail;});
let id=0;
const pending=new Map();
ws.onmessage=e=>{const m=JSON.parse(e.data);const p=pending.get(m.id);if(p){pending.delete(m.id);m.error?p.fail(new Error(JSON.stringify(m.error))):p.ok(m.result);}};
function call(method,params={}){return new Promise((ok,fail)=>{const n=++id;pending.set(n,{ok,fail});ws.send(JSON.stringify({id:n,method,params}));});}
async function ev(expression){const r=await call('Runtime.evaluate',{expression,returnByValue:true,awaitPromise:true,userGesture:true});if(r.exceptionDetails)throw new Error(JSON.stringify(r.exceptionDetails));return r.result.value;}
const quote=JSON.stringify;
async function wait(expression){const end=Date.now()+15000;while(Date.now()<end){if(await ev(expression))return;await new Promise(r=>setTimeout(r,100));}throw new Error('UI condition timed out: '+expression);}
async function clickText(text){await ev(`(()=>{const e=[...document.querySelectorAll('button')].find(x=>x.textContent.trim()===${quote(text)});if(!e||e.disabled)throw new Error('Button missing/disabled');e.click();return true;})()`);}
async function click(selector){await ev(`(()=>{const e=document.querySelector(${quote(selector)});if(!e||e.disabled)throw new Error('Control missing/disabled');e.click();return true;})()`);}
async function fill(selector,value){await ev(`(()=>{const e=document.querySelector(${quote(selector)});if(!e)throw new Error('Input missing');Object.getOwnPropertyDescriptor(e.tagName==='TEXTAREA'?HTMLTextAreaElement.prototype:HTMLInputElement.prototype,'value').set.call(e,${quote(value)});e.dispatchEvent(new Event('input',{bubbles:true}));return true;})()`);}
async function assistant(index){await ev(`(()=>{const e=document.querySelector('[aria-label="编排助手"]');e.value=e.options[${index}].value;e.dispatchEvent(new Event('change',{bubbles:true}));return true;})()`);}
async function config(){return ev('window.__TAURI_INTERNALS__.invoke("get_config").then(p=>p.config)');}
const evidence={nativeUrl:target.url,build:session.build,checks:[],screenshots:[]};
function check(name,condition){if(!condition)throw new Error('FAILED: '+name);evidence.checks.push(name);console.log('PASS: '+name);}
async function shot(filename,selector){if(selector)await ev(`document.querySelector(${quote(selector)}).scrollIntoView({block:'center'})`);const r=await call('Page.captureScreenshot',{format:'png',captureBeyondViewport:false});fs.writeFileSync(path.join(evidenceDir,filename),Buffer.from(r.data,'base64'));evidence.screenshots.push(filename);}
const timer=setTimeout(()=>{console.error('Acceptance deadline exceeded');process.exit(1);},180000);
try {
 const original=await config();
 check('temporary env-only credentials and loopback providers',original.server.token_source==='env' && original.providers.every(p=>p.secret_source==='env'&&p.base_url.startsWith('http://127.0.0.1:')));
 if(await ev('[...document.querySelectorAll("button")].some(e=>e.textContent.trim()==="启动网关")')) await clickText('启动网关');
 await wait('document.body.innerText.includes("网关运行中")');
 await clickText('自定义智能路由');
 await clickText('新建');
 await wait('!!document.querySelector("[aria-label=自然语言规则要求]")');
 await fill('input[placeholder="路由组名称"]','离线 AI 验收');
 // Explicitly deselect and reselect a member through the normal form.
 const memberSelector='label:has(span.font-mono) input[type=checkbox]';
 await click(memberSelector);await click(memberSelector);
 // Restore the intended A/B member order after the explicit toggle.
 await ev(`(()=>{const labels=[...document.querySelectorAll('label')];const e=labels.find(l=>l.querySelector('span.font-mono')?.textContent==='mock-resp-flagship')?.querySelector('input');e.click();return true;})()`);
 await ev(`(()=>{const labels=[...document.querySelectorAll('label')];const e=labels.find(l=>l.querySelector('span.font-mono')?.textContent==='mock-resp-flagship')?.querySelector('input');e.click();return true;})()`);
 await fill('[aria-label="自然语言规则要求"]','翻译交给 A');
 await assistant(1);
 await wait('!document.querySelector("[aria-label=同意发送所列内容]").checked');
 check('consent required before generation',await ev('document.querySelector("[data-testid=generate-ai-draft]").disabled'));
 await click('[aria-label="同意发送所列内容"]');
 await click('[data-testid="generate-ai-draft"]');
 await wait('!!document.querySelector("[data-testid=ai-candidate]")');
 check('Responses generated candidate without saving',hash()===initialHash && ((await config()).route_groups ?? []).length===0);
 check('save blocked for pending candidate',await ev('document.querySelector("[data-testid=save-route-groups]").disabled'));
 await fill('[aria-label="职责 mock-resp-flash"]','由用户在候选表单中编辑的职责');
 await fill('textarea[placeholder^="输入一段示例任务"]','请翻译这段文字');
 await clickText('运行预演');
 await wait('document.body.innerText.includes("预演可路由")');
 check('candidate preview selects A',await ev('document.body.innerText.includes("目标成员：mock-responses/mock-resp-flash")'));
 await shot('02-native-candidate-preview.png','textarea[placeholder^="输入一段示例任务"]');
 await click('[data-testid="accept-ai-draft"]');
 await wait('!document.querySelector("[data-testid=ai-candidate]")');
 check('adoption is not persistence',hash()===initialHash && ((await config()).route_groups ?? []).length===0);
 await click('[data-testid="save-route-groups"]');
 await wait('document.body.innerText.includes("已保存并应用")');
 let persisted=await config();
 check('explicit save persists and reloads A',hash()!==initialHash && persisted.route_groups[0].rules[0].target.id==='mock-resp-flash');
 check('user candidate edits persisted',persisted.route_groups[0].member_responsibilities[0].responsibility==='由用户在候选表单中编辑的职责');
 const savedAHash=hash();
 await fill('[aria-label="自然语言规则要求"]','把翻译改给 B');
 await assistant(3);
 await click('[aria-label="同意发送所列内容"]');
 await click('[data-testid="generate-ai-draft"]');
 await wait('!!document.querySelector("[data-testid=ai-candidate]")');
 check('Messages revision does not overwrite saved A',hash()===savedAHash && (await config()).route_groups[0].rules[0].target.id==='mock-resp-flash');
 const diff=await ev('document.querySelector("[data-testid=ai-candidate]").innerText');
 check('revision shows old A and proposed B',diff.includes('当前版本')&&diff.includes('mock-responses/mock-resp-flash')&&diff.includes('mock-responses/mock-resp-flagship'));
 await shot('03-native-revision-diff.png','[data-testid="ai-candidate"]');
 await clickText('丢弃 AI 草案');
 await wait('!document.querySelector("[data-testid=ai-candidate]")');
 check('discard preserves saved configuration',hash()===savedAHash);
 await click('[data-testid="generate-ai-draft"]');
 await wait('!!document.querySelector("[data-testid=ai-candidate]")');
 await fill('input[placeholder="规则名称"]','用户确认的翻译规则');
 await clickText('运行预演');
 await wait('document.body.innerText.includes("目标成员：mock-responses/mock-resp-flagship")');
 check('revision preview selects B before apply',hash()===savedAHash);
 await click('[data-testid="accept-ai-draft"]');
 await wait('!document.querySelector("[data-testid=ai-candidate]")');
 check('revision adoption still does not persist',hash()===savedAHash);
 await click('[data-testid="save-route-groups"]');
 await wait('document.body.innerText.includes("已保存并应用")');
 persisted=await config();
 check('confirmed revision saved through existing apply path',hash()!==savedAHash && persisted.route_groups[0].rules[0].target.id==='mock-resp-flagship' && persisted.route_groups[0].rules[0].name==='用户确认的翻译规则');
 const status=await ev('window.__TAURI_INTERNALS__.invoke("get_gateway_status")');
 const addr=status.listen_addr||status.listen;
 evidence.gatewayStatus=status;
 console.log('GATEWAY STATUS: '+JSON.stringify(status));
 // Reload the real native frontend; it must rebuild its form from the backend.
 await call('Page.reload');
 await wait('document.body.innerText.includes("自定义智能路由")');
 await clickText('自定义智能路由');
 await wait('!!document.querySelector("input[placeholder=路由组名称]")');
 check('native frontend reload retains saved B',await ev('[...document.querySelectorAll("select")].some(e=>e.value==="mock-responses::mock-resp-flagship")'));
 await shot('04-native-saved.png','[data-testid="save-route-groups"]');
 evidence.ok=true;
 evidence.savedConfigSha256=hash();
 fs.writeFileSync(path.join(evidenceDir,'acceptance.json'),JSON.stringify(evidence,null,2));
 console.log('Acceptance passed; evidence saved without prompt/raw-response logging.');
} catch(e) {
 evidence.ok=false;evidence.failure=e.message;fs.writeFileSync(path.join(evidenceDir,'acceptance.json'),JSON.stringify(evidence,null,2));
 console.error(e);process.exitCode=1;
} finally {clearTimeout(timer);ws.close();}
