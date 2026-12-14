const fs=require('node:fs');
const {createHash}=require('node:crypto');
const sha=bytes=>createHash('sha256').update(bytes).digest('hex');
const previous=JSON.parse(fs.readFileSync('.playwright-mcp/project-gemini-I400-source.json','utf8'));
const paths=[...new Set([...previous.fileRecordList.map(item=>item.path),'src-tauri/src/application/provider_probe_service/tool_roundtrip.rs','src-tauri/src/tests/provider_probe/tool_roundtrip.rs'])].sort();
const fileRecordList=paths.map(path=>({path,sha256:sha(fs.readFileSync(path))}));
const changed=fileRecordList.filter(item=>previous.fileRecordList.find(old=>old.path===item.path)?.sha256!==item.sha256);
fs.writeFileSync('.playwright-mcp/provider-tools-I401-source.json',JSON.stringify({createdAt:new Date().toISOString(),baseline:'I400',fileRecordList,changed},null,2));
console.log(JSON.stringify({count:fileRecordList.length,changed:changed.map(item=>item.path)}));
