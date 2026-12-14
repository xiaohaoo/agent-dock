import React from "react";
import { createRoot } from "react-dom/client";
import { api } from "/src/api.ts";
import "/src/App.css";

// 使用正式工作区、真实 Hash 路由和 shadcn/ui，只有 IPC/关闭事件使用显式替身。
const id="11111111-1111-4111-8111-111111111111", secondID="22222222-2222-4222-8222-222222222222";
const snapshot={toolList:[{toolId:"codex",mode:"direct",providerId:"33333333-3333-4333-8333-333333333333",providerRevision:4,sourceRevision:8,resourceIdList:[],resourceSnapshotList:[{resourceId:"44444444-4444-4444-8444-444444444444",resourceKind:"skill",revision:2,bindingRevision:3,enabled:false,targetPath:"skills/project-fixture",sortOrder:0}]}]};
const projectMap=JSON.parse(sessionStorage.getItem("project-editor-map")??"null")??{
 [id]:{projectId:id,name:"真实路由项目夹具",directoryId:"projects/fixture",snapshotId:id,snapshot,revision:5,createdAt:0,updatedAt:0},
 [secondID]:{projectId:secondID,name:"第二个项目夹具",directoryId:"projects/second",snapshotId:secondID,snapshot:{toolList:[]},revision:1,createdAt:0,updatedAt:0},
};
const state=window.projectFixture={id,secondID,projectMap,mode:"success",callList:[],resultMap:{}};
const persist=()=>sessionStorage.setItem("project-editor-map",JSON.stringify(projectMap));
api.project=async projectID=>{
 state.callList.push({action:"read",projectID});
 if(state.holdRead)await new Promise(resolve=>state.resolveRead=resolve);
 if(state.mode==="read-error")throw{code:"permission_denied",message:"无法访问项目快照"};
 const project=projectMap[state.mode==="wrong-owner"?secondID:projectID.toLowerCase()];
 if(!project)throw{code:"not_found",message:"项目不存在"};
 return structuredClone(project);
};
api.projects=async(query)=>({items:state.hideList?[]:structuredClone(Object.values(projectMap).filter(item=>!query||item.name.includes(query))),hasMore:false,nextCursor:null});
api.captureProject=async toolIdList=>{
 state.callList.push({action:"capture",toolIdList});
 if(state.holdCapture)await new Promise(resolve=>state.resolveCapture=resolve);
 if(state.mode==="capture-error")throw{code:"not_found",message:"所选工具没有配置绑定"};
 return {toolList:toolIdList.map(toolId=>({...structuredClone(snapshot.toolList[0]),toolId}))};
};
api.saveProject=async request=>{
 state.callList.push({action:"save",request:structuredClone(request)});
 if(state.holdSave)await new Promise(resolve=>state.resolveSave=resolve);
 if(state.mode==="save-error")throw{code:"conflict",message:"项目版本已变化，请重新加载"};
 if(state.resultMap[request.operationId])return structuredClone(state.resultMap[request.operationId]);
 const current=request.projectId?projectMap[request.projectId]:undefined;
 if(current&&current.revision!==request.expectedRevision)throw{code:"conflict",message:"项目版本已变化，请重新加载"};
 const projectID=current?.projectId??crypto.randomUUID();
 const saved={projectId:projectID,name:request.name,directoryId:request.directoryId,snapshotId:projectID,snapshot:structuredClone(request.snapshot),revision:(current?.revision??0)+1,createdAt:0,updatedAt:0};
 projectMap[projectID]=saved;state.resultMap[request.operationId]=saved;persist();
 if(state.mode==="save-after-commit")throw{code:"internal",message:"提交后响应中断"};
 return structuredClone(saved);
};
api.isDesktop=()=>true;
const emptyPage=async()=>({items:[],nextCursor:null,hasMore:false});
for(const name of ["providers","backups","mcps","prompts","skills","sessions","usageDetails","cliList"])api[name]=emptyPage;
for(const name of ["backupPendingOperations","pendingProjectApplies","toolPendingOperations","sessionFiles","deepLinkCurrent","detectTools","skillRecoveryList","skillUpdateRecoveryList","skillCleanupList"])api[name]=async()=>[];
api.skillRecoveries=emptyPage;api.skillUpdateRecoveries=async()=>[];api.skillCleanupRecoveries=async()=>[];
api.initialize=async()=>{if(new URLSearchParams(location.search).has("offline"))throw{message:"数据库离线"};return{configDir:"fixture/config",databasePath:"fixture/config/config.db"};};
const preferences=JSON.parse(sessionStorage.getItem("provider-network-preferences")??"null")??{theme:"light",language:"zh-CN",listenPort:15721,backupPolicy:"on_change",allowLocalProvider:false,revision:1};
window.networkFixture={preferences,callList:[],mode:"success"};
api.settings=async()=>structuredClone(preferences);
api.saveSettings=async request=>{
 window.networkFixture.callList.push(structuredClone(request));
 if(window.networkFixture.holdSave)await new Promise(resolve=>window.networkFixture.resolveSave=resolve);
 if(window.networkFixture.mode==="fail")throw{code:"conflict",message:"设置版本已变化，请重新加载"};
 if(request.expectedRevision!==preferences.revision)throw{code:"conflict",message:"设置版本已变化"};
 Object.assign(preferences,request.patch,{revision:preferences.revision+1});sessionStorage.setItem("provider-network-preferences",JSON.stringify(preferences));return structuredClone(preferences);
};
api.routingQueue=async toolId=>({config:await api.routingConfig(toolId),memberList:[]});
api.routingAliases=emptyPage;
api.routeTokenStatus=async toolId=>({toolId,authMode:"header_token",configured:false,available:false,pending:false,revision:0});
api.routingHealth=async()=>[];api.routingLogs=emptyPage;api.routingModelAliases=async()=>[];api.routingTokenStatus=async toolId=>({toolId,authMode:"header_token",configured:false,available:false,pending:false,revision:0});api.toolBinding=async toolId=>({toolId,mode:"direct",revision:0,runtimeStatus:"unknown",syncStatus:"pending"});
api.routeLogs=emptyPage;
api.runtime=async()=>({listening:false,activeTools:[],status:"stopped",logWriteFailures:0,logQueuePending:0});
api.backupStorageUsage=async()=>({totalBytes:0,fileCount:0,issueCount:0});
api.routingConfig=async toolId=>({toolId,revision:1,maxAttempts:3,firstByteTimeoutSeconds:30,idleTimeoutSeconds:60,logicalTimeoutSeconds:120,failoverEnabled:false,circuitFailureThreshold:3,circuitSuccessThreshold:2,circuitOpenSeconds:60,halfOpenMaxProbes:1,pricingModelSource:"response"});
api.usageSummary=async()=>({});api.usageTrend=async()=>[];api.hermesMemory=async()=>undefined;api.wslDiscover=async()=>undefined;api.onDeepLink=async()=>()=>{};
api.guardWindowClose=async(shouldBlock,onBlocked)=>{state.close=()=>{if(shouldBlock())onBlocked();};return()=>{};};
if(!location.hash)history.replaceState(null,"",location.pathname+location.search+`#/mcp`);




