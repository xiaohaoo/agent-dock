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
if(!location.hash)history.replaceState(null,"",location.pathname+location.search+`#/providers`);

const probeID='55555555-5555-4555-8555-555555555555';
const probeProvider={providerId:probeID,name:'协议检查隔离夹具',category:'custom',protocol:'openai_chat',authType:'api_key',baseUrl:'https://provider.example/v1',models:['model-a','model-b'],enabled:true,revision:3,verificationState:'unverified',routeEligibility:'unknown',sortOrder:0};
const probeState=window.probeFixture={provider:probeProvider,callList:[],taskMap:{},mode:'success'};
api.providers=async()=>({items:[structuredClone(probeProvider)],hasMore:false,nextCursor:null});
api.getProvider=async id=>{probeState.callList.push({action:'get',id}); const mode=probeState.mode; const snapshot=structuredClone(probeProvider);if(probeState.holdGet)await new Promise(resolve=>probeState.resolveGet=resolve);if(mode==='get-error')throw{code:'not_found',message:'Provider 不存在'};if(mode==='wrong-provider')snapshot.providerId=secondID;return snapshot;};
const taskFor=id=>{const task=probeState.taskMap[id];if(!task)throw{code:'not_found',message:'协议检查不存在'};return task;};
probeState.finish=(id,status='passed')=>{const task=taskFor(id);task.status.status=status==='passed'?'completed':status==='cancelled'?'cancelled':'failed';task.status.cancellable=false;task.status.progressCurrent=status==='passed'?(task.request.profile==='text_and_streaming_tools'?6:task.request.profile==='text_and_tools'?4:2):task.status.progressCurrent;task.outcome={operationId:id,providerId:probeID,providerRevision:task.request.expectedRevision,modelId:task.request.modelId,protocol:probeProvider.protocol,profile:task.request.profile,status,checkedAt:Date.now(),durationMs:62,completedStepCount:task.status.progressCurrent,responseStatus:200,errorCode:status==='passed'?null:status==='cancelled'?'cancelled':'upstream_unavailable'};};
api.probeProviderProtocol=async request=>{
 probeState.callList.push({action:'start',request:structuredClone(request)});
 if(!probeState.taskMap[request.operationId])probeState.taskMap[request.operationId]={request:structuredClone(request),outcome:null,status:{operationId:request.operationId,ownerKind:'provider',ownerId:request.providerId,status:'running',phase:'running',cancellable:true,cancelRequested:false,progressCurrent:0,progressTotal:request.profile==='text_and_streaming_tools'?6:request.profile==='text_and_tools'?4:2,revision:1}};
 if(probeState.holdStart)await new Promise(resolve=>probeState.resolveStart=resolve);
 if(probeState.mode==='start-lost')throw{code:'internal',message:'提交后响应丢失'};
 return{operationId:request.operationId,status:'accepted'};
};
api.operationStatus=async id=>{probeState.callList.push({action:'status',id});if(probeState.mode==='status-error')throw{code:'internal',message:'读取任务失败'};const task=structuredClone(taskFor(id));if(probeState.holdStatus)await new Promise(resolve=>probeState.resolveStatus=resolve);if(probeState.mode==='wrong-task')task.status.ownerId=secondID;return task.status;};
api.providerProbeResult=async id=>structuredClone(taskFor(id).outcome);
api.cancelOperation=async id=>{probeState.callList.push({action:'cancel',id});if(probeState.mode==='cancel-error')throw{code:'internal',message:'取消未提交'};const task=taskFor(id);task.status.cancelRequested=true;probeState.finish(id,'cancelled');const status=structuredClone(task.status);if(probeState.holdCancel)await new Promise(resolve=>probeState.resolveCancel=resolve);return status;};

const{default:Workspace}=await import("/src/components/agent-dock-workspace.tsx");
const workspaceRoot=createRoot(document.getElementById("root"));
window.unmountProbeFixture=()=>workspaceRoot.unmount();
workspaceRoot.render(<Workspace/>);
