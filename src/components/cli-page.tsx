import { useEffect, useRef, useState } from "react";
import { Download, Terminal } from "lucide-react";
import { api, errorMessage, type CliExecutable, type CliInstallIntent, type CliInstallPage, type CliPage } from "../api";
import { CliDiscoveryPanel } from "./cli-discovery-panel";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { validateCliTask } from "../lib/cli-task";

const statusLabelMap: Record<string, string> = { accepted: "待确认", running: "执行中", cancel_requested: "正在取消", completed: "受管选用已完成", recovery_required: "需要恢复", cancelled: "已取消", failed: "审查已失效" };
const intentLabelMap = { install: "安装", upgrade: "升级", restore_previous: "恢复前次版本" };

export function CliPageView({ connected, busy, cliPage, cliReadError, onBusyChange, onCheckVersions, onRetryRead, onOpenTask, onOpenBatch }: {
  connected: boolean;
  busy: boolean;
  cliPage: CliPage;
  cliReadError: string;
  onBusyChange: (value: boolean) => void;
  onCheckVersions: (executable?: CliExecutable, candidatePathID?: string) => void;
  onRetryRead: () => void;
  onOpenTask: (operationID: string) => void;
  onOpenBatch: () => void;
}) {
  const [taskPage, setTaskPage] = useState<CliInstallPage>();
  const [pendingOnly, setPendingOnly] = useState(true);
  const [refreshVersion, setRefreshVersion] = useState(0);
  const [isLoading, setIsLoading] = useState(false);
  const [action, setAction] = useState<"review">();
  const [notice, setNotice] = useState("");
  const [reviewedID, setReviewedID] = useState<string>();
  const [listNotice, setListNotice] = useState("");
  const mutationRef = useRef(false);
  const listEpochRef = useRef(0);
  const reviewIDRef = useRef<{ id: string; intent: CliInstallIntent } | undefined>(undefined);
  const mountedRef = useRef(true);
  useEffect(() => { if (reviewedID && !busy && !action) onOpenTask(reviewedID); }, [reviewedID, busy, action, onOpenTask]);
  const managed = cliPage.items.find((item) => item.executable === "codex")?.managed;
  const primaryIntent = managed ? "upgrade" : "install";
  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);

  useEffect(() => {
    if (!connected) { setTaskPage(undefined); return; }
    let disposed = false;
    listEpochRef.current += 1;
    setIsLoading(true); setListNotice("");
    void api.cliManagedInstallList(null, pendingOnly).then((page) => {
      if (!disposed) {
        if (!Array.isArray(page.items)) throw new Error("CLI 任务列表无效，请重新读取。");
        for (const item of page.items) validateCliTask(item, item.operation.operationId);
        setTaskPage(page);
      }
    }).catch((error: unknown) => { if (!disposed) setListNotice(errorMessage(error)); })
      .finally(() => { if (!disposed) setIsLoading(false); });
    return () => { disposed = true; listEpochRef.current += 1; };
  }, [connected, pendingOnly, refreshVersion]);

  const review = async (intent: CliInstallIntent) => {
    if (!connected || busy || mutationRef.current) return;
    mutationRef.current = true; setAction("review"); onBusyChange(true); setNotice("");
    const id = reviewIDRef.current?.intent === intent ? reviewIDRef.current.id : crypto.randomUUID();
    reviewIDRef.current = { id, intent };
    try {
      const view = validateCliTask(await api.cliManagedInstallReview(id, intent), id);
      if (view.intent !== intent) throw new Error("CLI 审查意图与请求不一致，请重试原审查。");
      if (mountedRef.current) { reviewIDRef.current = undefined; setReviewedID(view.operation.operationId); }
    } catch (error) { if (mountedRef.current) setNotice(`${errorMessage(error)}（审查 ID：${id}）。重试将查询同一操作。`); }
    finally { mutationRef.current = false; if (mountedRef.current) { setAction(undefined); onBusyChange(false); } }
  };
  const loadMore = async () => {
    if (!taskPage?.nextCursor || isLoading) return;
    const epoch = listEpochRef.current;
    setIsLoading(true);
    try {
      const page = await api.cliManagedInstallList(taskPage.nextCursor, pendingOnly);
      if (!Array.isArray(page.items)) throw new Error("CLI 任务列表无效，请重新读取。");
      for (const item of page.items) validateCliTask(item, item.operation.operationId);
      if (mountedRef.current && epoch === listEpochRef.current) { setTaskPage((previous) => ({ ...page, items: [...(previous?.items ?? []), ...page.items] })); setListNotice(""); }
    } catch (error) { if (mountedRef.current && epoch === listEpochRef.current) setListNotice(errorMessage(error)); }
    finally { if (mountedRef.current && epoch === listEpochRef.current) setIsLoading(false); }
  };
  const isLocked = busy || Boolean(action);
  return <div className="space-y-6">
    <Card><CardHeader><CardTitle>CLI 批量升级</CardTitle><CardDescription>逐工具审查后确认执行，保存每项结果与恢复依据。目前可升级 Windows x86_64 受管 Codex，其他工具明确报告不支持。</CardDescription></CardHeader><CardContent><Button variant="outline" disabled={isLocked} onClick={onOpenBatch}>打开批量升级</Button></CardContent></Card>
    <Card aria-labelledby="cli-install-heading">
      <CardHeader>
        <div className="flex flex-wrap items-start justify-between gap-4">
          <div className="min-w-0 flex-1 basis-64"><CardTitle id="cli-install-heading" role="heading" aria-level={2} className="flex items-center gap-2"><Terminal aria-hidden="true" className="size-5" />Codex 受管版本</CardTitle><CardDescription className="mt-2">从 OpenAI 官方 GitHub Release 审查 Windows x86_64 原始三件套，安装到程序旁的 config/cli；也可恢复前次受管版本。完整文件校验和精确原生版本核实通过后才选用。</CardDescription></div>
          <div className="flex flex-wrap gap-2"><Button disabled={!connected || isLocked} aria-busy={action === "review"} onClick={() => void review(primaryIntent)}><Download aria-hidden="true" />{action === "review" ? "正在审查版本…" : reviewIDRef.current?.intent === primaryIntent ? `重试原${intentLabelMap[primaryIntent]}审查` : `审查官方 Codex ${intentLabelMap[primaryIntent]}`}</Button>{managed?.previousArtifactOperationId && <Button variant="outline" disabled={!connected || isLocked} onClick={() => void review("restore_previous")}>{reviewIDRef.current?.intent === "restore_previous" ? "重试原恢复审查" : "审查恢复前次版本"}</Button>}</div>
        </div>
      </CardHeader>
      <CardContent className="space-y-4">
        <p className="text-sm leading-6 text-muted-foreground">受管安装与外部 PATH 安装分别管理。升级只接受高于当前声明版本的官方版本；恢复使用本地前次三件套，不下载。已选受管 Codex 用于已核实的配置和会话入口；其他工具与平台安装尚未开放；受管 Codex 批量升级请进入独立批次页。</p>
        {!connected && <Alert><AlertTitle>尚未连接桌面程序</AlertTitle><AlertDescription>连接桌面程序后可审查安装与读取任务。</AlertDescription></Alert>}
        {cliReadError && <Alert variant="destructive"><AlertTitle>CLI 发现读取失败</AlertTitle><AlertDescription className="flex flex-wrap items-center justify-between gap-3"><span>{cliReadError} {cliPage.items.length ? "已保留上一次成功发现结果。" : "当前没有可用的发现结果。"}</span><Button variant="outline" className="min-h-11 border-destructive/40" disabled={busy || !connected} onClick={onRetryRead}>重试发现</Button></AlertDescription></Alert>}
        {notice && <Alert aria-live="polite"><AlertTitle>版本任务反馈</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}
      </CardContent>
    </Card>
    <Card aria-labelledby="cli-task-list-heading">
      <CardHeader><div className="flex flex-wrap items-center justify-between gap-3"><div><CardTitle id="cli-task-list-heading" role="heading" aria-level={2}>版本任务</CardTitle><CardDescription className="mt-1">重开页面后可从记录中继续查询；中断任务继续执行前需要再次确认。</CardDescription></div><div className="flex flex-wrap gap-2"><Button variant="outline" disabled={!connected || isLoading || isLocked} onClick={() => setPendingOnly(!pendingOnly)}>{pendingOnly ? "查看全部记录" : "只看待处理"}</Button><Button variant="outline" disabled={!connected || isLoading || isLocked} onClick={() => setRefreshVersion((version) => version + 1)}>刷新列表</Button></div></div></CardHeader>
      <CardContent className="space-y-3" aria-busy={isLoading}>
        {listNotice && <Alert variant="destructive"><AlertTitle>任务列表读取失败</AlertTitle><AlertDescription className="break-words">{listNotice}{taskPage ? " 已保留上一次成功结果，可安全重试。" : " 当前没有可用的任务结果。"}</AlertDescription></Alert>}
        {isLoading && <p role="status" className="text-sm text-muted-foreground">正在读取任务记录…{taskPage ? "当前保留上一次成功结果。" : ""}</p>}
        {taskPage?.items.length === 0 && <p className="rounded-lg border border-dashed p-6 text-center text-sm text-muted-foreground">{pendingOnly ? "暂无待处理任务。可审查一次版本操作，或查看全部记录。" : "暂无版本任务记录。"}</p>}
        <ul className="space-y-2" aria-label="CLI 版本任务列表">{taskPage?.items.map((item) => <li key={item.operation.operationId} className="flex min-w-0 flex-wrap items-center justify-between gap-3 rounded-lg border p-3"><div className="min-w-0 flex-1 basis-48"><p className="text-sm font-medium">Codex {item.release.version} · {intentLabelMap[item.intent] ?? "安装"} · {statusLabelMap[item.operation.status] ?? item.operation.status}</p><p className="mt-1 break-all font-mono text-xs leading-5 text-muted-foreground">{item.operation.operationId}</p></div><Button variant="outline" disabled={!connected || isLocked} aria-label={`查看 Codex ${item.release.version} 任务 ${item.operation.operationId}`} onClick={() => onOpenTask(item.operation.operationId)}>查看任务</Button></li>)}</ul>
        {taskPage?.hasMore && <Button variant="outline" disabled={isLoading || isLocked} onClick={() => void loadMore()}>加载更多记录</Button>}
      </CardContent>
    </Card>
    <CliDiscoveryPanel cliPage={cliPage} busy={busy || !connected} onCheckVersions={onCheckVersions} />
  </div>;
}
