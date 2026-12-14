import { useEffect, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { ArrowLeft, RefreshCw } from "lucide-react";
import { api, errorMessage, type SessionDeletePreview, type SessionDeleteRequest, type SessionDeleteScope, type SessionDeleteTaskView } from "../api";
import { deleteHashPattern, deleteOperationIDPattern, sessionIDPattern, validateDeletePreview, validateDeleteTask } from "../lib/session-delete";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Checkbox } from "./ui/checkbox";
import { DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogPrimitiveRoot, DialogTitle } from "./ui/dialog";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";

const scopeLabelMap = { indexed_sessions: "仅所选会话索引", source_files: "同来源全部会话索引并重置游标" };

export function SessionDeletePage({ connected, busy, onBusyChange, onDirty, onLeave, onBack }: { connected: boolean; busy: boolean; onBusyChange: (value: boolean) => void; onDirty: (value: boolean) => void; onLeave: (action: () => void) => void; onBack: () => void }) {
  const [query, setQuery] = useSearchParams();
  const sessionIDList = query.getAll("sessionId").map(id => id.toLowerCase());
  const selectionKey = JSON.stringify(sessionIDList);
  const operationID = (query.get("operationId") ?? "").toLowerCase();
  const hasOperation = query.has("operationId");
  const scopeValue = query.get("scope") ?? "indexed_sessions";
  const scope: SessionDeleteScope = scopeValue === "source_files" ? "source_files" : "indexed_sessions";
  const originalHash = query.get("scopeSha256") ?? "";
  const validSelection = sessionIDList.length > 0 && sessionIDList.length <= 200 && sessionIDList.length === new Set(sessionIDList).size && sessionIDList.every(id => sessionIDPattern.test(id) && id !== "00000000-0000-0000-0000-000000000000");
  const validAddress = ["indexed_sessions", "source_files"].includes(scopeValue) && query.getAll("scope").length <= 1 && query.getAll("operationId").length <= 1 && query.getAll("scopeSha256").length <= 1 && (hasOperation ? deleteOperationIDPattern.test(operationID) && (query.getAll("sessionId").length === 0 ? !query.has("scopeSha256") : validSelection && deleteHashPattern.test(originalHash)) : validSelection && !query.has("scopeSha256"));
  const [preview, setPreview] = useState<SessionDeletePreview>();
  const [task, setTask] = useState<SessionDeleteTaskView>();
  const [isLoading, setIsLoading] = useState(false);
  const [isSubmitting, setIsSubmitting] = useState(false);
  const [noReceipt, setNoReceipt] = useState(false);
  const [confirmed, setConfirmed] = useState(false);
  const [confirmOpen, setConfirmOpen] = useState(false);
  const [failure, setFailure] = useState("");
  const [notice, setNotice] = useState("");
  const [reloadVersion, setReloadVersion] = useState(0);
  const mountedRef = useRef(false);
  const mutationRef = useRef(false);
  const runVersionRef = useRef(0);
  const mutationAddressRef = useRef("");
  const queryRef = useRef(query);
  const onBusyChangeRef = useRef(onBusyChange);
  queryRef.current = query; onBusyChangeRef.current = onBusyChange;
  useEffect(() => {
    mountedRef.current = true;
    setIsSubmitting(false); setNotice("");
    return () => {
      mountedRef.current = false; runVersionRef.current += 1;
      if (mutationRef.current) onBusyChangeRef.current(false);
      mutationRef.current = false;
    };
  }, [connected, selectionKey, scopeValue, validAddress]);
  useEffect(() => { onDirty(confirmed); return () => onDirty(false); }, [confirmed, onDirty]);
  useEffect(() => { setConfirmed(false); setConfirmOpen(false); }, [selectionKey, operationID, scope]);
  useEffect(() => {
    if (queryRef.current.toString() !== mutationAddressRef.current) setNotice("");
  }, [operationID, originalHash]);
  useEffect(() => {
    let current = true;
    // 地址登记保留原提交；其他地址变化立即使旧回调失效。
    if (mutationRef.current) {
      if (queryRef.current.toString() === mutationAddressRef.current) { setIsLoading(false); return; }
      runVersionRef.current += 1; mutationRef.current = false;
      setIsSubmitting(false); onBusyChangeRef.current(false);
    }
    setPreview(undefined); setTask(undefined); setFailure(""); setNoReceipt(false);
    if (!connected || !validAddress) { setIsLoading(false); return; }
    setIsLoading(true);
    void (async () => {
      try {
        if (hasOperation) {
          try {
            const view = validateDeleteTask(await api.sessionDeleteStatus(operationID), operationID, validSelection ? { sessionIDList, scope, scopeSha256: originalHash } : undefined);
            if (current && !mutationRef.current) { setTask(view); setPreview(view.preview ?? undefined); }
            return;
          } catch (error) {
            if (typeof error !== "object" || error === null || !("code" in error) || error.code !== "not_found") throw error;
            if (!validSelection || !originalHash) throw Error("未发现已提交收据，缺少原选择与摘要，不能授权重试。请从会话列表重新预览。");
          }
        }
        const currentPreview = validateDeletePreview(await api.sessionDeletePreview({ sessionIdList: sessionIDList, indexScope: scope }), scope, sessionIDList.length);
        if (hasOperation && currentPreview.scopeSha256 !== originalHash) throw Error("当前删除范围与原确认摘要不同，已停止重试。请重新预览并使用新操作 ID。");
        if (current && !mutationRef.current) { setPreview(currentPreview); setNoReceipt(hasOperation); }
      } catch (error) { if (current && !mutationRef.current) setFailure(errorMessage(error)); }
      finally { if (current && !mutationRef.current) setIsLoading(false); }
    })();
    return () => { current = false; };
  }, [connected, validAddress, hasOperation, operationID, originalHash, selectionKey, scope, validSelection, reloadVersion]);
  const canSubmit = connected && validAddress && !busy && !isSubmitting && !isLoading && !failure && !task && Boolean(preview?.sessionCount) && (!hasOperation || noReceipt);
  const submit = async () => {
    if (!canSubmit || !confirmed || !preview || mutationRef.current) return;
    const request: SessionDeleteRequest = { operationId: hasOperation ? operationID : crypto.randomUUID(), sessionIdList: sessionIDList, indexScope: scope, expectedScopeSha256: hasOperation ? originalHash : preview.scopeSha256, confirm: true };
    const runVersion = ++runVersionRef.current;
    mutationRef.current = true; setIsSubmitting(true); onBusyChangeRef.current(true); setConfirmOpen(false); setNotice("");
    const next = new URLSearchParams(queryRef.current); next.set("operationId", request.operationId); next.set("scopeSha256", request.expectedScopeSha256);
    mutationAddressRef.current = next.toString();
    if (!hasOperation) setQuery(next, { replace: true, state: { navigationIntent: "record-operation" } });
    setConfirmed(false);
    try {
      const accepted = await api.sessionDelete(request);
      if (!mountedRef.current || runVersion !== runVersionRef.current) return;
      if (accepted.operationId !== request.operationId || accepted.status !== "completed") throw Error("删除返回的身份或状态不一致。");
      const view = validateDeleteTask(await api.sessionDeleteStatus(request.operationId), request.operationId, { sessionIDList: request.sessionIdList, scope: request.indexScope, scopeSha256: request.expectedScopeSha256 });
      if (!view.request) throw Error("原请求收据缺失，不能确认此次删除结果。");
      if (mountedRef.current && runVersion === runVersionRef.current) { setTask(view); setPreview(view.preview ?? undefined); setNotice("已核对原操作的持久完成收据。"); }
    } catch (error) { if (mountedRef.current && runVersion === runVersionRef.current) setNotice("删除结果尚需核对：" + errorMessage(error) + "。已保留原操作 ID；不会自动重复删除。"); }
    finally {
      if (mountedRef.current && runVersion === runVersionRef.current) {
        mutationRef.current = false; setIsSubmitting(false); setIsLoading(false); onBusyChangeRef.current(false);
        // 快速结果可能早于路由登记；此时等地址更新读取，避免旧地址重复预览。
        if (queryRef.current.toString() === mutationAddressRef.current) setReloadVersion(value => value + 1);
      }
    }
  };
  const reload = () => onLeave(() => { setConfirmed(false); setNotice(""); setReloadVersion(value => value + 1); });
  const prepareNew = () => onLeave(() => { const next = new URLSearchParams(query); next.delete("operationId"); next.delete("scopeSha256"); setNotice(""); setConfirmed(false); setQuery(next); });
  const displayedPreview = task?.preview ?? preview;
  return <section className="space-y-5 [--destructive:oklch(0.52_0.245_27.325)] dark:[--destructive:oklch(0.80_0.191_22.216)]">
    <div className="flex flex-wrap items-start justify-between gap-4"><div><h2 className="text-2xl font-semibold">删除会话索引</h2><p className="mt-2 max-w-2xl text-sm leading-6 text-muted-foreground">先核对实际影响范围，再确认删除。原始日志、缓存和历史用量保持不变。</p></div><div className="flex flex-wrap gap-2"><Button variant="outline" className="min-h-11" disabled={busy} onClick={onBack}><ArrowLeft size={16} aria-hidden="true" />返回会话列表</Button><Button variant="outline" className="min-h-11" disabled={busy || isLoading || !connected} onClick={reload}><RefreshCw size={16} aria-hidden="true" />重新读取</Button></div></div>
    {!validAddress && <Alert variant="destructive"><AlertTitle>删除入口无效</AlertTitle><AlertDescription className="text-destructive">请从会话列表选择最多 200 个不同会话，或使用有效原操作链接。</AlertDescription></Alert>}
    {!connected && <Alert><AlertTitle>后端未连接</AlertTitle><AlertDescription>连接桌面后端后才能预览或查询原操作。</AlertDescription></Alert>}
    {failure && <Alert variant="destructive"><AlertTitle>删除范围或收据未确认</AlertTitle><AlertDescription className="break-all text-destructive">{failure}</AlertDescription></Alert>}
    {notice && <Alert><AlertTitle>操作提示</AlertTitle><AlertDescription>{notice}</AlertDescription></Alert>}
    {noReceipt && !failure && <Alert><AlertTitle>未发现已提交收据</AlertTitle><AlertDescription>这不表示删除成功。当前范围仍匹配原摘要，再次确认只会提交原操作 ID。</AlertDescription></Alert>}
    {hasOperation && <Card><CardHeader><div className="flex flex-wrap justify-between gap-3"><CardTitle>原操作收据</CardTitle><Badge variant="outline">{task ? "已核对完成" : "尚未确认"}</Badge></div><CardDescription className="break-all font-mono">{operationID}</CardDescription></CardHeader><CardContent>{task ? <p className="text-sm">实际删除 {task.result.deletedCount} 个会话索引。{!task.request && "旧记录未保存原请求，仅供查看历史，不能据此重试。"}</p> : <p className="text-sm text-muted-foreground">刷新与重新进入仅查询，不会自动执行删除。</p>}</CardContent></Card>}
    <Card><CardHeader><CardTitle>实际影响范围</CardTitle><CardDescription>按本次 SQLite 快照计算，提交时会再次核对摘要。</CardDescription></CardHeader><CardContent className="space-y-5">
      <div><label htmlFor="session-delete-scope" className="text-sm font-medium">索引删除范围</label><Select value={task?.result.indexScope ?? scope} disabled={busy || isLoading || hasOperation || !validSelection} onValueChange={value => { if (value !== "indexed_sessions" && value !== "source_files") return; onLeave(() => { const next = new URLSearchParams(query); next.set("scope", value); setConfirmed(false); setQuery(next); }); }}><SelectTrigger id="session-delete-scope" className="mt-2 min-h-11 w-full"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="indexed_sessions">{scopeLabelMap.indexed_sessions}</SelectItem><SelectItem value="source_files">{scopeLabelMap.source_files}</SelectItem></SelectContent></Select></div>
      {isLoading && <p role="status" className="text-sm">正在核对删除范围或原操作…</p>}
      {displayedPreview && <><dl className="grid gap-4 text-sm sm:grid-cols-3"><div><dt className="text-muted-foreground">会话索引</dt><dd className="mt-1 font-semibold">{displayedPreview.sessionCount}</dd></div><div><dt className="text-muted-foreground">消息索引</dt><dd className="mt-1 font-semibold">{displayedPreview.messageCount}</dd></div><div><dt className="text-muted-foreground">涉及来源</dt><dd className="mt-1 font-semibold">{displayedPreview.sourceFileCount}</dd></div></dl><div><p className="mb-2 text-sm font-medium">来源标识</p><ul aria-label="受影响的会话来源" className="max-h-60 space-y-2 overflow-y-auto rounded-md border p-3 text-xs">{displayedPreview.sourcePathList.map(path => <li className="break-all font-mono" key={path}>{path}</li>)}{!displayedPreview.sourcePathList.length && <li>当前没有命中的会话索引。</li>}</ul></div></>}
      <div className="rounded-md border bg-muted/30 p-3 text-sm leading-6"><p>保留：原始日志文件、config/sessions 缓存、历史请求用量及用量去重记录。</p><p>{(task?.result.indexScope ?? scope) === "source_files" ? "同来源的全部会话和消息索引会删除，扫描游标重置；重扫可重建索引。" : "仅删除所选会话和消息索引，不重置来源游标；恢复完整索引需要明确选择同来源重扫范围。"}</p></div>
      {!task && <><label className="flex min-h-11 cursor-pointer items-center gap-3 text-sm"><Checkbox checked={confirmed} disabled={!canSubmit} onCheckedChange={value => setConfirmed(value === true)} />我已核对范围，理解本次只删除索引并保留历史用量</label><Button variant="destructive" className="min-h-11" disabled={!canSubmit || !confirmed} onClick={() => setConfirmOpen(true)}>{hasOperation ? "再次确认原操作" : "审查并确认删除"}</Button></>}
      {hasOperation && validSelection && !busy && <Button variant="outline" className="min-h-11" onClick={prepareNew}>准备新预览</Button>}
    </CardContent></Card>
    <DialogPrimitiveRoot open={confirmOpen} onOpenChange={setConfirmOpen}><DialogContent className="[--destructive:oklch(0.52_0.245_27.325)] dark:[--destructive:oklch(0.80_0.191_22.216)] [&>[data-slot=dialog-close]]:size-11"><DialogHeader><DialogTitle>确认删除 {preview?.sessionCount ?? 0} 个会话索引？</DialogTitle><DialogDescription>本次涉及 {preview?.messageCount ?? 0} 条消息索引、{preview?.sourceFileCount ?? 0} 个来源。原始日志、缓存和历史用量不会删除。提交后不强行取消。</DialogDescription></DialogHeader><DialogFooter><Button variant="outline" className="min-h-11" onClick={() => setConfirmOpen(false)}>返回检查</Button><Button variant="destructive" className="min-h-11" disabled={!canSubmit || !confirmed} onClick={() => void submit()}>确认删除索引</Button></DialogFooter></DialogContent></DialogPrimitiveRoot>
  </section>;
}
