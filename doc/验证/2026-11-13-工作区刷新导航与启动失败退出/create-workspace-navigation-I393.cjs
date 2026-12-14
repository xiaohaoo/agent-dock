const fs = require('node:fs');
const path = '.playwright-mcp/workspace-navigation-I393';
const source = fs.readFileSync('.playwright-mcp/workspace-refresh-I392.jsx', 'utf8');
const tail = source.indexOf("api.guardWindowClose=async()=>()=>{};", source.indexOf('const params=new URLSearchParams'));
if (tail < 0) throw new Error('Explicit IPC fixture boundary missing');
const fixture = source.slice(0, tail) + `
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
`;
fs.writeFileSync(path + '.jsx', fixture);
fs.writeFileSync(path + '.html', '<!doctype html><html lang="zh-CN"><head><meta charset="UTF-8"><title>工作区导航与提交守卫回归</title></head><body><div id="root"></div><script type="module" src="./workspace-navigation-I393.jsx"></script></body></html>');
fs.writeFileSync('.playwright-mcp/workspace-navigation-I393-capacity.cjs', fs.readFileSync('.playwright-mcp/workspace-refresh-I392-regression.cjs', 'utf8').replaceAll('14392', '14393').replace('workspace-refresh-I392-regression.json', 'workspace-navigation-I393-capacity.json'));