// 正式工作区回归夹具：仅替换 IPC，以闸门验证请求容量、失败保留与卸载停止。
const params=new URLSearchParams(location.search);
const fixture=window.refreshFixture={calls:[],active:{primary:0,quota:0,binding:0},max:{primary:0,quota:0,binding:0},hold:params.get('hold'),releaseList:[],fail:[],done:[],epoch:0};
const pageView={items:[],hasMore:false,nextCursor:null};
const providerList=Array.from({length:6},(_,i)=>({providerId:'provider-'+i,name:'已核实供应商 '+i,nameZh:'',protocol:'openai_responses',baseUrl:'https://example.invalid/v1',models:['fixture'],enabled:true,verificationState:'verified',revision:1,sortOrder:i}));
const toolList=['claude_code','claude_desktop','codex','gemini_cli','grok_build','open_code','open_claw','hermes','pi','minimax_code'].map(toolId=>({toolId,detected:true,version:'fixture',configurationExists:true,capabilities:{}}));
const values={providers:()=>({...pageView,items:providerList}),detectTools:()=>toolList,projects:()=>pageView,sessionDiscoveryReport:()=>({fileList:[],failureList:[]}),usageSummary:()=>({logicalRequests:0,totalInputTokens:0,totalOutputTokens:0}),cliList:()=>({items:[],hasMore:false,nextCursor:null})};
const primary=['initialize','providers','detectTools','settings','runtime','backups','backupPendingOperations','backupStorageUsage','mcps','prompts','skills','projects','pendingProjectApplies','toolPendingOperations','routingConfig','sessions','sessionDiscoveryReport','usageSummary','usageTrend','usageDetails','cliList','wslDiscover'];
const wrap=(name,group,original)=>async(...args)=>{
 const entry={name,group,args,epoch:fixture.epoch};fixture.calls.push(entry);fixture.active[group]++;fixture.max[group]=Math.max(fixture.max[group],fixture.active[group]);
 try{
  if(fixture.hold===name||fixture.hold===group)await new Promise(resolve=>fixture.releaseList.push(resolve));
  else await new Promise(resolve=>setTimeout(resolve,30));
  if(fixture.fail.includes(name))throw{message:name+' 已拒绝读取'};
  return structuredClone(await original(...args));
 }finally{fixture.active[group]--;fixture.done.push(entry);}
};
for(const name of primary){const original=values[name]??api[name];api[name]=wrap(name,'primary',original);}
api.quota=wrap('quota','quota',async providerId=>({providerId,status:'available',remaining:'12.34',currency:'USD',isStale:false}));
api.toolBinding=wrap('toolBinding','binding',async toolId=>({toolId,mode:'direct',revision:1,runtimeStatus:'unknown',syncStatus:'pending'}));

