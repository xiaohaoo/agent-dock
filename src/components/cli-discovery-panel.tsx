import { useEffect, useRef, useState } from "react";
import { api, errorMessage, type CliExecutable, type CliPage } from "../api";
import { formatUTC } from "../lib/time";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";

const toolNameMap = { claude_code: "Claude Code", codex: "Codex", gemini_cli: "Gemini CLI" };
const launcherLabelMap = { native_executable: ".exe 入口", command_script: ".cmd 入口", unix_entry: "Unix 入口" };
const updateLabelMap: Record<string, string> = {
  update_available: "有可用更新",
  up_to_date: "已是 npm 最新版",
  installed_newer: "本机版本较新",
  current_unknown: "当前版本未知，无法比较",
  unsupported_current_version: "当前版本格式不支持比较",
  ambiguous_installation: "安装归属待核对，暂不比较",
  not_installed: "尚未安装",
  latest_unavailable: "最新版本查询失败",
  managed_unavailable: "受管版本核实失败，暂不比较更新",
};

export function CliDiscoveryPanel({ cliPage, busy, onCheckVersions }: {
  cliPage: CliPage;
  busy: boolean;
  onCheckVersions: (executable?: CliExecutable, candidatePathID?: string) => void;
}) {
  const [checkedPage, setCheckedPage] = useState<CliPage>();
  const [operationID, setOperationID] = useState<string>();
  const [notice, setNotice] = useState("");
  const [isCancelling, setIsCancelling] = useState(false);
  const activeOperationRef = useRef<string | undefined>(undefined);
  const isCheckingLatest = Boolean(operationID);
  useEffect(() => {
    const activeID = activeOperationRef.current;
    activeOperationRef.current = undefined;
    setCheckedPage(undefined); setOperationID(undefined); setIsCancelling(false); setNotice("");
    if (activeID) void api.cliCancelCheck(activeID).catch(() => {});
  }, [cliPage]);
  useEffect(() => () => {
    const activeID = activeOperationRef.current;
    activeOperationRef.current = undefined;
    if (activeID) void api.cliCancelCheck(activeID).catch(() => {});
  }, []);
  const checkLatest = async (executable?: CliExecutable, candidatePathID?: string) => {
    if (busy || activeOperationRef.current) return;
    const nextOperationID = crypto.randomUUID();
    activeOperationRef.current = nextOperationID;
    setOperationID(nextOperationID);
    setNotice("");
    try {
      const page = await api.cliCheckLatest(nextOperationID, { executable, candidatePathId: candidatePathID });
      if (activeOperationRef.current === nextOperationID) {
        if (executable && (page.items.length !== 1 || page.items[0].executable !== executable
          || candidatePathID && (page.items[0].installPathId !== candidatePathID
            || !page.items[0].candidateList.some((candidate) => candidate.installPathId === candidatePathID)))) {
          throw new Error("版本检查返回的工具或候选不一致，请重新检查");
        }
        setCheckedPage((previous) => executable
          ? { ...(previous ?? cliPage), items: (previous ?? cliPage).items.map((item) => item.executable === executable ? page.items[0] : item) }
          : page);
        setNotice(`${executable ? toolNameMap[executable] : "全部工具"}${candidatePathID ? "所选候选" : ""}版本检查已完成。npm latest 结果不会改变工具兼容版本或自动安装更新。`);
      }
    } catch (error) {
      if (activeOperationRef.current === nextOperationID) setNotice(`${errorMessage(error)}，本次未更新结果。`);
    } finally {
      if (activeOperationRef.current === nextOperationID) {
        activeOperationRef.current = undefined;
        setOperationID(undefined);
        setIsCancelling(false);
      }
    }
  };
  const cancelCheck = async () => {
    const activeID = activeOperationRef.current;
    if (!activeID || isCancelling) return;
    setIsCancelling(true);
    try {
      const accepted = await api.cliCancelCheck(activeID);
      if (activeOperationRef.current === activeID && !accepted) {
        setNotice("未找到活动检查，取消尚未确认；若检查仍在进行，请重试取消。");
        setIsCancelling(false);
      }
    } catch (error) {
      if (activeOperationRef.current === activeID) { setNotice(errorMessage(error)); setIsCancelling(false); }
    }
  };
  const checkCurrent = (executable?: CliExecutable, candidatePathID?: string) => {
    setCheckedPage(undefined);
    setNotice("");
    onCheckVersions(executable, candidatePathID);
  };
  return <Card aria-labelledby="cli-discovery-heading">
    <CardHeader>
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 flex-1 basis-64">
          <CardTitle id="cli-discovery-heading">CLI 工具发现</CardTitle>
          <CardDescription className="mt-1">查看安装位置与版本。最新版本来自各工具官方 npm 包的 latest 标签，其他安装渠道可能不同；选择候选只用于本次检查。</CardDescription>
        </div>
        <div className="flex flex-wrap gap-2"><Button type="button" variant="outline" disabled={busy || isCheckingLatest} onClick={() => checkCurrent()}>检查当前版本</Button><Button type="button" disabled={busy || isCheckingLatest} aria-busy={isCheckingLatest} onClick={() => void checkLatest()}>{isCheckingLatest ? "正在检查版本…" : "检查版本与更新"}</Button>{isCheckingLatest && <Button type="button" variant="outline" disabled={isCancelling} onClick={() => void cancelCheck()}>{isCancelling ? "正在取消…" : "取消检查"}</Button>}</div>
      </div>
    </CardHeader>
    <CardContent>
      {isCheckingLatest && <p role="status" className="mb-3 text-sm text-muted-foreground">{isCancelling ? "正在结束版本探测与网络请求，请等待…" : "正在核实本机版本并查询 npm 最新版本；最长等待两分钟。"}</p>}
      {notice && <Alert aria-live="polite" className="mb-3"><AlertTitle>CLI 版本检查反馈</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}
      <div className="space-y-3" aria-live="polite" aria-busy={busy || isCheckingLatest}>
        {(checkedPage ?? cliPage).items.map((item) => {
          const toolName = toolNameMap[item.executable];
          const hasDuplicate = item.discoveryStatus === "duplicate";
          const discoveryLabel = item.discoveryStatus === "managed_unavailable" ? "受管版本不可用" : hasDuplicate ? `${item.candidateCount} 个候选，需人工核对` : item.discoveryStatus === "found" ? "已发现" : "未发现";
          const updateLabel = updateLabelMap[item.updateStatus] ?? "尚未查询最新版本";
          return <section key={item.executable} aria-label={`${toolName} 状态`} className="min-w-0 rounded-lg border bg-card p-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-2"><h3 className="text-sm font-medium">{toolName}</h3><Badge variant="outline">{discoveryLabel}</Badge></div>
              <div className="flex flex-wrap items-center gap-2"><Badge variant="secondary">当前版本：{item.version ?? "未知"}</Badge><Button type="button" variant="outline" disabled={busy || isCheckingLatest} aria-label={`检查 ${toolName} 版本与更新`} onClick={() => void checkLatest(item.executable)}>检查此工具更新</Button></div>
            </div>
            <p className="mt-2 text-xs text-muted-foreground">{hasDuplicate && item.latest && item.version && item.installPathId ? "本次所选候选：" : ""}{updateLabel}{item.latest?.status === "available" ? ` · npm latest：${item.latest.version}` : ""}</p>
            {item.managed && <div className="mt-3 space-y-2 rounded-md border bg-background p-3 text-xs leading-5">
              <div className="flex flex-wrap items-center gap-2"><span className="font-medium">Agent Dock 受管版本</span><Badge variant={item.managed.status === "verification_failed" ? "destructive" : "outline"}>{item.managed.status === "runtime_verified" ? "原生版本已核实" : item.managed.status === "files_verified" ? "文件已核实，尚未运行核实" : "核实失败"}</Badge></div>
              <p>声明版本：{item.managed.declaredVersion ?? "未知"} · 选用记录修订 {item.managed.revision}</p>
              <p className="break-all" dir="ltr">准备记录：{item.managed.artifactOperationId}</p>
              {item.managed.previousArtifactOperationId && <p className="break-all" dir="ltr">前次准备记录：{item.managed.previousArtifactOperationId}</p>}
              {item.managed.errorCode && <Alert variant="destructive"><AlertTitle>受管版本核实失败</AlertTitle><AlertDescription>（{item.managed.errorCode}）请检查文件后重试。选用记录保持不变。</AlertDescription></Alert>}
              <p className="text-muted-foreground">已选受管版本用于配置编辑、Provider 直连切换、会话索引与恢复命令；使用前会重新核实，选用变化后需重新审查配置。</p>
            </div>}
            {item.latest && <div className="mt-2 space-y-1 text-xs leading-5 text-muted-foreground"><p className="break-all">来源：{item.latest.packageName} · npm latest</p><p className="break-all" dir="ltr">{item.latest.sourceUrl}</p><p>查询于 {formatUTC(item.latest.checkedAt)}</p>{item.latest.status === "failed" && <Alert variant="destructive"><AlertTitle>最新版本暂不可用</AlertTitle><AlertDescription>（{item.latest.errorCode}）请稍后重试。</AlertDescription></Alert>}</div>}
            {item.lastError && <Alert variant="destructive" className="mt-2"><AlertTitle>版本检查失败</AlertTitle><AlertDescription>（{item.lastError}）请检查安装位置和运行权限。</AlertDescription></Alert>}
            {item.candidateList.length > 0 && <ul className="mt-3 space-y-2" aria-label={`${toolName} 安装候选`}>
              {item.candidateList.map((candidate, index) => <li key={candidate.installPathId} className="min-w-0 rounded-md border bg-background p-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="text-xs text-muted-foreground">候选 {index + 1} · {candidate.source === "agent_dock" ? "Agent Dock" : "PATH"} · {launcherLabelMap[candidate.launcherKind]}{candidate.permissionStatus === "read_only" ? " · 文件只读" : ""}</span>
                  {(hasDuplicate || item.managed?.status === "verification_failed") && <div className="flex flex-wrap gap-2"><Button type="button" variant="outline" disabled={busy || isCheckingLatest} aria-label={`检查 ${toolName} 候选 ${index + 1} 的当前版本`} onClick={() => checkCurrent(item.executable, candidate.installPathId)}>检查此候选</Button><Button type="button" variant="outline" disabled={busy || isCheckingLatest} aria-label={`检查 ${toolName} 候选 ${index + 1} 的版本与更新`} onClick={() => void checkLatest(item.executable, candidate.installPathId)}>检查此候选更新</Button></div>}
                </div>
                <p className="mt-2 break-all font-mono text-xs leading-5" dir="ltr">{candidate.displayPath}</p>
                {hasDuplicate && item.version && item.installPathId === candidate.installPathId && <p className="mt-2 text-xs text-muted-foreground">本次检查结果：{item.version}</p>}
              </li>)}
            </ul>}
            {hasDuplicate && <p className="mt-3 text-xs leading-5 text-muted-foreground">核对路径后可单独检查候选与 npm 最新版的差异；比较只针对本次入口，不会选用或删除安装。其余安装请通过原安装方式处理。</p>}
          </section>;
        })}
        {!(checkedPage ?? cliPage).items.length && <p className="rounded-lg border border-dashed px-4 py-6 text-center text-sm text-muted-foreground">当前没有可检查的 CLI 条目。</p>}
      </div>
    </CardContent>
  </Card>;
}
