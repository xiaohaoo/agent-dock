const fs=require('node:fs');const {createHash}=require('node:crypto');
const sha=bytes=>createHash('sha256').update(bytes).digest('hex');
const previous=JSON.parse(fs.readFileSync('.playwright-mcp/routing-production-I403-source.json','utf8'));
const paths=[...previous.fileRecordList.map(item=>item.path),'src-tauri/src/application/provider_probe_service/tool_stream.rs','src-tauri/src/tests/provider_probe/tool_stream.rs'];
const fileRecordList=[...new Set(paths)].sort().map(path=>({path,sha256:sha(fs.readFileSync(path))}));
const old=new Map(previous.fileRecordList.map(item=>[item.path,item.sha256]));
const changedSource=fileRecordList.filter(item=>old.get(item.path)!==item.sha256).map(item=>item.path);
const report={createdAt:new Date().toISOString(),baseline:'I403',fileRecordList,changedSource};
fs.writeFileSync('.playwright-mcp/provider-stream-I404-source.json',JSON.stringify(report,null,2));console.log(JSON.stringify({count:fileRecordList.length,changedSource},null,2));
