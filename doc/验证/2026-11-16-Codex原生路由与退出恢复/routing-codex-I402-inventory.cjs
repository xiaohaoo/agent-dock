const fs=require('node:fs');const {createHash}=require('node:crypto');
const sha=bytes=>createHash('sha256').update(bytes).digest('hex');
const previous=JSON.parse(fs.readFileSync('.playwright-mcp/provider-tools-I401-source.json','utf8'));
const paths=[...new Set([...previous.fileRecordList.map(item=>item.path),'src-tauri/src/tests/routing_takeover/native_codex.rs','scripts/verify-native-codex-routing.mjs'])].sort();
const fileRecordList=paths.map(path=>({path,sha256:sha(fs.readFileSync(path))}));
const changed=fileRecordList.filter(item=>previous.fileRecordList.find(old=>old.path===item.path)?.sha256!==item.sha256);
fs.writeFileSync('.playwright-mcp/routing-codex-I402-source.json',JSON.stringify({createdAt:new Date().toISOString(),baseline:'I401',fileRecordList,changed},null,2));
console.log(JSON.stringify({sourceCount:fileRecordList.length,changed:changed.map(item=>item.path)}));
