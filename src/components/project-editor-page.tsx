import { useEffect, useRef, useState } from "react";
import { ArrowLeft, RefreshCw } from "lucide-react";
import { api, errorMessage, type Project, type ProjectSaveRequest, type ToolId } from "../api";
import { ProjectSnapshotEditor } from "./project-snapshot-editor";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

type ProjectReadState =
  | { status: "loading" }
  | { status: "failed"; message: string }
  | { status: "loaded"; project: Project };

export function ProjectEditorPage({ projectID, connected, busy, toolOptionList, onBusyChange, onDirty, onLeave, onBack, onSaved }: {
  projectID?: string;
  connected: boolean;
  busy: boolean;
  toolOptionList: Array<{ toolId: ToolId; label: string }>;
  onBusyChange: (busy: boolean) => void;
  onDirty: (dirty: boolean) => void;
  onLeave: (action: () => void) => void;
  onBack: () => void;
  onSaved: (project: Project) => void;
}) {
  const [readState, setReadState] = useState<ProjectReadState>({ status: "loading" });
  const [reloadVersion, setReloadVersion] = useState(0);
  const [saveError, setSaveError] = useState("");
  const saveRequestRef = useRef<ProjectSaveRequest | undefined>(undefined);
  const savingRef = useRef(false);
  const mountedRef = useRef(false);
  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);

  useEffect(() => {
    let active = true;
    setReadState({ status: "loading" });
    if (!connected || !projectID) return () => { active = false; };
    if (!/^[\da-f]{8}-[\da-f]{4}-[\da-f]{4}-[\da-f]{4}-[\da-f]{12}$/i.test(projectID) || projectID.replace(/[0-]/g, "") === "") {
      setReadState({ status: "failed", message: "项目 ID 无效，请从项目列表选择要编辑的项目。" });
      return () => { active = false; };
    }
    void (async () => {
      try {
        const project = await api.project(projectID);
        if (project.projectId.toLowerCase() !== projectID.toLowerCase()) throw new Error("返回的项目与当前地址不一致，请重新加载。");
        if (active) setReadState({ status: "loaded", project });
      } catch (error) {
        if (active) setReadState({ status: "failed", message: errorMessage(error) });
      }
    })();
    return () => { active = false; };
  }, [connected, projectID, reloadVersion]);

  const reload = () => onLeave(() => {
    saveRequestRef.current = undefined;
    setSaveError("");
    setReloadVersion((version) => version + 1);
  });
  const save = async (name: string, directoryId: string, snapshot: Project["snapshot"]) => {
    if (!connected || busy || savingRef.current || (projectID && readState.status !== "loaded")) return;
    const project = projectID && readState.status === "loaded" ? readState.project : undefined;
    let request: ProjectSaveRequest = { operationId: saveRequestRef.current?.operationId ?? crypto.randomUUID(), projectId: project?.projectId, expectedRevision: project?.revision ?? 0, name, directoryId, snapshot, confirm: true };
    // 请求相同则复用原 ID，响应中断后的重试不会重复创建快照。
    if (saveRequestRef.current && JSON.stringify(request) !== JSON.stringify(saveRequestRef.current)) request = { ...request, operationId: crypto.randomUUID() };
    saveRequestRef.current = request;
    savingRef.current = true;
    onBusyChange(true);
    setSaveError("");
    try {
      const saved = await api.saveProject(request);
      if (mountedRef.current) onSaved(saved);
    } catch (error) {
      if (mountedRef.current) setSaveError(errorMessage(error));
    } finally {
      savingRef.current = false;
      if (mountedRef.current) onBusyChange(false);
    }
  };
  const project = projectID && readState.status === "loaded" ? readState.project : undefined;
  return <div className="space-y-5">
    <div className="flex flex-wrap items-start justify-between gap-4">
      <div><h2 className="text-2xl font-semibold">{projectID ? "编辑项目快照" : "新增项目快照"}</h2><p className="mt-1 max-w-2xl text-sm leading-6 text-muted-foreground">保存当前工具的 Provider、MCP、Skills 与 Prompt 绑定，供项目切换时审查。</p></div>
      <div className="flex flex-wrap items-center gap-2">{project && <Badge variant="outline">版本 {project.revision}</Badge>}<Button variant="outline" className="min-h-11" disabled={busy} onClick={onBack}><ArrowLeft size={16} aria-hidden="true" />返回项目</Button>{projectID && <Button variant="outline" className="min-h-11" disabled={!connected || busy || readState.status === "loading"} onClick={reload}><RefreshCw size={16} aria-hidden="true" />重新加载</Button>}</div>
    </div>
    {!connected ? <p role="status" className="text-sm text-muted-foreground">连接本地数据库后编辑项目快照。</p> : projectID && readState.status === "loading" ? <p role="status" className="text-sm text-muted-foreground">正在加载项目快照…</p> : projectID && readState.status === "failed" ? <Alert variant="destructive"><AlertTitle>项目快照读取失败</AlertTitle><AlertDescription><p className="wrap-anywhere">{readState.message}</p><p className="mt-2">可以重新加载，或返回项目列表选择其他项目。</p></AlertDescription></Alert> : <>
      {saveError && <Alert variant="destructive"><AlertTitle>保存失败</AlertTitle><AlertDescription><p className="wrap-anywhere">{saveError}</p><p className="mt-2">草稿已保留。可再次保存；版本冲突时重新加载最新快照。</p><p className="mt-2 break-all font-mono text-xs">操作 ID：{saveRequestRef.current?.operationId}</p></AlertDescription></Alert>}
      <ProjectSnapshotEditor key={`${projectID ?? "new"}:${reloadVersion}`} project={project} toolOptionList={toolOptionList} busy={busy} onBusyChange={onBusyChange} onDirty={onDirty} onSave={(name, directoryID, snapshot) => void save(name, directoryID, snapshot)} onClose={onBack} />
    </>}
  </div>;
}
