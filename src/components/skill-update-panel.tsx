import { useEffect, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { api, errorMessage } from "../api";
import { validateSkillUpdateStatus as validateStatus } from "../lib/skill-update";
import type { OperationStatusResponse, Skill, SkillUpdateResult, SkillUpdateStatusView } from "../api";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "./ui/card";
import { Checkbox } from "./ui/checkbox";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Progress } from "./ui/progress";
import { DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogPrimitiveRoot, DialogTitle } from "./ui/dialog";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "./ui/table";

const statusLabelMap: Record<string, string> = { updated: "已更新", update_available: "可更新", up_to_date: "已是最新", failed: "失败", cancelled: "已取消" };
const uuidV4 = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
type UpdateRequest = Parameters<typeof api.updateSkills>[0];


export function SkillUpdatePanel({ skillList, connected, busy, hasMore, onLoadMore, onBusyChange, onDirty, onUpdated }: {
  skillList: Skill[];
  connected: boolean;
  busy: boolean;
  hasMore: boolean;
  onLoadMore: () => void;
  onBusyChange: (value: boolean) => void;
  onDirty: (value: boolean) => void;
  onUpdated: () => void;
}) {
  const [selectedIDSet, setSelectedIDSet] = useState<Set<string>>(new Set());
  const [query, setQuery] = useSearchParams();
  const operationID = (query.get("operationId") ?? "").toLowerCase();
  const hasOperation = query.has("operationId");
  const isValidAddress = !hasOperation || query.getAll("operationId").length === 1 && uuidV4.test(operationID);
  const [operation, setOperation] = useState<OperationStatusResponse>();
  const [result, setResult] = useState<SkillUpdateResult>();
  const [isRunning, setIsRunning] = useState(false);
  const [isCancelling, setIsCancelling] = useState(false);
  const [notice, setNotice] = useState("");
  const [statusError, setStatusError] = useState("");
  const [task, setTask] = useState<SkillUpdateStatusView>();
  const [confirmation, setConfirmation] = useState<UpdateRequest>();
  const [reloadVersion, setReloadVersion] = useState(0);
  const [isLoading, setIsLoading] = useState(false);
  const generationRef = useRef(0);
  const runningRef = useRef(false);
  const cancellingRef = useRef(false);
  const taskRef = useRef<SkillUpdateStatusView | undefined>(undefined);
  const requestRef = useRef<UpdateRequest | undefined>(undefined);
  const statusEpochRef = useRef(0);
  const candidateList = skillList.filter((item) => item.repositoryId);
  const selectedList = candidateList.filter((item) => selectedIDSet.has(item.skillId));

  useEffect(() => () => { generationRef.current += 1; }, []);
  useEffect(() => { onDirty(!hasOperation && selectedIDSet.size > 0); return () => onDirty(false); }, [hasOperation, selectedIDSet, onDirty]);
  useEffect(() => {
    setTask(undefined); setOperation(undefined); setResult(undefined); setStatusError("");
    if (taskRef.current?.operation.operationId !== operationID) taskRef.current = undefined;
    if (!connected || !hasOperation || !isValidAddress) { setIsLoading(false); return; }
    const generation = generationRef.current;
    let disposed = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    setIsLoading(true);
    const poll = async () => {
      const epoch = ++statusEpochRef.current;
      try {
        const next = await api.skillUpdateStatus(operationID);
        if (disposed || generation !== generationRef.current || epoch !== statusEpochRef.current) return;
        validateStatus(next, operationID, requestRef.current?.operationId === operationID ? requestRef.current : undefined, taskRef.current);
        taskRef.current = next; setTask(next); setOperation(next.operation); setResult({ operationId: operationID, action: next.action, itemList: next.itemList }); setStatusError("");
        if (["accepted", "running", "cancel_requested"].includes(next.operation.status)) timer = setTimeout(() => void poll(), 1000);
      } catch (error) {
        if (!disposed && generation === generationRef.current && epoch === statusEpochRef.current) { setTask(undefined); setOperation(undefined); setResult(undefined); setConfirmation(undefined); setStatusError(`原任务暂时不可读：${errorMessage(error)}`); }
      } finally {
        if (!disposed && epoch === statusEpochRef.current) setIsLoading(false);
      }
    };
    timer = setTimeout(() => void poll(), runningRef.current ? 200 : 0);
    return () => { disposed = true; if (timer) clearTimeout(timer); statusEpochRef.current += 1; };
  }, [connected, operationID, hasOperation, isValidAddress, reloadVersion]);

  const update = async () => {
    if (!confirmation || !connected || busy || isRunning || runningRef.current || hasOperation && (!task?.canResume || statusError)) return;
    const request = confirmation;
    if (hasOperation && (request.operationId !== operationID || !task?.targetList || JSON.stringify(request.targetList) !== JSON.stringify(task.targetList))) return;
    const generation = ++generationRef.current;
    const nextOperationID = request.operationId;
    requestRef.current = request; statusEpochRef.current += 1;
    runningRef.current = true;
    setOperation(undefined); setResult(undefined); setTask(undefined); setConfirmation(undefined); onDirty(false);
    setNotice(""); setStatusError(""); setIsCancelling(false); setIsRunning(true); onBusyChange(true);
    if (!hasOperation) setQuery({ operationId: nextOperationID }, { replace: true, state: { navigationIntent: "record-operation" } });
    else setReloadVersion(version => version + 1);
    try {
      const updated = await api.updateSkills(request);
      if (generation !== generationRef.current) return;
      if (updated.operationId !== nextOperationID || updated.action !== request.action || !Array.isArray(updated.itemList) || updated.itemList.length !== request.targetList.length || new Set(updated.itemList.map(item => item.skillId)).size !== updated.itemList.length || updated.itemList.some(item => !request.targetList.some(target => target.skillId === item.skillId))) throw new Error("批量结果与原请求不一致");
      if (updated.itemList.some(item => !["updated", "update_available", "up_to_date", "failed", "cancelled"].includes(item.status) || request.action === "check" && item.status === "updated" || request.action === "apply" && item.status === "update_available")) throw new Error("批量逐项结果与原动作不一致");
      setNotice("原批次已返回，正在读取持久结果。");
    } catch (error) {
      if (generation === generationRef.current) setNotice(`${errorMessage(error)}。只重新读取原任务，不自动重发；中断更新须再次确认恢复。`);
    } finally {
      if (generation === generationRef.current) {
        // 终态读回与结果属于同一批任务，不用轮询快照代替提交结果。
        statusEpochRef.current += 1;
        try {
          const next = validateStatus(await api.skillUpdateStatus(nextOperationID), nextOperationID, request, taskRef.current);
          if (generation === generationRef.current) {
            taskRef.current = next; setTask(next); setOperation(next.operation); setResult({ operationId: nextOperationID, action: next.action, itemList: next.itemList });
            if (next.operation.cleanupStatus === "failed") setNotice((current) => `${current} 旧版本备份未能全部清理，已保留现场。`);
            if (request.action === "apply") onUpdated();
          }
        } catch (error) {
          if (generation === generationRef.current) { setTask(undefined); setOperation(undefined); setResult(undefined); setStatusError(`终态暂时不可读：${errorMessage(error)}`); }
        }
        if (generation === generationRef.current) {
          runningRef.current = false; setIsRunning(false); if (!cancellingRef.current) onBusyChange(false); setReloadVersion(version => version + 1);
        }
      }
    }
  };
  const cancel = async () => {
    if (!operationID || isCancelling || !connected || !task || !operation?.cancellable || operation.cancelRequested || !["accepted", "running", "cancel_requested"].includes(operation.status) || ["publishing", "committing"].includes(operation.phase ?? "")) return;
    const generation = generationRef.current;
    cancellingRef.current = true; onBusyChange(true);
    statusEpochRef.current += 1;
    setIsCancelling(true);
    try {
      const status = await api.cancelOperation(operationID);
      statusEpochRef.current += 1;
      if (status.operationId !== operationID || status.operationKind !== "skill_install" || status.ownerKind !== "app" || status.ownerId != null) throw new Error("取消结果归属不符，请重新读取原任务");
      if (generation === generationRef.current) { setOperation(status); setStatusError(""); }
    } catch (error) {
      if (generation === generationRef.current) { setTask(undefined); setOperation(undefined); setResult(undefined); setStatusError(errorMessage(error)); }
    } finally {
      if (generation === generationRef.current) { cancellingRef.current = false; setIsCancelling(false); if (!runningRef.current) onBusyChange(false); setReloadVersion(version => version + 1); }
    }
  };
  const choose = (action: UpdateRequest["action"]) => { if (connected && !busy && !hasOperation && selectedList.length > 0 && selectedList.length <= 100) setConfirmation({ operationId: crypto.randomUUID(), action, targetList: selectedList.map(item => ({ skillId: item.skillId, expectedRevision: item.revision })), confirm: true }); };
  if (!connected) return <Alert><AlertTitle>尚未连接桌面程序</AlertTitle><AlertDescription>连接本地数据库后选择或查询批量任务。</AlertDescription></Alert>;
  if (!isValidAddress) return <Alert variant="destructive"><AlertTitle>任务地址无效</AlertTitle><AlertDescription>操作 ID 必须是唯一 UUID v4，请重新打开更新页面。</AlertDescription></Alert>;
  return <Card size="sm" className="mb-5" aria-labelledby="skill-update-heading">
    <CardHeader><CardTitle id="skill-update-heading">版本检查与批量更新</CardTitle><p className="text-sm text-muted-foreground">{hasOperation ? "刷新只读取原批次，原目标与逐项收据独立于当前 Skills 分页；已发布的更新会保留。" : "从当前已加载的 GitHub Skills 中选择本次目标，每批最多 100 项。可加载更多；已发布的更新会保留。"}</p></CardHeader>
    <CardContent className="space-y-4">
      {!hasOperation && <details open><summary className="cursor-pointer rounded py-3 text-sm focus-visible:outline-2 focus-visible:outline-ring">选择更新目标（已选 {selectedList.length} / 可选 {candidateList.length}）</summary>
        <div className="mt-2 flex flex-wrap gap-2"><Button type="button" variant="outline" disabled={busy || isRunning || !candidateList.length} onClick={() => setSelectedIDSet(new Set(candidateList.slice(0, 100).map((item) => item.skillId)))}>选择前 {Math.min(candidateList.length, 100)} 项</Button><Button type="button" variant="ghost" disabled={busy || isRunning || !selectedIDSet.size} onClick={() => setSelectedIDSet(new Set())}>清空选择</Button></div>
        <div className="mt-2 max-h-64 space-y-1 overflow-y-auto">{candidateList.map((item) => <label key={item.skillId} htmlFor={`skill-update-${item.skillId}`} className="flex min-h-11 items-center gap-3 rounded border px-3 py-2 text-sm"><Checkbox id={`skill-update-${item.skillId}`} checked={selectedIDSet.has(item.skillId)} disabled={busy || isRunning || (!selectedIDSet.has(item.skillId) && selectedList.length >= 100)} onCheckedChange={(checked) => setSelectedIDSet((current) => { const nextSet = new Set(current); if (checked === true) nextSet.add(item.skillId); else nextSet.delete(item.skillId); return nextSet; })} /><span className="min-w-0 break-all">{item.name}<span className="ml-2 text-xs text-muted-foreground">{item.installedVersion || "版本未知"}</span></span></label>)}{!candidateList.length && <p className="py-3 text-sm text-muted-foreground">当前没有可检查的 GitHub 来源 Skill。</p>}</div>
      </details>}
      <div className="flex flex-wrap gap-2">{!hasOperation && <>{hasMore && <Button variant="outline" disabled={busy} onClick={onLoadMore}>加载更多 Skills</Button>}<Button type="button" variant="outline" disabled={busy || isRunning || !selectedList.length} onClick={() => choose("check")}>检查所选更新</Button><Button type="button" disabled={busy || isRunning || !selectedList.length} onClick={() => choose("apply")}>更新所选 Skills</Button></>}{task?.canResume && <Button disabled={busy || isRunning || Boolean(statusError)} onClick={() => task.targetList && setConfirmation({ operationId: operationID, action: task.action, targetList: task.targetList, confirm: true })}>继续原批次</Button>}{operation && ["accepted", "running", "cancel_requested"].includes(operation.status) && <Button type="button" variant="outline" disabled={isCancelling || !operation.cancellable || operation.cancelRequested || ["publishing", "committing"].includes(operation.phase ?? "")} onClick={() => void cancel()}>{operation.cancelRequested ? "已请求取消" : isCancelling ? "正在请求取消…" : "取消剩余任务"}</Button>}{hasOperation && <Button variant="outline" disabled={(busy && !isRunning) || isCancelling || isLoading} onClick={() => setReloadVersion(version => version + 1)}>重新读取原任务</Button>}</div>
      {isLoading && <p role="status" className="text-sm text-muted-foreground">正在读取原任务…</p>}
      {operation && <p className="text-sm">{task?.action === "check" ? "检查更新" : "更新 Skills"} · {operation.status === "recovery_required" ? "需要恢复" : operation.status === "completed" ? "已处理完成" : operation.status === "cancelled" ? "已取消" : operation.status === "failed" ? "未完成" : "处理中"} · 原目标 {operation.progressTotal} 项</p>}
      {task?.canResume && <Alert><AlertTitle>原批次需要恢复</AlertTitle><AlertDescription>沿原 ID 核对原目标及检查点，明确确认后继续，已提交项不会重做。</AlertDescription></Alert>}
      {task && task.targetList === null && <p className="text-sm text-muted-foreground">旧版终态未保留目标修订，仅展示原收据，不构造恢复参数。</p>}
      {task?.operation.status === "recovery_required" && !task.canResume && <p className="text-sm">检查任务不能恢复；可返回并显式新建检查，查看不会自动联网。</p>}
      {operation?.errorCode && <p className="break-all text-sm">任务错误码：{operation.errorCode}</p>}
      {result && <p role="status" className="text-sm text-muted-foreground">已记录 {result.itemList.length} 项结果，失败 {result.itemList.filter(item => item.status === "failed").length} 项，取消 {result.itemList.filter(item => item.status === "cancelled").length} 项；未记录项不代表成功。</p>}
      {operation?.cleanupStatus === "failed" && <p className="text-sm">旧版本备份清理未完成，可返回安装恢复区处理。</p>}
      {(isRunning || operation && ["accepted", "running", "cancel_requested"].includes(operation.status)) && (() => {
        const progressTotal = operation?.progressTotal || requestRef.current?.targetList.length || selectedList.length || 1;
        const progressCurrent = Math.min(operation?.progressCurrent ?? 0, progressTotal);
        const isPublishing = operation?.phase === "publishing" || operation?.phase === "committing";
        const phaseLabel = operation?.cancelRequested ? "正在取消" : isPublishing ? "正在发布" : "正在处理";
        return <Card size="sm" role="status" aria-live="polite" aria-busy="true" className="border-primary/40 bg-primary/5"><CardContent className="space-y-3 p-4"><div className="flex flex-wrap items-center justify-between gap-2"><p className="text-sm font-medium">{operation?.cancelRequested ? "正在取消尚未发布的项…" : isPublishing ? "正在发布当前 Skill，请等待原子提交完成。" : task?.action === "check" || requestRef.current?.action === "check" ? "正在检查已确认的 GitHub 来源…" : "正在下载、校验并处理所选 Skills…"}</p><Badge variant={operation?.cancelRequested ? "secondary" : isPublishing ? "default" : "outline"}>{phaseLabel}</Badge></div><div className="flex items-center justify-between gap-3 text-xs text-foreground"><span>已处理 {progressCurrent} / {progressTotal} 项</span><span>{Math.round((progressCurrent / progressTotal) * 100)}%</span></div><Progress value={(progressCurrent / progressTotal) * 100} aria-label="批量 Skill 处理进度" /><p className="text-xs text-foreground">取消在下载文件、暂存条目或 Skill 之间生效；当前网络读取可能需要等待超时，发布阶段不会强行中断。</p></CardContent></Card>;
      })()}
      {notice && <Alert aria-live="polite"><AlertTitle>批量更新结果</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}
      {statusError && <Alert variant="destructive" className="text-[color-mix(in_oklab,var(--destructive),var(--foreground)_25%)]"><AlertTitle>原任务暂不可读</AlertTitle><AlertDescription className="break-words text-foreground">{statusError}</AlertDescription></Alert>}
      {operationID && <p className="break-all font-mono text-xs text-muted-foreground">操作 ID：{operationID}</p>}
      {task?.targetList && <details><summary className="min-h-11 cursor-pointer text-sm focus-visible:outline-2 focus-visible:outline-ring">查看原目标与修订</summary><ul className="space-y-2 text-xs">{task.targetList.map(target => <li key={target.skillId} className="break-all font-mono text-muted-foreground">{target.skillId} · revision {target.expectedRevision}</li>)}</ul></details>}
      {result && <div className="overflow-x-auto"><Table className="min-w-[42rem]"><TableHeader><TableRow><TableHead scope="col">Skill</TableHead><TableHead scope="col">结果</TableHead><TableHead scope="col">当前 / 远端版本</TableHead><TableHead scope="col">错误</TableHead></TableRow></TableHeader><TableBody>{result.itemList.map((item) => <TableRow key={item.skillId}><TableCell className="max-w-56 whitespace-normal break-all">{skillList.find((skill) => skill.skillId === item.skillId)?.name ?? item.skillId}<p className="mt-1 break-all font-mono text-xs text-muted-foreground">{item.skillId}</p></TableCell><TableCell><Badge variant="outline">{statusLabelMap[item.status] ?? item.status}</Badge></TableCell><TableCell className="max-w-48 whitespace-normal break-all font-mono text-xs">{item.currentVersion ?? "未知"}<br />{item.latestVersion ?? "未知"}</TableCell><TableCell className="max-w-48 whitespace-normal break-all font-mono text-xs">{item.errorCode ?? "—"}</TableCell></TableRow>)}</TableBody></Table></div>}
      <DialogPrimitiveRoot open={Boolean(confirmation)} onOpenChange={open => { if (!open && !isRunning) setConfirmation(undefined); }}><DialogContent className="max-h-[85vh] overflow-y-auto sm:max-w-lg" showCloseButton={false}><DialogHeader><DialogTitle>{hasOperation ? "确认恢复原批次" : confirmation?.action === "check" ? "确认检查更新" : "确认批量更新"}</DialogTitle><DialogDescription>{confirmation?.action === "check" ? "将向已登记的 GitHub 来源检查版本，不替换本地 Skill 文件。" : "将下载、校验并逐项发布 Skill；已发布项不会因后续失败或取消回滚。工具原生文件仍需按原同步流程处理。"}</DialogDescription></DialogHeader><p className="text-sm">本次目标 {confirmation?.targetList.length ?? 0} 项</p><ul className="max-h-56 space-y-2 overflow-y-auto text-sm">{confirmation?.targetList.map(target => <li key={target.skillId} className="break-all">{skillList.find(skill => skill.skillId === target.skillId)?.name ?? target.skillId}<span className="mt-1 block font-mono text-xs text-muted-foreground">{target.skillId} · revision {target.expectedRevision}</span></li>)}</ul><p className="break-all font-mono text-xs text-muted-foreground">操作 ID：{confirmation?.operationId}</p><DialogFooter><Button variant="outline" autoFocus disabled={isRunning} onClick={() => setConfirmation(undefined)}>返回</Button><Button disabled={!connected || busy || isRunning} onClick={() => void update()}>{hasOperation ? "确认继续原批次" : confirmation?.action === "check" ? "确认检查" : "确认更新"}</Button></DialogFooter></DialogContent></DialogPrimitiveRoot>
    </CardContent>
  </Card>;
}
