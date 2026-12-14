import assert from "node:assert/strict";
import {spawn} from "node:child_process";
import {createHash} from "node:crypto";
import {createReadStream} from "node:fs";
import {copyFile,mkdtemp,readFile,realpath,stat,writeFile} from "node:fs/promises";
import {dirname,isAbsolute,join,resolve,sep} from "node:path";

const binary=process.argv[2];
assert(binary && isAbsolute(binary)); assert.equal(process.platform,"win32");
const source=dirname(dirname(await realpath("C:/Users/Yuwan/AppData/Local/Programs/OpenAI/Codex/bin/codex.exe")));
const releasePath=resolve(".playwright-mcp/cli-native-source/official-release.json");
const official=JSON.parse(await readFile(releasePath,"utf8"));
assert.equal(official.name,"0.162.1");assert.equal(official.tag_name,"rust-v0.162.1");assert.equal(official.draft,false);assert.equal(official.prerelease,false);
const isResume=process.argv[3]==="--resume";
const isBackground=process.argv.includes("--background");
const root=isResume?resolve(process.argv[4]):await mkdtemp(resolve(".playwright-mcp/cli-install-"));
assert(root.startsWith(resolve(".playwright-mcp")+sep));
if(!isResume) await copyFile(releasePath,join(root,"official-release.json"));
let operationID;
if(isResume) {
  const {DatabaseSync}=await import("node:sqlite");
  const database=new DatabaseSync(join(root,"config","config.db"),{readOnly:true});
  const parentList=database.prepare("SELECT operation_id FROM operations WHERE operation_kind='cli' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='codex_windows_install_v1'").all();
  assert.equal(parentList.length,1);operationID=parentList[0].operation_id;database.close();
}
const artifactList=[
  ["codex-x86_64-pc-windows-msvc.exe","bin/codex.exe"],
  ["codex-command-runner-x86_64-pc-windows-msvc.exe","codex-resources/codex-command-runner.exe"],
  ["codex-windows-sandbox-setup-x86_64-pc-windows-msvc.exe","codex-resources/codex-windows-sandbox-setup.exe"],
];
async function checkSource() {
  const recordList=[];
  for(const [name,relativePath] of artifactList) {
    const assetList=official.assets.filter(asset=>asset.name===name);assert.equal(assetList.length,1);
    const asset=assetList[0];assert.equal(asset.browser_download_url,`https://github.com/openai/codex/releases/download/rust-v0.162.1/${name}`);
    const path=join(source,relativePath);assert.equal((await stat(path)).size,asset.size);
    const digest=createHash("sha256");for await (const chunk of createReadStream(path))digest.update(chunk);
    const sha256=digest.digest("hex");assert.equal(asset.digest,`sha256:${sha256}`);
    recordList.push({name,size:asset.size,sha256});
  }
  return recordList;
}
const before=await checkSource();
const environment=Object.fromEntries(["SystemRoot","WINDIR","TEMP","TMP","COMSPEC","PATHEXT"].filter(name=>process.env[name]).map(name=>[name,process.env[name]]));
Object.assign(environment,{PATH:join(process.env.SystemRoot,"System32"),AGENT_DOCK_CLI_INSTALL_ROOT:root,AGENT_DOCK_CLI_INSTALL_SOURCE:source});
if(isResume) environment.AGENT_DOCK_CLI_INSTALL_RESUME_ID=operationID;
if(isBackground) environment.AGENT_DOCK_CLI_INSTALL_BACKGROUND="1";
const child=spawn(binary,["--ignored","--exact","tests::cli_install::cli_install_official_cached_three_artifacts_activate_and_discover_with_real_native_version","--nocapture"],{cwd:root,env:environment,windowsHide:true});
let output="";child.stdout.on("data",chunk=>{if(output.length<1024*1024)output+=chunk;});child.stderr.on("data",chunk=>{if(output.length<1024*1024)output+=chunk;});
const timer=setTimeout(()=>child.kill(),180000);
const exitCode=await new Promise((resolveExit,reject)=>{child.once("error",reject);child.once("close",resolveExit);});clearTimeout(timer);
await writeFile(join(root,isResume?"test-output-resume.txt":"test-output.txt"),output);
const after=await checkSource();assert.deepEqual(after,before);
await writeFile(join(root,isResume?"source-integrity-resume-report.json":"source-integrity-report.json"),JSON.stringify({source,officialURL:"https://api.github.com/repos/openai/codex/releases/tags/rust-v0.162.1",before,after,unchanged:true},null,2));
console.log(JSON.stringify({root,exitCode,isResume,operationID,sourceUnchanged:true}));if(exitCode!==0)console.error(output);assert.equal(exitCode,0);
console.log(await readFile(join(root,"native-install-report.json"),"utf8"));
