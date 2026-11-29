import fs from 'node:fs';
import assert from 'node:assert/strict';
const root = new URL('./', import.meta.url);
const targets = await fetch('http://127.0.0.1:19230/json/list').then(r => r.json());
const target = targets.find(t => t.type === 'page' && !t.url.startsWith('devtools:'));
assert(target, 'Native WebView page exists');
const ws = new WebSocket(target.webSocketDebuggerUrl);
await new Promise((resolve, reject) => { ws.onopen = resolve; ws.onerror = reject; });
let seq=0;
const pending=new Map();
const errors=[];
ws.onmessage = event => {
 const msg=JSON.parse(event.data);
 const item=pending.get(msg.id);
 if(item){pending.delete(msg.id);msg.error?item.reject(new Error(JSON.stringify(msg.error))):item.resolve(msg.result);}
 if(msg.method==='Runtime.exceptionThrown') errors.push(msg.params.exceptionDetails.text);
 if(msg.method==='Log.entryAdded' && msg.params.entry.level==='error') errors.push(msg.params.entry.text);
};
function call(method, params={}) {return new Promise((resolve,reject)=>{const id=++seq;pending.set(id,{resolve,reject});ws.send(JSON.stringify({id,method,params}));});}
async function evaluate(expression) {const r=await call('Runtime.evaluate',{expression,returnByValue:true,awaitPromise:true,userGesture:true});if(r.exceptionDetails)throw new Error(JSON.stringify(r.exceptionDetails));return r.result.value;}
const results=[];
async function check(name, expression) {const value=await evaluate(expression);assert(value,name);results.push({name,passed:true});console.log('PASS '+name);}
async function ui(expression) { await evaluate(expression);await evaluate('new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))'); }
const findButton = text => `[...document.querySelectorAll('button')].find(b=>b.textContent.trim()===${JSON.stringify(text)})`;
async function click(text){await ui(`${findButton(text)}.click()`);}
async function fill(selector,value){await ui(`(()=>{const e=document.querySelector(${JSON.stringify(selector)});if(!e)throw Error('missing input');Object.getOwnPropertyDescriptor(e.tagName==='TEXTAREA'?HTMLTextAreaElement.prototype:e.tagName==='SELECT'?HTMLSelectElement.prototype:HTMLInputElement.prototype,'value').set.call(e,${JSON.stringify(value)});e.dispatchEvent(new Event(e.tagName==='SELECT'?'change':'input',{bubbles:true}));})()`);}
async function waitFor(expression){for(let i=0;i<80;i++){if(await evaluate(expression))return;await new Promise(r=>setTimeout(r,100));}throw Error('UI condition timed out: '+expression);}
async function screenshot(name){const r=await call('Page.captureScreenshot',{format:'png',captureBeyondViewport:false});fs.writeFileSync(new URL(name,root),Buffer.from(r.data,'base64'));}
const timer=setTimeout(()=>{console.error('native acceptance timeout');process.exit(1);},100000);
try{
 await call('Runtime.enable');await call('Log.enable');
 await waitFor(`document.body.innerText.includes('总览仪表盘')`);
 await check('Release uses embedded frontend', `location.origin==='http://tauri.localhost' || location.origin==='https://tauri.localhost'`);
 const payload=await evaluate(`window.__TAURI_INTERNALS__.invoke('get_config')`);
 const session=JSON.parse(fs.readFileSync(new URL('session.json',root),'utf8').replace(/^\uFEFF/,''));
 assert.equal(payload.config_path.replaceAll('\\','/').toLowerCase(),(session.data+'/config.toml').replaceAll('\\','/').toLowerCase());
 results.push({name:'Release MODEL_ROUTER_DATA_DIR honored',passed:true});
 assert.equal(payload.config.server.token_source,'env');
 assert(payload.config.providers.every(p=>p.secret_source==='env'&&p.base_url.startsWith('http://127.0.0.1:')));
 const diskBefore=fs.readFileSync(payload.config_path);
 await click('自定义智能路由');await click('新建');
 await check('New group has zero placeholder rules', `document.body.innerText.includes('0 条规则') && !document.querySelector('input[placeholder="规则 ID"]')`);
 // Remove the original default before adding a third member; default aligns only for empty rules.
 await ui(`document.querySelectorAll('section input[type=checkbox]')[1].click()`);
 // Select native Messages member using its label rather than positional guessing.
 await ui(`[...document.querySelectorAll('label')].find(l=>l.textContent.includes('mock-msg-flash')&&l.querySelector('input[type=checkbox]')).querySelector('input').click()`);
 await check('Empty-rule default follows changed selection', `!document.querySelector('select option:disabled') && [...document.querySelectorAll('select')].some(s=>s.value==='mock-responses::mock-resp-flagship')`);
 await fill('[aria-label="职责 mock-resp-flagship"]','temporary role');
 await ui(`document.querySelector('button[title="删除职责 mock-resp-flagship"]').click()`);
 await check('Responsibility can be deleted', `document.querySelector('[aria-label="职责 mock-resp-flagship"]').value===''`);
 await fill('[aria-label="职责 mock-msg-flash"]','remove with member');
 await ui(`[...document.querySelectorAll('label')].find(l=>l.textContent.includes('mock-msg-flash')&&l.querySelector('input[type=checkbox]')).querySelector('input').click()`);
 await ui(`[...document.querySelectorAll('label')].find(l=>l.textContent.includes('mock-msg-flagship')&&l.querySelector('input[type=checkbox]')).querySelector('input').click()`);
 await check('Deselected member responsibility removed', `!document.querySelector('[aria-label="职责 mock-msg-flash"]')`);
 await click('添加规则');
 const keyword='input[placeholder="例如：code review, unit test，修复"]';
 // Type each character to catch the historical swallowed-space regression.
 for(const c of 'code review，unit test, '){const old=await evaluate(`document.querySelector(${JSON.stringify(keyword)}).value`);await fill(keyword,old+c);}
 await check('Typing retains English spaces and trailing comma', `document.querySelector(${JSON.stringify(keyword)}).value==='code review，unit test, '`);
 await fill('input[placeholder="规则 ID"]','phrases');
 await fill('input[placeholder="规则名称"]','English phrases');
 // Rule and default point to flagship. Removing it must show real invalid selects.
 await ui(`[...document.querySelectorAll('label')].find(l=>l.textContent.includes('mock-resp-flagship')&&l.querySelector('input[type=checkbox]')).querySelector('input').click()`);
 await ui(`[...document.querySelectorAll('label')].find(l=>l.textContent.includes('mock-msg-flash')&&l.querySelector('input[type=checkbox]')).querySelector('input').click()`);
 await check('Removed targets render selected disabled options', `document.querySelectorAll('select option:disabled:checked').length===2 && [...document.querySelectorAll('select option:disabled:checked')].every(o=>o.textContent.includes('已移出组成员'))`);
 // Choosing the FIRST valid member now triggers a real change.
 await ui(`for(const s of document.querySelectorAll('select')){if(s.selectedOptions[0]?.disabled){const option=[...s.options].find(o=>!o.disabled);s.value=option.value;s.dispatchEvent(new Event('change',{bubbles:true}));}}`);
 await check('First valid member selection repairs stale values', `document.querySelectorAll('select option:disabled:checked').length===0`);
 await check('Chat option exists', `!!document.querySelector('option[value="chat"]')`);
 await ui(`(()=>{const s=document.querySelector('option[value="chat"]').parentElement;s.value='chat';s.dispatchEvent(new Event('change',{bubbles:true}));})()`);
 await click('运行预演');
 await waitFor(`document.body.innerText.includes('预演可路由')`);
 await screenshot('01-release-chat-preview.png');
 assert.deepEqual(fs.readFileSync(payload.config_path),diskBefore,'Preview must not persist');
 results.push({name:'Chat preview runs real IPC without persisting',passed:true});
 await ui(`document.querySelector('[data-testid="save-route-groups"]').click()`);
 await waitFor(`document.body.innerText.includes('自定义路由组已保存并应用')`);
 const saved=await evaluate(`window.__TAURI_INTERNALS__.invoke('get_config')`);
 const group=saved.config.route_groups[0];
 assert.deepEqual(group.rules[0].conditions[0].keywords,['code review','unit test']);
 assert(!group.member_responsibilities.some(r=>r.member.id==='mock-msg-flash'));
 results.push({name:'Save parses Chinese comma and trims trailing separators',passed:true});
 // Verify invalid empty/interior-empty keyword checks are still active without writing.
 await fill(keyword,'code review,,unit test');await ui(`document.querySelector('[data-testid="save-route-groups"]').click()`);
 await check('Interior empty keyword still rejected', `document.body.innerText.includes('关键词不能为空')`);
 await fill(keyword,'，, ');await ui(`document.querySelector('[data-testid="save-route-groups"]').click()`);
 await check('All-empty keywords still rejected', `document.body.innerText.includes('关键词不能为空')`);
 await click('供应商与模型');
 await ui(`document.querySelectorAll('button[title="删除此供应商"]')[1].click()`);
 await check('Referenced provider deletion names group and is blocked', `document.body.innerText.includes('未执行删除或修改') && document.body.innerText.includes('route/new-route-group') && document.querySelectorAll('button[title="删除此供应商"]').length===2`);
 await ui(`[...document.querySelectorAll('button[title="隐藏 / 移除此模型"]')].find(b=>b.closest('.overflow-hidden').textContent.includes('mock-msg-flagship')).click()`);
 await check('Referenced model deletion is blocked', `document.querySelectorAll('button[title="隐藏 / 移除此模型"]').length===4 && document.body.innerText.includes('mock-messages/mock-msg-flagship')`);
 await ui(`[...document.querySelectorAll('[role=button]')].find(b=>b.textContent.includes('mock-msg-flagship')&&b.querySelector('button[title="隐藏 / 移除此模型"]')).click()`);
 await fill('input[placeholder="真实模型 ID"]','renamed-test');
 await check('Referenced model ID edit is blocked', `document.querySelector('input[placeholder="真实模型 ID"]').value==='mock-msg-flagship' && document.body.innerText.includes('route/new-route-group')`);
 await screenshot('02-release-reference-protection.png');
 assert.deepEqual((await evaluate(`window.__TAURI_INTERNALS__.invoke('get_config')`)).config.route_groups,[group]);
 const metrics=await evaluate(`window.__TAURI_INTERNALS__.invoke('get_metrics_summary')`);
 assert.equal(metrics.total_requests,0);
 results.push({name:'No runtime/upstream requests or silent route changes',passed:true});
 assert.deepEqual(errors,[]);
 results.push({name:'Native runtime has no console exceptions',passed:true});
 fs.writeFileSync(new URL('acceptance.json',root),JSON.stringify({native_origin:target.url,results,errors,config_path:payload.config_path},null,2));
 console.log(JSON.stringify({passed:results.length,errors},null,2));
}catch(e){fs.writeFileSync(new URL('failure.json',root),JSON.stringify({error:String(e),results,errors,body:await evaluate('document.body.innerText').catch(()=>null)},null,2));await screenshot('failure.png').catch(()=>{});throw e;}
finally{clearTimeout(timer);ws.close();}
