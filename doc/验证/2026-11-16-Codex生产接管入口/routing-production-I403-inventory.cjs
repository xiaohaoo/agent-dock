const fs=require('node:fs');const {createHash}=require('node:crypto');
const previous=JSON.parse(fs.readFileSync('.playwright-mcp/routing-codex-I402-source.json','utf8'));
const paths=[...new Set([...previous.fileRecordList.map(item=>item.path),'src-tauri/src/application/routing_native_service.rs','src-tauri/src/tests/routing_takeover/production_entry.rs','src/components/routing-native-panel.tsx'])].sort();
const sha=bytes=>createHash('sha256').update(bytes).digest('hex');
const fileRecordList=paths.map(path=>({path,sha256:sha(fs.readFileSync(path))}));
const changed=fileRecordList.filter(item=>previous.fileRecordList.find(old=>old.path===item.path)?.sha256!==item.sha256);
fs.writeFileSync('.playwright-mcp/routing-production-I403-source.json',JSON.stringify({createdAt:new Date().toISOString(),baseline:'I402',fileRecordList,changed},null,2));
console.log(JSON.stringify({sourceCount:fileRecordList.length,changed:changed.map(item=>item.path)},null,2));
