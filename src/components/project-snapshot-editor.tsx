import { useEffect, useMemo, useRef, useState } from "react";
import { Check, RefreshCw, Trash2 } from "lucide-react";
import { api, errorMessage } from "../api";
import type { OperationStatusResponse, Project, ProjectApplyResult, ProjectConflictResolution, ToolId } from "../api";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";
import { Input } from "./ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Table, TableBody, TableCaption, TableCell, TableHead, TableHeader, TableRow } from "./ui/table";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { ProjectConfigurationDiffView, ProjectProviderConfigurationView } from "./project-configuration-diff";
import { ProjectConflictChoices } from "./project-conflict-choices";

const modeLabelMap = { direct: "直连", routing: "路由", aggregation: "模型聚合" };
const resourceLabelMap = { mcp: "MCP", prompt: "Prompt", skill: "Skill" };
const conflictLabelMap = { missing: "已不存在", revision_mismatch: "版本或模式已变化", ambiguous: "资源类型不明确", version_unknown: "历史版本未知，请重新采集" };

export function ProjectSnapshotEditor({ project, toolOptionList, busy, onBusyChange, onDirty, onSave, onClose }: {
  project?: Project;
  toolOptionList: Array<{ toolId: ToolId; label: string }>;
  busy: boolean;
  onBusyChange: (busy: boolean) => void;
  onDirty: (dirty: boolean) => void;
  onSave: (name: string, directoryID: string, snapshot: Project["snapshot"]) => void;
  onClose: () => void;
}) {
  const initial = useMemo(() => ({ name: project?.name ?? "", directoryID: project?.directoryId ?? "", snapshot: project?.snapshot ?? { toolList: [] } }), [project]);
  const [draft, setDraft] = useState(initial);
  const [selectedTool, setSelectedTool] = useState<ToolId>(project?.snapshot.toolList[0]?.toolId ?? "codex");
  const [validation, setValidation] = useState("");
  const [captureStatus, setCaptureStatus] = useState("");
  const [isCapturing, setIsCapturing] = useState(false);
  const activeCaptureRef = useRef(false);
  const mountedRef = useRef(false);
  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  const isDirty = JSON.stringify(initial) !== JSON.stringify(draft);
  useEffect(() => { onDirty(isDirty); }, [isDirty, onDirty]);
  const capture = async () => {
    if (busy || activeCaptureRef.current) return;
    activeCaptureRef.current = true;
    onBusyChange(true); setIsCapturing(true); setValidation(""); setCaptureStatus("正在读取当前工具配置…");
    try {
      const snapshot = await api.captureProject([selectedTool]);
      if (!mountedRef.current) return;
      setDraft((current) => ({ ...current, snapshot: { toolList: [...current.snapshot.toolList.filter((tool) => tool.toolId !== selectedTool), ...snapshot.toolList] } }));
      setCaptureStatus("已加入草稿，保存快照后生效。");
    } catch (error) { if (mountedRef.current) { setValidation(errorMessage(error)); setCaptureStatus(""); } }
    finally { activeCaptureRef.current = false; if (mountedRef.current) { setIsCapturing(false); onBusyChange(false); } }
  };
  return <Card className="mb-6" aria-labelledby="project-editor-heading">
    <CardHeader><CardTitle id="project-editor-heading" className="text-lg">{project ? "编辑项目快照" : "新增项目快照"}</CardTitle><CardDescription>将当前工具的连接与资源绑定加入草稿，确认内容后保存。</CardDescription></CardHeader><CardContent>
    <form aria-describedby={validation ? "project-editor-error" : undefined} onSubmit={(event) => {
      event.preventDefault();
      if (!draft.name.trim() || !draft.directoryID.trim()) { setValidation("项目名称和相对目录标识必填。"); return; }
      if (draft.directoryID.includes("..") || /[:\\\u0000-\u001f\u007f]/.test(draft.directoryID) || draft.directoryID.startsWith("/")) { setValidation("目录标识必须是安全的相对路径。"); return; }
      onSave(draft.name.trim(), draft.directoryID.trim(), draft.snapshot);
    }}>
      <fieldset disabled={busy} className="grid gap-4 md:grid-cols-2">
        <label htmlFor="project-editor-name" className="text-sm">项目名称<Input id="project-editor-name" autoFocus required maxLength={160} className="mt-2 border-foreground/50" value={draft.name} onChange={(event) => setDraft({ ...draft, name: event.target.value })} /></label>
        <label htmlFor="project-editor-directory" className="text-sm">目录标识<Input id="project-editor-directory" required maxLength={512} className="mt-2 border-foreground/50 font-mono" value={draft.directoryID} onChange={(event) => setDraft({ ...draft, directoryID: event.target.value })} placeholder="projects/demo" aria-describedby="project-editor-directory-help" /><span id="project-editor-directory-help" className="mt-2 block text-sm text-muted-foreground">使用相对目录，例如 projects/demo。</span></label>
      </fieldset>
      <Card size="sm" className="mt-6 bg-muted/30">
        <CardContent className="p-4">
        <div className="flex flex-wrap items-end gap-3">
          <label htmlFor="project-editor-tool" className="min-w-48 flex-1 text-sm">采集工具<Select value={selectedTool} disabled={busy} onValueChange={(value) => {
            const tool = toolOptionList.find((item) => item.toolId === value);
            if (tool) { setSelectedTool(tool.toolId); setCaptureStatus(""); }
          }}><SelectTrigger id="project-editor-tool" className="mt-2 min-h-11 w-full border-foreground/50"><SelectValue /></SelectTrigger><SelectContent>{toolOptionList.map((tool) => <SelectItem key={tool.toolId} value={tool.toolId}>{tool.label}</SelectItem>)}</SelectContent></Select></label>
          <Button type="button" variant="outline" className="border-foreground/50" disabled={busy} aria-busy={isCapturing} aria-describedby="project-editor-capture-status" onClick={() => void capture()}><RefreshCw size={16} aria-hidden="true" />{isCapturing ? "读取中…" : draft.snapshot.toolList.some((tool) => tool.toolId === selectedTool) ? "更新此工具快照" : "读取并加入快照"}</Button>
        </div>
        <p className="mt-3 text-sm leading-5 text-muted-foreground">读取 Agent Dock 已保存的工具绑定，包括已禁用项。工具尚未配置时会提示原因。</p>
        <p id="project-editor-capture-status" role="status" aria-live="polite" className="mt-2 text-sm text-muted-foreground">{captureStatus}</p>
        </CardContent>
      </Card>
      <div className="mt-5 space-y-3">
        {draft.snapshot.toolList.map((tool) => <Card key={tool.toolId} size="sm">
          <div className="flex items-start justify-between gap-3"><div><h4 className="font-medium">{toolOptionList.find((option) => option.toolId === tool.toolId)?.label ?? tool.toolId}</h4><p className="mt-1 text-sm text-muted-foreground">{modeLabelMap[tool.mode]} · 工具版本 {tool.sourceRevision}</p></div><Button type="button" variant="ghost" disabled={busy} aria-label={`移除 ${tool.toolId} 快照`} onClick={() => setDraft({ ...draft, snapshot: { toolList: draft.snapshot.toolList.filter((item) => item.toolId !== tool.toolId) } })}><Trash2 size={16} aria-hidden="true" />移除</Button></div>
          <p className="mt-3 break-all text-sm"><span className="text-muted-foreground">Provider：</span>{tool.providerId ? `${tool.providerId} · 版本 ${tool.providerRevision ?? "未知"}` : "未配置"}</p>
          <div className="mt-3 rounded-md border bg-background p-3">{tool.providerBinding ? <><p className="mb-2 text-sm font-medium">模型绑定版本：{tool.providerBinding.revision ?? "不存在"}</p><ProjectProviderConfigurationView configuration={tool.providerBinding.configuration} /></> : <p className="text-sm">此快照未记录模型绑定；应用时保持当前映射。</p>}</div>
          <details className="mt-3 text-sm"><summary className="cursor-pointer rounded py-2 font-medium">资源绑定（{(tool.resourceSnapshotList?.length ?? 0) + tool.resourceIdList.length} 项）</summary><ul className="mt-2 max-h-64 space-y-2 overflow-auto">
            {tool.resourceSnapshotList?.map((resource) => <li key={`${resource.resourceKind}-${resource.resourceId}-${resource.targetPath ?? ""}`} className="rounded bg-muted/40 p-3"><div className="flex flex-wrap justify-between gap-2"><span className="font-medium">{resourceLabelMap[resource.resourceKind]} · {resource.enabled ? "绑定启用" : "绑定禁用"}</span><span className="text-muted-foreground">资源版本 {resource.revision} · 绑定版本 {resource.bindingRevision}</span></div><p className="mt-2 break-all font-mono text-muted-foreground">{resource.resourceId}</p>{resource.targetPath && <p className="mt-1 break-all">{resource.targetPath} · 顺序 {resource.sortOrder}</p>}</li>)}
            {tool.resourceIdList.map((id) => <li key={id} className="break-all rounded bg-muted/40 p-3">旧版引用：{id} · 版本未知</li>)}
          </ul></details>
        </Card>)}
        {!draft.snapshot.toolList.length && <Card size="sm" className="border-dashed"><CardContent className="p-6 text-center text-sm text-muted-foreground">尚未加入工具配置。可先保存项目信息，稍后补充快照。</CardContent></Card>}
      </div>
      {validation && <Alert id="project-editor-error" variant="destructive" className="mt-4" role="alert"><AlertTitle>项目快照无法保存</AlertTitle><AlertDescription className="break-words">{validation}</AlertDescription></Alert>}
      <div className="mt-5 flex justify-end gap-2"><Button type="button" variant="outline" className="border-foreground/50" disabled={busy} onClick={onClose}>取消</Button><Button type="submit" disabled={busy || (Boolean(project) && !isDirty)}><Check size={16} aria-hidden="true" />{busy && !isCapturing ? "保存中…" : "保存快照"}</Button></div>
    </form>
    </CardContent></Card>;
}

