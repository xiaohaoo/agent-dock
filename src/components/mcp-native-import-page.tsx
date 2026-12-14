import { useEffect, useRef, useState } from "react";
import type { ChangeEvent } from "react";
import { ArrowLeft, Upload } from "lucide-react";
import { api, errorMessage } from "../api";
import type { NativeMcpPreview, OperationStatusResponse, ToolId } from "../api";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Checkbox } from "./ui/checkbox";
import { DialogPrimitiveRoot, DialogContent, DialogHeader, DialogTitle, DialogDescription } from "./ui/dialog";
import { Progress } from "./ui/progress";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

type Props = {
  connected: boolean;
  busy: boolean;
  onBusyChange: (value: boolean) => void;
  onDirty: (value: boolean) => void;
  onBack: () => void;
  onImported: () => void;
};
const uuidV4Pattern = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;

function checkStatus(status: OperationStatusResponse, operationID: string) {
  if (status.operationId !== operationID || status.operationKind !== "credential" || status.ownerKind !== "app") throw new Error("导入状态归属不符，请按原操作 ID 核实。");
  return status;
}

export function McpNativeImportPage({ connected, busy, onBusyChange, onDirty, onBack, onImported }: Props) {
  const [sourceFormat, setSourceFormat] = useState<"json" | "codex">("json");
  const [discoveryTool, setDiscoveryTool] = useState<Extract<ToolId, "claude_code" | "gemini_cli" | "codex">>("claude_code");
  const [preview, setPreview] = useState<NativeMcpPreview>();
  const [selectedIDList, setSelectedIDList] = useState<string[]>([]);
  const [notice, setNotice] = useState("");
  const [noticeIsError, setNoticeIsError] = useState(false);
  const [statusNotice, setStatusNotice] = useState("");
  const [statusNoticeIsError, setStatusNoticeIsError] = useState(false);
  const [taskStatus, setTaskStatus] = useState<OperationStatusResponse>();
  const [operationID, setOperationID] = useState<string>();
  const [pendingList, setPendingList] = useState<OperationStatusResponse[]>([]);
  const [isWorking, setIsWorking] = useState(false);
  const [isCancelling, setIsCancelling] = useState(false);
  const [confirmation, setConfirmation] = useState<"import" | string>();
  const inputRef = useRef<HTMLInputElement>(null);
  const confirmationFocusRef = useRef<HTMLButtonElement | null>(null);
  const mountedRef = useRef(true);
  const workingRef = useRef(false);
  const previewRef = useRef<string | undefined>(undefined);
  const operationRef = useRef<string | undefined>(undefined);
  const cancelRef = useRef(false);
  const requestGenerationRef = useRef(0);
  const showNotice = (message: string, isError = false) => { setNotice(message); setNoticeIsError(isError); };
  const showStatusNotice = (message: string, isError = false) => { setStatusNotice(message); setStatusNoticeIsError(isError); };

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (previewRef.current) void api.discardNativeMcp(previewRef.current).catch(() => {});
    };
  }, []);
  useEffect(() => { onDirty(Boolean(preview)); return () => onDirty(false); }, [preview, onDirty]);
  useEffect(() => {
    if (!preview) return;
    const timer = setTimeout(() => {
      if (workingRef.current) return;
      void api.discardNativeMcp(preview.previewId).catch(() => {});
      previewRef.current = undefined; setPreview(undefined); setSelectedIDList([]);
      showNotice("预览已到期，请重新选择配置文件。", true);
    }, 10 * 60 * 1000);
    return () => clearTimeout(timer);
  }, [preview]);
  useEffect(() => {
    if (!connected) return;
    let active = true;
    const generation = requestGenerationRef.current;
    void api.pendingNativeMcp().then((itemList) => {
      itemList.forEach((item) => checkStatus(item, item.operationId));
      if (active && requestGenerationRef.current === generation) setPendingList(itemList);
    }).catch(() => { if (active) showStatusNotice("待恢复记录读取失败，请刷新后核实。", true); });
    return () => { active = false; };
  }, [connected]);
  useEffect(() => {
    if (!isWorking || !operationID) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      try {
        const status = checkStatus(await api.operationStatus(operationID), operationID);
        if (!active) return;
        setTaskStatus((previous) => previous && (previous.revision ?? 0) > (status.revision ?? 0) ? previous : status);
        showStatusNotice("");
        if (["completed", "cancelled", "rolled_back", "recovery_required", "failed"].includes(status.status)) return;
      } catch { if (active) showStatusNotice("操作状态暂不可用；请保留原操作 ID，不要重复提交。", true); }
      if (active) timer = setTimeout(() => void poll(), 500);
    };
    timer = setTimeout(() => void poll(), 150);
    return () => { active = false; clearTimeout(timer); };
  }, [isWorking, operationID]);

  const start = () => {
    if (!connected || busy || workingRef.current) return false;
    workingRef.current = true; setIsWorking(true); onBusyChange(true);
    requestGenerationRef.current += 1;
    showNotice(""); showStatusNotice(""); return true;
  };
  const finish = () => {
    workingRef.current = false;
    if (mountedRef.current) { setIsWorking(false); onBusyChange(false); }
  };
  const selectFile = async (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.currentTarget.files?.[0]; event.currentTarget.value = "";
    if (!file || !start()) return;
    let byteArray: Uint8Array | undefined;
    try {
      if (!file.size || file.size > 2 * 1024 * 1024) throw new Error("请选择不超过 2 MiB 的非空配置文件。");
      if (previewRef.current) await api.discardNativeMcp(previewRef.current);
      previewRef.current = undefined; setPreview(undefined); setSelectedIDList([]); setTaskStatus(undefined);
      operationRef.current = undefined; setOperationID(undefined);
      byteArray = new Uint8Array(await file.arrayBuffer());
      if (!mountedRef.current) return;
      const saved = await (sourceFormat === "codex" ? api.previewCodexMcp(byteArray) : api.previewNativeMcp(byteArray));
      if (!mountedRef.current) { void api.discardNativeMcp(saved.previewId).catch(() => {}); return; }
      if (!uuidV4Pattern.test(saved.previewId) || !saved.candidateList.length || saved.candidateList.length > 200 || saved.candidateList.some((item) => !uuidV4Pattern.test(item.candidateId)) || new Set(saved.candidateList.map((item) => item.candidateId)).size !== saved.candidateList.length) {
        void api.discardNativeMcp(saved.previewId).catch(() => {});
        throw new Error("预览回执无效，请重新选择文件。");
      }
      previewRef.current = saved.previewId; setPreview(saved);
      setSelectedIDList(saved.candidateList.map((item) => item.candidateId));
      showNotice("预览已生成。确认后新建所选服务，同名服务也会新建。");
    } catch (error) { if (mountedRef.current) showNotice(errorMessage(error), true); }
    finally { byteArray?.fill(0); finish(); }
  };
  const discover = async () => {
    if (!start()) return;
    try {
      if (previewRef.current) await api.discardNativeMcp(previewRef.current);
      previewRef.current = undefined; setPreview(undefined); setSelectedIDList([]); setTaskStatus(undefined);
      operationRef.current = undefined; setOperationID(undefined);
      const discovered = await api.discoverNativeMcp(discoveryTool);
      const saved = discovered.preview;
      if (!uuidV4Pattern.test(saved.previewId) || !saved.candidateList.length || saved.candidateList.length > 200 || saved.candidateList.some((item) => !uuidV4Pattern.test(item.candidateId)) || new Set(saved.candidateList.map((item) => item.candidateId)).size !== saved.candidateList.length) throw new Error("工具配置预览回执无效，请重新读取。");
      if (mountedRef.current) {
        setSourceFormat(discoveryTool === "codex" ? "codex" : "json");
        previewRef.current = saved.previewId; setPreview(saved);
        setSelectedIDList(saved.candidateList.map((item) => item.candidateId));
        showNotice(`已读取 ${discovered.pathId}（${discovered.observedVersion}），摘要 ${discovered.configHash.slice(0, 12)}…。确认后导入所选服务。`);
      } else void api.discardNativeMcp(saved.previewId).catch(() => {});
    } catch (error) { if (mountedRef.current) showNotice(errorMessage(error), true); }
    finally { finish(); }
  };
  const clear = async () => {
    if (!start()) return;
    try {
      if (previewRef.current) await api.discardNativeMcp(previewRef.current);
      if (mountedRef.current) { previewRef.current = undefined; setPreview(undefined); setSelectedIDList([]); showNotice("预览已清除。"); }
    } catch (error) { if (mountedRef.current) showNotice(errorMessage(error), true); }
    finally { finish(); }
  };
  const execute = async () => {
    if (!preview || !selectedIDList.length || !start()) return;
    const request = { operationId: crypto.randomUUID(), previewId: preview.previewId, candidateIdList: selectedIDList, confirm: true };
    setConfirmation(undefined); operationRef.current = request.operationId; setOperationID(request.operationId); setTaskStatus(undefined);
    // 提交后预览不再可重用；不因超时自动重发写操作。
    previewRef.current = undefined; setPreview(undefined); setSelectedIDList([]);
    let imported = false;
    try {
      const receipt = await api.executeNativeMcp(request);
      if (!mountedRef.current) return;
      if (receipt.operationId !== request.operationId || receipt.importedIdList.length !== request.candidateIdList.length || receipt.importedIdList.some((id) => !uuidV4Pattern.test(id)) || new Set(receipt.importedIdList).size !== receipt.importedIdList.length) throw new Error("导入回执不符，请按原操作 ID 核实。");
      showNotice(`已新建 ${receipt.importedIdList.length} 个 MCP 服务，凭据已保存到密钥链。工具绑定与原生同步尚未执行。`);
      imported = true;
    } catch (error) { if (mountedRef.current) showNotice(`${errorMessage(error)}。请核对原操作记录后再选择文件。`, true); }
    finally {
      if (mountedRef.current) {
        try {
          const status = checkStatus(await api.operationStatus(request.operationId), request.operationId);
          if (mountedRef.current) setTaskStatus(status);
          const itemList = await api.pendingNativeMcp();
          itemList.forEach((item) => checkStatus(item, item.operationId));
          if (mountedRef.current) setPendingList(itemList);
        } catch { if (mountedRef.current) showStatusNotice("终态核实失败，请保留原操作 ID 并刷新待恢复记录。", true); }
      }
      finish();
      if (imported && mountedRef.current) onImported();
    }
  };
  const cancel = async () => {
    const id = operationRef.current;
    if (!id || cancelRef.current || !taskStatus?.cancellable) return;
    cancelRef.current = true; setIsCancelling(true);
    try {
      const status = checkStatus(await api.cancelOperation(id), id);
      if (mountedRef.current && operationRef.current === id) { setTaskStatus(status); showStatusNotice("已请求取消，等待安全边界清理；最终数据库提交不会强行中断。"); }
    } catch { if (mountedRef.current) showStatusNotice("取消未获确认，请等待并核实原操作状态。", true); }
    finally { cancelRef.current = false; if (mountedRef.current) setIsCancelling(false); }
  };
  const recover = async (id: string) => {
    if (!pendingList.some((item) => item.operationId === id) || !start()) return;
    setConfirmation(undefined); setTaskStatus(undefined); operationRef.current = id; setOperationID(id);
    try {
      await api.recoverNativeMcp(id);
      const status = checkStatus(await api.operationStatus(id), id);
      const itemList = await api.pendingNativeMcp();
      itemList.forEach((item) => checkStatus(item, item.operationId));
      if (!mountedRef.current) return;
      setTaskStatus(status); setPendingList(itemList);
      const recoveryIncomplete = status.status !== "rolled_back" && status.status !== "cancelled";
      showNotice(recoveryIncomplete ? "恢复未确认完成，请保留原操作 ID。" : "已核实原导入记录并清理其新建凭据。", recoveryIncomplete);
    } catch (error) { if (mountedRef.current) showNotice(errorMessage(error), true); }
    finally { finish(); }
  };
  const refreshPending = async () => {
    if (!start()) return;
    try {
      const itemList = await api.pendingNativeMcp();
      itemList.forEach((item) => checkStatus(item, item.operationId));
      if (mountedRef.current) { setPendingList(itemList); showNotice(`已核实 ${itemList.length} 个待恢复导入。`); }
    } catch (error) { if (mountedRef.current) showNotice(errorMessage(error), true); }
    finally { finish(); }
  };
  return <div className="space-y-6">
    <div className="flex flex-wrap items-start justify-between gap-4"><div><h2 className="text-2xl font-semibold">导入原生 MCP 配置</h2><p className="mt-2 max-w-2xl text-sm leading-6 text-muted-foreground">支持 Claude Code 2.1.220、Gemini CLI 0.64.0 的 mcpServers JSON，以及 Codex 0.162.1 的 mcp_servers TOML。选择来源格式后预览并导入所选服务。</p></div><div className="flex flex-wrap gap-2"><Button variant="outline" disabled={!connected || busy} onClick={() => void refreshPending()}>刷新恢复记录</Button><Button variant="outline" disabled={busy} onClick={onBack}><ArrowLeft size={16} />返回 MCP</Button></div></div>
    <Card><CardHeader><CardTitle>1. 选择配置来源</CardTitle><CardDescription>每份最多 2 MiB、200 个服务。非空环境变量、Header 和已知认证参数值保存到系统密钥链。预览保留 10 分钟。工具读取仅在已核实的契约、版本和当前平台范围内开放。</CardDescription></CardHeader><CardContent className="space-y-4">
      <div className="grid gap-4 md:grid-cols-2"><div className="space-y-2"><label htmlFor="mcp-discovery-tool" className="text-sm font-medium">读取工具配置</label><div className="flex gap-2"><Select value={discoveryTool} disabled={busy || isWorking || Boolean(preview) || pendingList.length > 0} onValueChange={(value) => { if ((value === "claude_code" || value === "gemini_cli" || value === "codex") && !workingRef.current && !busy && !previewRef.current && !pendingList.length) setDiscoveryTool(value); }}><SelectTrigger id="mcp-discovery-tool" className="min-h-11 flex-1"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="claude_code">Claude Code</SelectItem><SelectItem value="gemini_cli">Gemini CLI</SelectItem><SelectItem value="codex">Codex</SelectItem></SelectContent></Select><Button variant="outline" disabled={!connected || busy || isWorking || Boolean(preview) || pendingList.length > 0} onClick={() => void discover()}>读取</Button></div><p className="text-xs text-muted-foreground">按工具原生配置路径只读读取并生成预览；不支持的版本、平台或路径会明确拒绝。</p></div><div className="space-y-2"><label htmlFor="mcp-import-source" className="text-sm font-medium">上传配置文件</label><Select value={sourceFormat} disabled={busy || isWorking || Boolean(preview) || pendingList.length > 0} onValueChange={(value) => { if ((value === "json" || value === "codex") && !workingRef.current && !busy && !previewRef.current && !pendingList.length) { setSourceFormat(value); showNotice(""); } }}><SelectTrigger id="mcp-import-source" className="min-h-11 w-full"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="json">Claude Code / Gemini CLI · JSON</SelectItem><SelectItem value="codex">Codex · TOML</SelectItem></SelectContent></Select></div></div>
      <input ref={inputRef} className="sr-only" tabIndex={-1} type="file" accept={sourceFormat === "codex" ? ".toml,application/toml,text/plain" : ".json,application/json"} aria-label={`原生 MCP ${sourceFormat === "codex" ? "TOML" : "JSON"} 文件`} onChange={(event) => void selectFile(event)} /><div className="flex flex-wrap gap-2"><Button disabled={!connected || busy || isWorking || Boolean(preview)} onClick={() => inputRef.current?.click()}><Upload size={16} />选择 {sourceFormat === "codex" ? "TOML" : "JSON"}</Button>{preview && <Button variant="outline" disabled={busy} onClick={() => void clear()}>清除预览</Button>}</div>
      <p className="text-sm text-muted-foreground">{sourceFormat === "codex" ? "仅支持 command/args/env 或 url/http_headers。SSE、OAuth、环境引用、工具过滤和其他未建模服务字段会整批拒绝。" : "支持 stdio 和 type + url 的 HTTP/SSE；旧 httpUrl、未知字段、动态变量或无法分离的认证内容会整批拒绝。"}已有预览或待恢复记录需先处理，再切换来源。</p>
    </CardContent></Card>
    {preview && <Card><CardHeader><CardTitle>2. 确认要新建的服务</CardTitle><CardDescription>已选 {selectedIDList.length} / {preview.candidateList.length}。所有服务均新建，不覆盖或合并已有服务。预览不显示凭据值。</CardDescription></CardHeader><CardContent className="space-y-4"><div className="flex gap-2"><Button variant="outline" disabled={busy} onClick={() => setSelectedIDList(preview.candidateList.map((item) => item.candidateId))}>全选</Button><Button variant="outline" disabled={busy} onClick={() => setSelectedIDList([])}>全不选</Button></div><div className="grid gap-3 lg:grid-cols-2">{preview.candidateList.map((item) => <label key={item.candidateId} className="flex min-h-11 cursor-pointer items-start gap-3 rounded-lg border p-4"><Checkbox className="mt-1" aria-label={`选择 ${item.name}`} disabled={busy} checked={selectedIDList.includes(item.candidateId)} onCheckedChange={(checked) => setSelectedIDList((previous) => checked === true ? [...previous, item.candidateId] : previous.filter((id) => id !== item.candidateId))} /><span className="min-w-0 space-y-2"><span className="flex flex-wrap items-center gap-2 font-medium">{item.name}<Badge variant="secondary">{item.config.nativeOptions?.transport}</Badge></span><span className="block break-all font-mono text-xs text-muted-foreground">{item.config.command ?? item.config.url}</span><span className="block text-xs text-muted-foreground">{item.config.credentialSlotList.length} 个凭据槽位 · {(item.config.nativeOptions?.environmentList ?? []).map((field) => field.name).join(", ") || "无环境变量"} · {(item.config.nativeOptions?.headerList ?? []).map((field) => field.name).join(", ") || "无 Header"}</span></span></label>)}</div><Button disabled={busy || !selectedIDList.length} onClick={(event) => { confirmationFocusRef.current = event.currentTarget; setConfirmation("import"); }}>确认导入所选服务</Button></CardContent></Card>}
    {(operationID || isWorking) && <Card aria-busy={isWorking}><CardHeader><CardTitle>{isWorking ? "正在处理" : "操作记录"}</CardTitle></CardHeader><CardContent className="space-y-3">{operationID && <p className="break-all font-mono text-xs">操作 ID：{operationID}</p>}{taskStatus && <><p className="text-sm">{taskStatus.status} · {taskStatus.progressCurrent} / {taskStatus.progressTotal ?? "未知"}</p><Progress aria-label="MCP 导入进度" value={taskStatus.progressTotal ? 100 * taskStatus.progressCurrent / taskStatus.progressTotal : undefined} /></>}{isWorking && taskStatus?.cancellable && <Button variant="outline" disabled={isCancelling || taskStatus.cancelRequested} onClick={() => void cancel()}>{isCancelling || taskStatus.cancelRequested ? "等待安全取消…" : "请求取消"}</Button>}<p className="text-xs text-muted-foreground">进度按凭据写入与回读计数。取消在安全边界处理；最终数据库事务提交不强行中断。</p></CardContent></Card>}
    {pendingList.length > 0 && <Card><CardHeader><CardTitle>待恢复的导入</CardTitle><CardDescription>仅清理尚未提交导入的新建凭据，不会重新导入。清理失败时保留原记录。</CardDescription></CardHeader><CardContent className="space-y-3">{pendingList.map((item) => <div key={item.operationId} className="flex flex-wrap items-center justify-between gap-3 rounded border p-3"><span className="break-all font-mono text-xs">{item.operationId} · {item.status}</span><Button variant="outline" disabled={busy} onClick={(event) => { confirmationFocusRef.current = event.currentTarget; setConfirmation(item.operationId); }}>核实并清理</Button></div>)}</CardContent></Card>}
    {notice && <Alert role={noticeIsError ? "alert" : "status"} aria-live="polite" variant={noticeIsError ? "destructive" : "default"}><AlertTitle>{noticeIsError ? "MCP 导入未完成" : "MCP 导入反馈"}</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}
    {statusNotice && <Alert role={statusNoticeIsError ? "alert" : "status"} aria-live="polite" variant={statusNoticeIsError ? "destructive" : "default"}><AlertTitle>{statusNoticeIsError ? "MCP 导入状态暂不可读" : "MCP 导入状态"}</AlertTitle><AlertDescription className="break-words">{statusNotice}</AlertDescription></Alert>}
    {!connected && <p role="status" className="text-sm text-muted-foreground">请在桌面应用连接后导入。</p>}
    {confirmation && <DialogPrimitiveRoot open onOpenChange={(open) => { if (!open && !busy) setConfirmation(undefined); }}><DialogContent showCloseButton={!busy} onEscapeKeyDown={(event) => { if (busy) event.preventDefault(); }} onPointerDownOutside={(event) => { if (busy) event.preventDefault(); }} onCloseAutoFocus={(event) => { event.preventDefault(); if (confirmationFocusRef.current?.isConnected) confirmationFocusRef.current.focus(); }}><DialogHeader><DialogTitle>{confirmation === "import" ? "确认新建 MCP 服务" : "确认清理未提交凭据"}</DialogTitle><DialogDescription>{confirmation === "import" ? `将新建 ${selectedIDList.length} 个服务，并将凭据写入密钥链。现有同名服务也会保留。` : `将核实操作 ${confirmation} 并删除其尚未提交的新建凭据。`}</DialogDescription></DialogHeader><div className="mt-5 flex justify-end gap-2"><Button variant="outline" disabled={busy} onClick={() => setConfirmation(undefined)}>返回</Button><Button disabled={busy} onClick={() => void (confirmation === "import" ? execute() : recover(confirmation))}>确认</Button></div></DialogContent></DialogPrimitiveRoot>}
  </div>;
}
