import { useEffect, useRef, useState } from "react";
import { ArrowLeft, RefreshCw } from "lucide-react";
import { api, errorMessage, type Skill, type SkillBindingWriteRequest, type ToolId } from "../api";
import { SkillBindingForm } from "./skill-binding-form";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

type SkillReadState = { status: "loading" } | { status: "failed"; message: string } | { status: "loaded"; skill: Skill; binding?: Skill["bindingList"][number] };
const skillIDPattern = /^[\da-f]{8}-[\da-f]{4}-[\da-f]{4}-[\da-f]{4}-[\da-f]{12}$/i;

export function SkillBindingEditorPage({ skillID, mode, search, connected, busy, toolOptionList, onBusyChange, onDirty, onLeave, onBack, onSaved }: {
  skillID: string;
  mode: "create" | "edit";
  search: string;
  connected: boolean;
  busy: boolean;
  toolOptionList: Array<{ toolId: ToolId; label: string }>;
  onBusyChange: (value: boolean) => void;
  onDirty: (value: boolean) => void;
  onLeave: (action: () => void) => void;
  onBack: () => void;
  onSaved: (skill: Skill) => void;
}) {
  const [readState, setReadState] = useState<SkillReadState>({ status: "loading" });
  const [reloadVersion, setReloadVersion] = useState(0);
  const [saveError, setSaveError] = useState("");
  const saveRequestRef = useRef<SkillBindingWriteRequest | undefined>(undefined);
  const savingRef = useRef(false);
  const mountedRef = useRef(false);
  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  useEffect(() => {
    let current = true;
    setReadState({ status: "loading" });
    if (!connected) return () => { current = false; };
    if (!skillIDPattern.test(skillID) || skillID.replace(/[0-]/g, "") === "") {
      setReadState({ status: "failed", message: "Skill ID 无效，请从列表选择资源。" }); return () => { current = false; };
    }
    const query = new URLSearchParams(search);
    const toolID = toolOptionList.find(item => item.toolId === query.get("toolId"))?.toolId;
    const targetPath = query.get("targetPath");
    if (mode === "edit" && (query.getAll("toolId").length !== 1 || query.getAll("targetPath").length !== 1 || !toolID || !targetPath || new TextEncoder().encode(targetPath).length > 200 || targetPath.includes("..") || targetPath.includes("\\") || targetPath.startsWith("/") || /[\x00-\x1f\x7f-\x9f]/u.test(targetPath))) {
      setReadState({ status: "failed", message: "绑定选择无效，请从列表重新打开编辑页面。" }); return () => { current = false; };
    }
    void (async () => {
      try {
        const skill = await api.skill(skillID);
        if (skill.skillId.toLowerCase() !== skillID.toLowerCase()) throw new Error("返回的 Skill 与当前地址不一致，请重新加载。");
        const bindingList = skill.bindingList.filter(item => item.toolId === toolID && item.targetPath === targetPath);
        if (mode === "edit" && bindingList.length !== 1) throw new Error("Skill 工具绑定不存在或不唯一，请返回列表重新选择。");
        if (current) setReadState({ status: "loaded", skill, binding: mode === "edit" ? bindingList[0] : undefined });
      } catch (error) { if (current) setReadState({ status: "failed", message: errorMessage(error) }); }
    })();
    return () => { current = false; };
  }, [connected, skillID, mode, search, toolOptionList, reloadVersion]);
  const reload = () => onLeave(() => { saveRequestRef.current = undefined; setSaveError(""); setReloadVersion(value => value + 1); });
  const save = async (toolID: ToolId, targetPath: string, enabled: boolean) => {
    if (!connected || busy || savingRef.current || readState.status !== "loaded") return;
    const { skill, binding } = readState;
    let request: SkillBindingWriteRequest = { operationId: saveRequestRef.current?.operationId ?? crypto.randomUUID(), skillId: skill.skillId, toolId: toolID, targetPath, expectedRevision: binding?.revision ?? 0, expectedBindingExists: mode === "edit", enabled, confirm: true };
    // 原请求沿用收据；修改草稿后使用新操作，防止响应丢失后的重复更新。
    if (saveRequestRef.current && JSON.stringify(request) !== JSON.stringify(saveRequestRef.current)) request = { ...request, operationId: crypto.randomUUID() };
    saveRequestRef.current = request;
    savingRef.current = true; onBusyChange(true); setSaveError("");
    try {
      const saved = await api.setSkillEnabled(request);
      const bindingList = saved.bindingList.filter(item => item.toolId === request.toolId && item.targetPath === request.targetPath);
      if (saved.skillId.toLowerCase() !== skill.skillId.toLowerCase() || bindingList.length !== 1 || bindingList[0].enabled !== request.enabled) throw new Error("保存结果的 Skill 或绑定归属无效，请按原操作重试。");
      if (mountedRef.current) onSaved(saved);
    } catch (error) { if (mountedRef.current) setSaveError(errorMessage(error)); }
    finally { savingRef.current = false; if (mountedRef.current) onBusyChange(false); }
  };
  const loaded = readState.status === "loaded" ? readState : undefined;
  return <div className="space-y-5">
    <div className="flex flex-wrap items-start justify-between gap-4"><div><h2 className="text-2xl font-semibold">{mode === "edit" ? "编辑 Skill 绑定" : "新增 Skill 绑定"}</h2><p className="mt-2 max-w-2xl text-sm leading-6 text-muted-foreground">选择工具与目标路径，管理此 Skill 的启用状态。</p></div><div className="flex flex-wrap items-center gap-2"><Button variant="outline" className="min-h-11" disabled={busy} onClick={onBack}><ArrowLeft size={16} aria-hidden="true" />返回 Skills</Button><Button variant="outline" className="min-h-11" disabled={!connected || busy || readState.status === "loading"} onClick={reload}><RefreshCw size={16} aria-hidden="true" />重新加载</Button></div></div>
    {!connected ? <p role="status" className="text-sm text-muted-foreground">连接本地数据库后编辑 Skill 绑定。</p> : readState.status === "loading" ? <p role="status" className="text-sm text-muted-foreground">正在加载 Skill 与绑定…</p> : readState.status === "failed" ? <Alert variant="destructive"><AlertTitle>Skill 绑定读取失败</AlertTitle><AlertDescription><p className="wrap-anywhere">{readState.message}</p><p className="mt-2">可以重新加载，或返回列表选择资源和绑定。</p></AlertDescription></Alert> : loaded && <>
      {saveError && <Alert variant="destructive"><AlertTitle>Skill 绑定保存未确认</AlertTitle><AlertDescription><p className="wrap-anywhere">{saveError}</p><p className="mt-2">草稿已保留。相同请求可按原操作再次保存；版本或存在状态冲突时请重新加载。</p><p className="mt-2 break-all font-mono text-xs">操作 ID：{saveRequestRef.current?.operationId}</p></AlertDescription></Alert>}
      <Card><CardHeader><CardTitle className="wrap-anywhere">{loaded.skill.name}</CardTitle><CardDescription>保存绑定后，同步状态将设为待同步。</CardDescription><div className="flex flex-wrap gap-2"><Badge variant="outline">资源版本 {loaded.skill.revision}</Badge>{loaded.binding && <Badge variant="outline">绑定版本 {loaded.binding.revision}</Badge>}{loaded.skill.installedVersion && <Badge variant="secondary">安装版本 {loaded.skill.installedVersion}</Badge>}</div>{loaded.skill.contentHash && <p className="break-all font-mono text-xs leading-5 text-muted-foreground">SHA-256：{loaded.skill.contentHash}</p>}</CardHeader><CardContent><SkillBindingForm key={`${skillID}:${mode}:${search}:${reloadVersion}`} skill={loaded.skill} binding={loaded.binding} toolOptionList={toolOptionList} busy={busy} onDirty={onDirty} onSave={(toolID, targetPath, enabled) => void save(toolID, targetPath, enabled)} onClose={onBack} /></CardContent></Card>
    </>}
  </div>;
}