export function ProjectPreflightDialog({ name, result, operationStatus, applyError = "", pendingOperationID, busy, onApply, onPreviewResolutions, onResolutionDirtyChange, onRefreshOperation, onRollback, onPreviewNative, onClose }: { name: string; result: ProjectApplyResult; operationStatus?: OperationStatusResponse; applyError?: string; pendingOperationID?: string; busy: boolean; onApply: () => void; onPreviewResolutions: (resolutionList: ProjectConflictResolution[]) => void; onResolutionDirtyChange?: (dirty: boolean) => void; onRefreshOperation: () => void; onRollback: () => void; onPreviewNative: () => void; onClose: () => void }) {
  const conflictList = [
    ...result.toolConflictList.map((item) => ({ id: item.toolId, kind: "工具绑定", targetPath: null, ...item })),
    ...result.conflictList.map((item) => ({ id: item.resourceId, kind: item.resourceKind, ...item })),
  ];
  const [resolutionList, setResolutionList] = useState<ProjectConflictResolution[]>(result.resolutionList ?? []);
  useEffect(() => { setResolutionList(result.resolutionList ?? []); }, [result]);
  useEffect(() => { onResolutionDirtyChange?.(result.status === "preview" && resolutionList.length > 0); }, [onResolutionDirtyChange, result.status, resolutionList]);
  useEffect(() => () => onResolutionDirtyChange?.(false), [onResolutionDirtyChange]);
  const optionList = result.resolutionOptionList ?? [];
  const areChoicesComplete = optionList.length > 0 && resolutionList.length === optionList.length;
  const areChoicesReviewed = Boolean(areChoicesComplete && result.resolutionsReviewed && JSON.stringify(resolutionList) === JSON.stringify(result.resolutionList));
  const canApply = !conflictList.length || areChoicesReviewed;
  const hasConfigurationDiff = Boolean(result.configurationDiff && /^[a-f0-9]{64}$/.test(result.configurationDiff.currentStateHash));
  return <Dialog title={`${name} · 应用预检`} onClose={onClose} closeDisabled={busy}>
    <p role="status" className="text-sm">{result.nativeProjectionPending ? "Agent Dock 内部绑定已切换，原生工具投影待处理。" : result.status === "committed" ? "项目配置已应用。" : conflictList.length ? areChoicesReviewed ? "冲突处理已预检，请核对处理后差异再确认。" : `发现 ${optionList.length || conflictList.length} 项冲突，请逐项选择处理方式。` : "已保存的引用与版本检查通过。"}</p>
    <p className="mt-2 text-sm leading-5 text-muted-foreground">{result.nativeProjectionPending ? result.nativeProjectionBlockReason : "可先预检原生文件并确认写入，或仅应用内部绑定。原生预检会检查当前工具、文件与已核实能力。"}</p>
    {applyError && <Alert variant="destructive"><AlertTitle className="text-foreground">项目处理尚未确认</AlertTitle><AlertDescription className="break-words text-foreground"><p>{applyError}</p>{pendingOperationID && <p className="mt-2 break-all font-mono text-xs">原操作 ID：{pendingOperationID}</p>}<p className="mt-2">{pendingOperationID ? "重试会使用原操作；项目或资源已变化时，请关闭并刷新列表后重新预检。" : "处理方式已保留；项目或资源已变化时，请关闭并刷新列表后重新预检。"}</p></AlertDescription></Alert>}
    {result.nativeProjectionPending && <div className="mt-4 rounded-lg border border-amber-500/50 bg-amber-500/5 p-4 text-sm" role="region" aria-live="polite" aria-label="项目应用操作状态"><div className="flex flex-wrap items-start justify-between gap-3"><div><strong>内部配置提交：{operationStatus ? operationStatusLabel(operationStatus) : "已提交，待原生投影"}</strong>{operationStatus && <p className="mt-1 text-xs text-muted-foreground">阶段 {operationStatus.progressCurrent} / {operationStatus.progressTotal ?? 1} · 恢复状态：{operationStatus.recoveryState === "pending" ? "待处理" : operationStatus.recoveryState === "required" ? "需要恢复" : operationStatus.recoveryState === "completed" ? "已完成" : "无"}</p>}</div><Button variant="outline" className="min-h-9" disabled={busy} onClick={onRefreshOperation}>重新查询</Button></div><p className="mt-3 break-all font-mono text-[11px] text-muted-foreground">操作 ID：{result.operationId}</p>{operationStatus?.errorCode && <p className="mt-2 text-xs text-destructive">错误码：{operationStatus.errorCode}</p>}</div>}
    {conflictList.length > 0 && optionList.length === 0 && <div className="mt-4 overflow-x-auto"><Table className="text-left text-sm"><TableCaption className="sr-only">项目快照版本冲突明细</TableCaption><TableHeader><TableRow><TableHead className="p-2">对象</TableHead><TableHead className="p-2">快照版本</TableHead><TableHead className="p-2">当前版本</TableHead><TableHead className="p-2">原因</TableHead></TableRow></TableHeader><TableBody>{conflictList.map((item, index) => <TableRow key={`${item.kind}-${item.id}-${index}`} className="align-top"><TableCell className="max-w-44 break-all p-2"><p>{item.kind} · {item.toolId || "工具未知"}</p><p className="mt-1 font-mono text-muted-foreground">{item.id}</p>{item.targetPath && <p className="mt-1 break-all">{item.targetPath}</p>}</TableCell><TableCell className="p-2">{item.state === "version_unknown" ? "未知" : item.sourceRevision}</TableCell><TableCell className="p-2">{item.currentRevision ?? "不存在或不明确"}</TableCell><TableCell className="p-2">{conflictLabelMap[item.state]}</TableCell></TableRow>)}</TableBody></Table></div>}
    {optionList.length > 0 && <ProjectConflictChoices optionList={optionList} resolutionList={resolutionList} disabled={busy || Boolean(pendingOperationID) || result.status !== "preview"} onChange={setResolutionList} />}
    {result.status === "preview" && areChoicesComplete && !areChoicesReviewed && <p role="status" className="text-sm">处理方式尚未预检。下方保留上次预检差异，请先预览处理结果。</p>}
    <ProjectConfigurationDiffView diff={result.configurationDiff} isPreview={result.status === "preview"} isResolved={result.resolutionsReviewed} />
    <p className="mt-4 break-all text-sm text-muted-foreground">操作 ID：{result.operationId}</p>
    <div className="mt-5 flex flex-wrap justify-end gap-2"><Button variant="outline" disabled={busy} onClick={onClose}>关闭</Button>{result.nativeProjectionPending && operationStatus?.status === "accepted" && <Button variant="destructive" disabled={busy} onClick={onRollback}>回滚内部绑定</Button>}{optionList.length > 0 && result.status === "preview" && <Button variant="outline" disabled={busy || !areChoicesComplete || areChoicesReviewed || Boolean(pendingOperationID) || !hasConfigurationDiff} onClick={() => onPreviewResolutions(resolutionList)}>{busy ? "处理中…" : "预览处理结果"}</Button>}{canApply && result.status === "preview" && !pendingOperationID && <Button variant="outline" className="min-h-11" disabled={busy || !hasConfigurationDiff} onClick={onPreviewNative}>预检原生文件</Button>}{canApply && result.status === "preview" && <Button className="min-w-32" aria-busy={busy} disabled={busy || !hasConfigurationDiff} onClick={onApply}>{busy ? "应用中…" : applyError && pendingOperationID ? "重试原操作" : "应用内部配置"}</Button>}</div>
  </Dialog>;
}

function operationStatusLabel(status: OperationStatusResponse): string {
  const phaseLabelMap: Record<string, string> = { preparing: "准备中", committing: "提交中", waiting_user: "等待原生投影", completed: "已完成", failed: "失败", recovery_required: "需要恢复" };
  return phaseLabelMap[status.phase ?? status.status] ?? status.status;
}
