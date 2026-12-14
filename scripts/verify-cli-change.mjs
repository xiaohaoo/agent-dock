import assert from "node:assert/strict";
import {spawn} from "node:child_process";
import {createHash} from "node:crypto";
import {createReadStream} from "node:fs";
import {copyFile,mkdtemp,readFile,stat,writeFile} from "node:fs/promises";
import {isAbsolute,join,resolve} from "node:path";

const binary=process.argv[2];assert(binary&&isAbsolute(binary));assert.equal(process.platform,"win32");
const mode=process.argv[3]??"change";assert(["change","batch"].includes(mode));
const source=resolve("C:/Users/Yuwan/.codex/packages/standalone/releases");
const root=await mkdtemp(resolve(mode==="batch"?".playwright-mcp/cli-batch-native-":".playwright-mcp/cli-change-"));
const releaseMap=new Map();
for(const [version,metadataPath] of [["0.161.0",".playwright-mcp/cli-change-source/official-0.161.0.json"],["0.162.1",".playwright-mcp/cli-native-source/official-release.json"]]) {
  const bytes=await readFile(metadataPath);const release=JSON.parse(bytes);assert.equal(release.name,version);assert.equal(release.tag_name,`rust-v${version}`);assert.equal(release.draft,false);assert.equal(release.prerelease,false);
  releaseMap.set(version,release);await copyFile(metadataPath,join(root,`official-${version}.json`));
}
const artifactList=[
  ["codex-x86_64-pc-windows-msvc.exe","bin/codex.exe"],
  ["codex-command-runner-x86_64-pc-windows-msvc.exe","codex-resources/codex-command-runner.exe"],
  ["codex-windows-sandbox-setup-x86_64-pc-windows-msvc.exe","codex-resources/codex-windows-sandbox-setup.exe"],
];
async function checkSource() {
  const recordList=[];
  for(const [version,release] of releaseMap) for(const [name,relativePath] of artifactList) {
    const assetList=release.assets.filter(asset=>asset.name===name);assert.equal(assetList.length,1);const asset=assetList[0];
    assert.equal(asset.browser_download_url,`https://github.com/openai/codex/releases/download/rust-v${version}/${name}`);
    const path=join(source,`${version}-x86_64-pc-windows-msvc`,relativePath);assert.equal((await stat(path)).size,asset.size);
    const digest=createHash("sha256");for await(const chunk of createReadStream(path))digest.update(chunk);const sha256=digest.digest("hex");assert.equal(asset.digest,`sha256:${sha256}`);
    recordList.push({version,name,size:asset.size,sha256});
  }
  return recordList;
}
const before=await checkSource();
await writeFile(join(root,"source-integrity-before.json"),JSON.stringify(before,null,2));
console.log(JSON.stringify({root,stage:"sources_verified",totalBytes:before.reduce((sum,item)=>sum+item.size,0)}));
const environment=Object.fromEntries(["SystemRoot","WINDIR","TEMP","TMP","COMSPEC","PATHEXT"].filter(name=>process.env[name]).map(name=>[name,process.env[name]]));
Object.assign(environment,{PATH:join(process.env.SystemRoot,"System32"),AGENT_DOCK_CLI_CHANGE_ROOT:root,AGENT_DOCK_CLI_CHANGE_SOURCE:source});
const testName=mode==="batch"?"tests::cli_change_native::cli_batch_official_cache_executes_and_recovers_committed_child_without_overwriting_later_selection":"tests::cli_change_native::cli_change_official_cached_versions_upgrade_restore_damaged_current_and_replay_history";
const child=spawn(binary,["--ignored","--exact",testName,"--nocapture"],{cwd:root,env:environment,windowsHide:true});
let output="";child.stdout.on("data",chunk=>{if(output.length<1024*1024)output+=chunk;});child.stderr.on("data",chunk=>{if(output.length<1024*1024)output+=chunk;});
const timer=setTimeout(()=>child.kill(),600000);const exitCode=await new Promise((resolveExit,reject)=>{child.once("error",reject);child.once("close",resolveExit);});clearTimeout(timer);
await writeFile(join(root,"test-output.txt"),output);const after=await checkSource();assert.deepEqual(after,before);
await writeFile(join(root,"source-integrity-report.json"),JSON.stringify({before,after,unchanged:true},null,2));
console.log(JSON.stringify({root,exitCode,sourceUnchanged:true}));if(exitCode!==0)console.error(output);assert.equal(exitCode,0);
const report=JSON.parse(await readFile(join(root,mode==="batch"?"batch-native-report.json":"version-change-report.json"),"utf8"));
if(mode==="batch") {
  assert.equal(report.batchList.length,2);
  console.log(JSON.stringify({root,batchList:report.batchList.map(item=>({mixed:item.mixed,id:item.final.operation.operationId,appliedStatus:item.applied.operation.status,finalStatus:item.final.operation.status,nativeVersion:item.nativeDiscovery.items[0].version,laterVersion:item.laterDiscovery.items[0].version})),sourceUnchanged:true}));
} else {
  console.log(JSON.stringify({root,operationList:[report.installed,report.upgraded,report.restored,report.restoredAgain].map(item=>({id:item.operation.operationId,intent:item.intent,from:item.currentDeclaredVersion,to:item.release.version,status:item.operation.status,revision:item.selection.revision})),finalSelection:report.finalSelection,restoredVersion:report.restoredDiscovery.items[0].version,sourceUnchanged:true}));
}