// I393 只替换 IPC 及窗口事件；正式工作区/路由/表单/守卫保持。
fixture.prepareCloseCalls=0;fixture.closeCalls=0;
api.databaseRecoveryCandidates=async()=>[];
api.session=async sessionId=>({sessionId,toolId:'codex',title:'I393 会话返回夹具',messageCount:0,messageList:[],hasMoreMessages:false,createdAt:0,updatedAt:0});
api.sessionOutline=emptyPage;api.sessionMessages=emptyPage;
api.guardWindowClose=async(shouldBlock,onBlocked)=>{
 fixture.requestClose=()=>{const blocked=shouldBlock();if(blocked)onBlocked();else fixture.closeCalls++;return blocked;};
 return()=>{};
};
api.prepareClose=async()=>{
 fixture.prepareCloseCalls++;
 if(fixture.holdClose)await new Promise(resolve=>fixture.resolveClose=resolve);
 if(fixture.failClose)throw{message:'测试：退出恢复失败'};
 return{listening:false,activeTools:[],status:'stopped',logWriteFailures:0,logQueuePending:0};
};
api.closeWindow=async()=>{fixture.closeCalls++;};
api.onDeepLink=async()=>()=>{};api.deepLinkCurrent=async()=>[];
history.replaceState(null,'',location.pathname+location.search+(params.get('route')??'#/providers'));
const{default:Workspace}=await (params.has('baseline')?import('./workspace-baseline-I393.tsx'):import('/src/components/agent-dock-workspace.tsx'));
const root=createRoot(document.getElementById('root'));fixture.unmount=()=>root.unmount();
root.render(<Workspace/>);
