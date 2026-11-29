// Isolated browser fixture: actual UI components; no native IPC or real upstream.
import React, { useState } from "react";
import { createRoot } from "react-dom/client";
import { SmartRoutesPage } from "../src/pages/SmartRoutesPage";
import { TrafficPage } from "../src/pages/TrafficPage";
import { api } from "../src/lib/tauri";
import "../src/index.css";
import type { Config, RequestTelemetry } from "../src/lib/types";
const members = ["small", "third", "large"].map(id => ({provider:"offline", id}));
const config = {
  server:{ responses:true, messages:true },
  providers:[{name:"offline",protocol:"responses"}],
  models:members.map((m,i)=>({...m,tier:i===2?"flagship":"flash",context_window:32000,max_output_tokens:1000,capabilities:{text:true,images:i!==0}})),
  routing:{model_alias_map:{},max_connect_retries:2,cross_provider_fallback_destinations:[]},
  route_groups:[{id:"work",name:"离线回退验收",description:"只检查组件编辑与显示，不调用上游",enabled:true,members,
    rules:[{id:"image",name:"图片请求",match_mode:"any",conditions:[{type:"has_images"}],target:members[0]}],
    default_member:members[0],on_no_match:"default"}],
} as Config;
// A known selector-result fixture checks badge/identity rendering only. The real
// selector and dispatch behavior are verified in Rust offline/loopback tests.
api.previewRouteDecision = async () => ({ok:true,resolved_alias:null,target_tier:"flash",selected_model:"third",selected_provider:"offline",reason_code:"group:work:image:fallback",estimated_cost_usd:null,error_message:null,route_group:"work",matched_rule:"image"});
const row = {request_id:"offline-ui-fixture",timestamp_ms:Date.now(),protocol:"responses",requested_model:"route/work",alias:"auto",target_tier:"flash",actual_model:"third",provider:"offline",reason_code:"group:work:image:fallback",route_group:"work",matched_rule:"image",attempts:1,ttft_ms:10,duration_ms:20,status:"completed",error_code:null,usage:{input_tokens:8,output_tokens:3},estimated_cost_usd:null,actual_cost_usd:null,baseline_flagship_cost_usd:null,cost_status:"no_pricing"} as RequestTelemetry;
function Harness() {
  const [cfg,setCfg]=useState(config);
  const [traffic,setTraffic]=useState(false);
  return <div className="min-h-screen space-y-4 bg-slate-100 p-5 text-slate-900 dark:bg-slate-950 dark:text-slate-100">
    <header className="flex flex-wrap gap-4 text-xs"><strong>离线 UI fixture（非原生 IPC / 实际选路证据）</strong>
      <button onClick={()=>setTraffic(false)}>备选编辑</button><button onClick={()=>setTraffic(true)}>回退监控</button></header>
    {traffic ? <TrafficPage requests={[row,{...row,request_id:"strict-rule-id-fallback",reason_code:"group:work:fallback",matched_rule:"fallback",actual_model:"small"}]} paused={false} onTogglePause={()=>{}} onClear={async()=>{}} />
      : <SmartRoutesPage config={cfg} onSaveConfig={async next=>{(window as any).__fallbackEvidence=structuredClone(next);setCfg(next);return [];}} />}
  </div>;
}
createRoot(document.getElementById("root")!).render(<Harness />);
