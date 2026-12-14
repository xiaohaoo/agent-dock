import { useEffect, useRef, useState } from "react";
import { ArrowLeft, RefreshCw } from "lucide-react";
import { api, errorMessage, type CliManagedInstallView } from "../api";
import { cliTaskIDPattern, validateCliTask } from "../lib/cli-task";
import { formatUTC } from "../lib/time";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Progress } from "./ui/progress";
import { DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogPrimitiveRoot, DialogTitle } from "./ui/dialog";

const statusLabelMap: Record<string, string> = { accepted: "待确认", running: "执行中", cancel_requested: "正在取消", completed: "受管选用已完成", recovery_required: "需要恢复", cancelled: "已取消", failed: "审查已失效" };
const intentLabelMap = { install: "安装", upgrade: "升级", restore_previous: "恢复前次版本" };
const artifactNameMap = { codex: "codex.exe", command_runner: "codex-command-runner.exe", sandbox_setup: "codex-windows-sandbox-setup.exe" };
const formatBytes = (count: number) => `${(count / 1024 / 1024).toFixed(1)} MiB`;

export function CliTaskPage({ connected, busy, operationID, onBusyChange, onBack }: {
  connected: boolean;
  busy: boolean;
  operationID: string;
  onBusyChange: (value: boolean) => void;
  onBack: () => void;
}) {
  const [selected, setSelected] = useState<CliManagedInstallView>();
  const [isLoading, setIsLoading] = useState(false);
  const [loadVersion, setLoadVersion] = useState(0);
  const [action, setAction] = useState<"start" | "resume" | "cancel">();
  const [confirmation, setConfirmation] = useState<{ kind: "start" | "resume" | "cancel"; view: CliManagedInstallView }>();
  const [notice, setNotice] = useState("");
  const [statusNotice, setStatusNotice] = useState("");
  const [now, setNow] = useState(Date.now());
  const generationRef = useRef(0);
  const mutationRef = useRef(false);
  const taskRef = useRef<CliManagedInstallView | undefined>(undefined);
  const readVersionRef = useRef(0);
  const statusEpochRef = useRef(0);
  const operation = selected?.operation;
  const isExpired = selected ? now >= selected.reviewExpiresAt : false;
  const totalBytes = selected?.release.artifactList.reduce((sum, artifact) => sum + artifact.size, 0) ?? 0;
  const isActive = operation && ["running", "cancel_requested"].includes(operation.status);
  const hasTaskError = operation?.status === "recovery_required" || operation?.status === "failed";
  const isLocked = busy || Boolean(action) || isLoading || Boolean(statusNotice);
  const intentLabel = selected ? intentLabelMap[selected.intent] : "安装";

  useEffect(() => {
    const generation = ++generationRef.current;
    let timer: ReturnType<typeof setTimeout> | undefined;
    if (taskRef.current?.operation.operationId.toLowerCase() !== operationID.toLowerCase()) { taskRef.current = undefined; setNotice(""); }
    setSelected(undefined); setConfirmation(undefined); setStatusNotice(""); setAction(undefined);
    if (!connected || !cliTaskIDPattern.test(operationID)) { setIsLoading(false); return () => { generationRef.current += 1; }; }
    setIsLoading(true);
    const poll = async () => {
      const epoch = ++statusEpochRef.current;
      const readVersion = readVersionRef.current;
      try {
        const view = await api.cliManagedInstallStatus(operationID);
        if (generation !== generationRef.current || epoch !== statusEpochRef.current || mutationRef.current || readVersion !== readVersionRef.current) return;
        validateCliTask(view, operationID, taskRef.current);
        taskRef.current = view; setSelected(view); setStatusNotice(""); setNow(Date.now());
        if (["accepted", "running", "cancel_requested"].includes(view.operation.status)) timer = setTimeout(() => void poll(), 1500);
      } catch (error) {
        if (generation !== generationRef.current || epoch !== statusEpochRef.current || mutationRef.current || readVersion !== readVersionRef.current) return;
        // 不保留可执行的旧详情；恢复读取成功前必须停止写入入口。
        setSelected(undefined); setConfirmation(undefined); setStatusNotice(errorMessage(error));
      } finally { if (generation === generationRef.current && epoch === statusEpochRef.current) setIsLoading(false); }
    };
    void poll();
    return () => { generationRef.current += 1; if (timer) clearTimeout(timer); };
  }, [connected, operationID, loadVersion]);

  useEffect(() => {
    if (operation?.status !== "accepted") return;
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [operation?.status]);

  const refreshStatus = () => { if (!busy && !mutationRef.current) setLoadVersion((version) => version + 1); };
  const runConfirmed = async () => {
    if (!confirmation || !connected || isLocked || mutationRef.current || !selected) return;
    const { kind, view } = confirmation;
    if (view.operation.status !== selected.operation.status || view.operation.cancelRequested !== selected.operation.cancelRequested || view.operation.cancellable !== selected.operation.cancellable || (kind === "start" && Date.now() >= view.reviewExpiresAt)) { setConfirmation(undefined); setNotice("任务状态或审查有效期已变化，请重新核对。"); return; }
    const generation = generationRef.current;
    const id = operationID;
    mutationRef.current = true; readVersionRef.current += 1; statusEpochRef.current += 1;
    setAction(kind); onBusyChange(true); setNotice("");
    try {
      const request = { operationId: id, expectedRevision: view.expectedRevision, confirm: true };
      const next = kind === "cancel" ? await api.cliManagedInstallCancel(id) : kind === "resume" ? await api.cliManagedInstallResume(request) : await api.cliManagedInstallStart(request);
      if (generation !== generationRef.current) return;
      validateCliTask(next, id, view);
      taskRef.current = next; setSelected(next); setConfirmation(undefined);
      setNotice(kind === "cancel" ? "取消请求已登记；运行中的任务会在安全边界结束。" : "任务已交给后台。可切换页面，稍后从原任务地址继续查看。");
    } catch (error) {
      if (generation !== generationRef.current) return;
      setNotice(errorMessage(error) + "（操作 ID：" + id + "）。请重新读取原任务，确认结果后再继续。");
      setSelected(undefined); setConfirmation(undefined);
      try {
        const next = await api.cliManagedInstallStatus(id);
        if (generation !== generationRef.current) return;
        validateCliTask(next, id, view); taskRef.current = next; setSelected(next); setStatusNotice("");
      } catch (readError) { if (generation === generationRef.current) setStatusNotice(errorMessage(readError)); }
    } finally {
      mutationRef.current = false;
      if (generation === generationRef.current) { setAction(undefined); onBusyChange(false); setLoadVersion((version) => version + 1); }
    }
  };

  return <div className="max-w-5xl space-y-5">
    <div className="flex flex-wrap items-start justify-between gap-3"><div><h2 className="text-2xl font-semibold">CLI 版本任务</h2><p className="mt-2 text-sm leading-6 text-muted-foreground">按原任务地址查询状态；刷新不会重新安装，运行任务不因离页取消。</p></div><Button variant="outline" disabled={busy || Boolean(action)} onClick={onBack}><ArrowLeft aria-hidden="true" />返回 CLI 管理</Button></div>
    {!connected ? <Alert><AlertTitle>尚未连接桌面程序</AlertTitle><AlertDescription>连接本地数据库后读取原版本任务。</AlertDescription></Alert> : !cliTaskIDPattern.test(operationID) ? <Alert variant="destructive" className="text-[color-mix(in_oklab,var(--destructive),var(--foreground)_25%)]"><AlertTitle>版本任务地址无效</AlertTitle><AlertDescription className="text-foreground">操作 ID 必须为 UUID v4，请从 CLI 任务列表重新进入。</AlertDescription></Alert> : <Card><CardHeader><CardTitle>原任务状态</CardTitle><CardDescription>操作 ID：<span className="break-all font-mono">{operationID}</span></CardDescription></CardHeader><CardContent className="space-y-4" aria-busy={isLoading}>
      {isLoading && <p role="status" className="text-sm text-muted-foreground">正在读取原任务…</p>}
      {notice && <Alert><AlertTitle>版本任务反馈</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}
      {statusNotice && <Alert variant="destructive" className="text-[color-mix(in_oklab,var(--destructive),var(--foreground)_25%)]"><AlertTitle>任务状态暂不可读</AlertTitle><AlertDescription className="break-words text-foreground">{statusNotice}</AlertDescription></Alert>}
      {!selected && !isLoading && <Button variant="outline" disabled={busy || Boolean(action)} onClick={refreshStatus}><RefreshCw aria-hidden="true" />重新读取原任务</Button>}

        {selected && operation && <section aria-labelledby="cli-task-heading" className="min-w-0 space-y-4 rounded-lg border p-4">
          <div className="flex flex-wrap items-start justify-between gap-3"><div className="min-w-0"><h3 id="cli-task-heading" className="font-medium">Codex {selected.release.version}</h3><p className="mt-1 text-sm text-muted-foreground">Windows x86_64 · 三个文件 · {formatBytes(totalBytes)}</p></div><Badge variant={hasTaskError ? "destructive" : "secondary"} className={hasTaskError ? "bg-card dark:bg-card" : undefined}>{statusLabelMap[operation.status] ?? operation.status}</Badge></div>
          <p className="break-all font-mono text-xs leading-5 text-muted-foreground" dir="ltr">操作 ID：{operation.operationId}</p>
          <p className="break-all text-sm">官方来源：github.com/openai/codex · rust-v{selected.release.version}</p>
          <p className="text-sm">操作：{intentLabel} · 当前声明版本：{selected.currentDeclaredVersion ?? "无可用声明"} → 目标 {selected.release.version}。声明版本不代表当前原生核实结果。</p>
          {operation.status === "accepted" && <p className="text-sm">{isExpired ? "本次审查已到期，请重新审查。" : `请在 ${formatUTC(selected.reviewExpiresAt)} 前确认；到期后需要重新审查。`}</p>}
          {isActive && (selected.intent === "restore_previous" ? <p role="status" className="text-sm leading-6">{operation.cancelRequested ? "正在取消，等待原生核实安全结束。" : "正在重新核实前次本地三件套与原生版本，核实完成后提交选用。此操作不下载。"} 可切换页面；退出前请等待结束或取消任务。</p> : <div className="space-y-2" role="region" aria-label="安装进度"><Progress className="h-2" value={Math.min(100, operation.progressCurrent / Math.max(1, totalBytes) * 100)} aria-label="已校验或接收的载荷字节" /><p role="status" className="text-sm leading-6">{operation.cancelRequested ? "正在取消，等待安全发布或原生进程结束。" : operation.progressCurrent >= totalBytes ? "载荷准备完成，正在核实原生版本并提交选用；提交成功后才算安装完成。" : `${formatBytes(operation.progressCurrent)} / ${formatBytes(totalBytes)}，正在准备载荷。`} 可切换页面；退出前请等待结束或取消任务。</p></div>)}
          {operation.status === "recovery_required" && <p className="text-sm leading-6">{intentLabel}中断，原清单与恢复依据已保留。继续将核对原选择和目标文件；若原选择已变化，请放弃本次任务后重新审查。</p>}
          {operation.status === "cancelled" && <p className="text-sm leading-6">任务已取消，已有恢复依据保留。再次执行需要新建审查。</p>}
          {operation.status === "completed" && <p role="status" className="text-sm leading-6">该操作的{intentLabel}与选用已完成（历史选用修订 {selected.selection?.revision ?? "未知"}）。当前文件与版本请重新检查，历史收据不会覆盖后续选用。</p>}
          {operation.errorCode && <Alert variant="destructive" className="text-[color-mix(in_oklab,var(--destructive),var(--foreground)_25%)]"><AlertTitle>版本任务未完成</AlertTitle><AlertDescription className="break-words text-foreground">错误码：{operation.errorCode}。{operation.status === "failed" ? "请重新审查官方版本。" : "可保留操作 ID 查询和处理。"}</AlertDescription></Alert>}
          <details className="rounded-md border p-3"><summary className="min-h-11 cursor-pointer text-sm font-medium focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring">查看三件套大小与 SHA256</summary><ul className="mt-3 space-y-3">{selected.release.artifactList.map((artifact) => <li key={artifact.kind} className="min-w-0 text-xs leading-5"><p className="break-all font-medium">{artifactNameMap[artifact.kind]} · {formatBytes(artifact.size)}</p><p className="mt-1 break-all font-mono text-muted-foreground" dir="ltr">{artifact.sha256}</p></li>)}</ul></details>
          <div className="flex flex-wrap gap-2">
            {operation.status === "accepted" && <Button disabled={!connected || isLocked || isExpired} onClick={() => setConfirmation({ kind: "start", view: selected })}>核对并开始{intentLabel}</Button>}
            {operation.status === "recovery_required" && <Button disabled={!connected || isLocked} onClick={() => setConfirmation({ kind: "resume", view: selected })}>核对并继续原任务</Button>}
            <Button variant="outline" disabled={!connected || isLocked} onClick={() => void refreshStatus()}><RefreshCw aria-hidden="true" />重新查询任务</Button>
            {(operation.cancellable || operation.status === "recovery_required") && <Button variant="outline" disabled={!connected || isLocked || operation.cancelRequested} onClick={() => setConfirmation({ kind: "cancel", view: selected })}>{operation.cancelRequested ? "取消已登记" : operation.status === "recovery_required" ? "放弃继续" : "取消任务"}</Button>}
          </div>
        </section>}
      </CardContent></Card>}
    <DialogPrimitiveRoot open={Boolean(confirmation)} onOpenChange={(open) => { if (!open && !action) setConfirmation(undefined); }}>
      <DialogContent className="max-h-[85vh] overflow-y-auto sm:max-w-lg" showCloseButton={false}><DialogHeader><DialogTitle>{confirmation?.kind === "cancel" ? "确认取消版本任务" : confirmation?.kind === "resume" ? "确认继续原版本任务" : `确认${confirmation ? intentLabelMap[confirmation.view.intent] ?? "安装" : "安装"}`}</DialogTitle><DialogDescription>{confirmation?.kind === "cancel" ? "运行任务会在安全边界结束，已保存的恢复依据会保留。取消后再次执行需要重新审查。" : confirmation?.view.intent === "restore_previous" ? "只重新核实前次本地三件套，并执行 codex --version 核实精确版本，再提交受管选用。此操作不下载，不重建缺失旧槽；核实失败保留当前选用。外部安装与 PATH 保持原样。" : "将下载并核实官方三件套，在私有目录执行 codex --version 核实精确版本，然后提交受管选用。外部安装与 PATH 保持原样。"}</DialogDescription></DialogHeader>
        {confirmation && <dl className="space-y-3 text-sm"><div><dt className="text-muted-foreground">当前声明版本 → 目标版本</dt><dd className="mt-1">{confirmation.view.currentDeclaredVersion ?? "无可用声明"} → Codex {confirmation.view.release.version} · Windows x86_64</dd></div><div><dt className="text-muted-foreground">{confirmation.view.intent === "restore_previous" ? "本地复核大小" : "下载大小"}</dt><dd className="mt-1">{formatBytes(confirmation.view.release.artifactList.reduce((sum, item) => sum + item.size, 0))}</dd></div><div><dt className="text-muted-foreground">官方来源</dt><dd className="mt-1 break-all">github.com/openai/codex/releases · rust-v{confirmation.view.release.version}</dd></div><div><dt className="text-muted-foreground">操作 ID</dt><dd className="mt-1 break-all font-mono text-xs leading-5">{confirmation.view.operation.operationId}</dd></div></dl>}
        <DialogFooter><Button variant="outline" autoFocus disabled={Boolean(action)} onClick={() => setConfirmation(undefined)}>返回</Button><Button variant={confirmation?.kind === "cancel" ? "destructive" : "default"} disabled={!connected || isLocked || confirmation?.kind === "start" && Date.now() >= confirmation.view.reviewExpiresAt} onClick={() => void runConfirmed()}>{action ? "正在登记…" : confirmation?.kind === "cancel" ? "确认取消" : confirmation?.kind === "resume" ? "确认继续" : `确认${confirmation ? intentLabelMap[confirmation.view.intent] ?? "安装" : "安装"}并选用`}</Button></DialogFooter>
      </DialogContent>
    </DialogPrimitiveRoot>
  </div>;
}
