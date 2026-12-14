import { useEffect, useMemo, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { ArrowLeft, Download, RefreshCw } from "lucide-react";
import { api, errorMessage, type PriceImportCandidate, type PriceImportPreview, type PriceImportRequest, type PriceImportTaskView } from "../api";
import { candidateKey, formatImportPrice, importStateLabelMap, validateImportPreview, validateImportResult, validateImportTask, validatePreviewTask } from "../lib/pricing-import";
import { pricingOperationIDPattern } from "../lib/pricing";
import { formatUTC } from "../lib/time";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Checkbox } from "./ui/checkbox";
import { DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogPrimitiveRoot, DialogTitle } from "./ui/dialog";
import { Input } from "./ui/input";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";

const isNotFound = (error: unknown) => typeof error === "object" && error !== null && "code" in error && error.code === "not_found";

export function PricingImporter({ connected, busy, onBusyChange, onDirty, onLeave, onBack }: { connected: boolean; busy: boolean; onBusyChange: (value: boolean) => void; onDirty: (value: boolean) => void; onLeave: (action: () => void) => void; onBack: () => void }) {
  const [query, setQuery] = useSearchParams();
  const previewID = (query.get("previewId") ?? "").toLowerCase();
  const operationID = (query.get("operationId") ?? "").toLowerCase();
  const hasPreview = query.has("previewId");
  const hasOperation = query.has("operationId");
  const validAddress = query.getAll("previewId").length <= 1 && query.getAll("operationId").length <= 1 && (!hasPreview || pricingOperationIDPattern.test(previewID)) && (!hasOperation || pricingOperationIDPattern.test(operationID)) && (!hasOperation || operationID !== previewID);
  const [preview, setPreview] = useState<PriceImportPreview>();
  const [task, setTask] = useState<PriceImportTaskView>();
  const [pendingRequest, setPendingRequest] = useState<PriceImportRequest>();
  const [selectedMap, setSelectedMap] = useState(new Map<string, PriceImportCandidate>());
  const [filter, setFilter] = useState("");
  const [page, setPage] = useState(0);
  const [isLoading, setIsLoading] = useState(false);
  const [downloadID, setDownloadID] = useState<string>();
  const [isCancelling, setIsCancelling] = useState(false);
  const [isSaving, setIsSaving] = useState(false);
  const [confirmOpen, setConfirmOpen] = useState(false);
  const [noReceipt, setNoReceipt] = useState(false);
  const [failure, setFailure] = useState("");
  const [notice, setNotice] = useState("");
  const [reloadVersion, setReloadVersion] = useState(0);
  const mountedRef = useRef(false);
  const mutationRef = useRef(false);
  const recordedAddressRef = useRef<string | undefined>(undefined);
  const pendingRef = useRef(pendingRequest);
  const busyCallbackRef = useRef(onBusyChange);
  const downloadRef = useRef(downloadID);
  pendingRef.current = pendingRequest; busyCallbackRef.current = onBusyChange; downloadRef.current = downloadID;
  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  const isDirty = !task && (selectedMap.size > 0 || Boolean(pendingRequest));
  useEffect(() => { onDirty(isDirty); return () => onDirty(false); }, [isDirty, onDirty]);
  useEffect(() => {
    if (recordedAddressRef.current === `${previewID}:${operationID}`) { recordedAddressRef.current = undefined; return; }
    if (mutationRef.current) return;
    let current = true;
    setTask(undefined); setFailure(""); setNotice(""); setNoReceipt(false); setPreview(undefined); setSelectedMap(new Map()); setPage(0);
    if (!connected || !validAddress || !hasPreview && !hasOperation) { setIsLoading(false); return; }
    setIsLoading(true);
    void (async () => {
      try {
        if (hasOperation) {
          const frozen = pendingRef.current?.operationId === operationID ? pendingRef.current : undefined;
          let saved: PriceImportTaskView;
          try { saved = await api.priceImportStatus(operationID); }
          catch (error) {
            if (!isNotFound(error)) throw error;
            if (hasPreview) {
              const loaded = validatePreviewTask(await api.priceImportPreviewStatus(previewID), previewID).result;
              if (current) setPreview(loaded);
            }
            if (current) { setNoReceipt(true); setFailure("未发现已提交收据。这不表示导入成功；只有本页仍持有冻结原选择才可再次明确确认。"); }
            return;
          }
          if (!saved?.result || !pricingOperationIDPattern.test(saved.result.previewId) || hasPreview && saved.result.previewId !== previewID) throw Error("导入收据与地址中的预览不一致。");
          const loaded = validatePreviewTask(await api.priceImportPreviewStatus(saved.result.previewId), saved.result.previewId).result;
          const verified = validateImportTask(saved, operationID, loaded, frozen);
          if (current) { setPreview(loaded); setTask(verified); }
        } else {
          const loaded = validatePreviewTask(await api.priceImportPreviewStatus(previewID), previewID).result;
          if (current) setPreview(loaded);
        }
      } catch (error) { if (current) setFailure(errorMessage(error)); }
      finally { if (current) setIsLoading(false); }
    })();
    return () => { current = false; };
  }, [connected, validAddress, hasPreview, previewID, hasOperation, operationID, reloadVersion]);
  const filteredList = useMemo(() => preview?.candidateList.filter(candidate => `${candidate.sourceProviderId} ${candidate.modelId} ${candidate.displayName}`.toLowerCase().includes(filter.toLowerCase())) ?? [], [preview, filter]);
  const selectedModelSet = useMemo(() => new Set([...selectedMap.values()].map(candidate => candidate.modelId)), [selectedMap]);
  const confirmationList = pendingRequest?.selectionList ?? [...selectedMap.values()].map(candidate => ({ sourceProviderId: candidate.sourceProviderId, modelId: candidate.modelId }));
  const canApply = connected && validAddress && !busy && !isLoading && Boolean(preview) && !task && (!hasOperation && selectedMap.size > 0 || Boolean(pendingRequest && noReceipt && pendingRequest.operationId === operationID && pendingRequest.previewId === preview?.operationId && pendingRequest.sourceHash === preview.sourceHash));
  const download = async () => {
    if (!connected || busy || mutationRef.current || hasPreview || hasOperation || !validAddress) return;
    const id = crypto.randomUUID();
    mutationRef.current = true; setDownloadID(id); downloadRef.current = id; busyCallbackRef.current(true); setFailure(""); setNotice("正在下载并保存公开价格预览，尚未修改价格。"); setPreview(undefined);
    recordedAddressRef.current = `${id}:`;
    setQuery({ previewId: id }, { replace: true, state: { navigationIntent: "record-operation" } });
    try {
      validateImportPreview(await api.previewPriceImport(id), id);
      const loaded = validatePreviewTask(await api.priceImportPreviewStatus(id), id).result;
      if (mountedRef.current) { setPreview(loaded); setNotice("预览已保存，请逐项选择来源。每个模型只能选择一个来源。"); }
    } catch (error) {
      try {
        const loaded = validatePreviewTask(await api.priceImportPreviewStatus(id), id).result;
        if (mountedRef.current) { setPreview(loaded); setNotice("下载响应未确认，已从原预览收据恢复。尚未导入价格。"); }
      } catch (lookupError) { if (mountedRef.current) { setNotice(""); setFailure(isNotFound(lookupError) ? `${errorMessage(error)}；未发现已保存预览，可重新读取或明确开始新下载。` : errorMessage(lookupError)); } }
    } finally { mutationRef.current = false; downloadRef.current = undefined; if (mountedRef.current) { setDownloadID(undefined); setIsCancelling(false); } busyCallbackRef.current(false); }
  };
  const cancelDownload = async () => {
    const id = downloadRef.current; if (!id || isCancelling) return;
    setIsCancelling(true);
    try { const cancelled = await api.cancelPriceImport(id); if (mountedRef.current && downloadRef.current === id) setNotice(cancelled ? "已请求取消下载，等待下载任务结束。" : "下载阶段已结束，预览可能仍在提交；尚未导入价格。"); }
    catch (error) { if (mountedRef.current && downloadRef.current === id) setFailure(errorMessage(error)); }
    finally { if (mountedRef.current && downloadRef.current === id) setIsCancelling(false); }
  };
  const apply = async () => {
    if (!canApply || !preview || mutationRef.current) return;
    const request = pendingRequest ?? { operationId: crypto.randomUUID(), previewId: preview.operationId, sourceHash: preview.sourceHash, selectionList: confirmationList, confirm: true };
    mutationRef.current = true; setPendingRequest(request); pendingRef.current = request; setIsSaving(true); busyCallbackRef.current(true); setConfirmOpen(false); setNoReceipt(false); setFailure(""); setNotice("");
    if (!hasOperation) { const next = new URLSearchParams(query); next.set("operationId", request.operationId); recordedAddressRef.current = `${request.previewId}:${request.operationId}`; setQuery(next, { replace: true, state: { navigationIntent: "record-operation" } }); }
    try {
      validateImportResult(await api.applyPriceImport(request), request.operationId, preview, request);
      const saved = validateImportTask(await api.priceImportStatus(request.operationId), request.operationId, preview, request);
      if (mountedRef.current) { setTask(saved); setNotice("已核对原导入收据；历史账目与Provider覆盖价保持原值。"); }
    } catch (error) {
      try { const saved = validateImportTask(await api.priceImportStatus(request.operationId), request.operationId, preview, request); if (mountedRef.current) { setTask(saved); setNotice("导入响应未确认，已核对原任务的持久完成收据。"); } }
      catch (lookupError) { if (mountedRef.current) { setNoReceipt(isNotFound(lookupError)); setFailure(isNotFound(lookupError) ? `${errorMessage(error)}；未发现已提交收据。这不表示导入成功，可再次明确确认同一原请求。` : `原收据尚未确认：${errorMessage(lookupError)}。请重新读取，未自动重发。`); } }
    } finally { mutationRef.current = false; if (mountedRef.current) setIsSaving(false); busyCallbackRef.current(false); }
  };
  const startNew = () => onLeave(() => { setPendingRequest(undefined); pendingRef.current = undefined; setSelectedMap(new Map()); setTask(undefined); setPreview(undefined); setFailure(""); setNotice(""); setFilter(""); setQuery({}, { replace: true }); });
  return <section className="min-w-0 space-y-5" aria-label="models.dev价格导入" aria-busy={isLoading || Boolean(downloadID) || isSaving}>
    <div className="flex flex-wrap items-center justify-between gap-3"><div className="min-w-0"><h2 className="text-xl font-semibold">导入 models.dev 价格</h2><p className="mt-1 text-sm leading-6 text-muted-foreground">下载预览、选择来源并确认导入。用户自定义价格受保护，复杂计价明确标记兼容范围。</p></div><Button variant="outline" disabled={busy} onClick={onBack}><ArrowLeft className="size-4" />返回用量</Button></div>
    {!connected && <Alert><AlertTitle>尚未连接桌面后端</AlertTitle><AlertDescription>连接后才能读取持久预览或下载价格。</AlertDescription></Alert>}
    {!validAddress && <Alert variant="destructive" className="text-foreground"><AlertTitle>价格导入入口无效</AlertTitle><AlertDescription className="text-foreground">预览和导入ID必须为不同的UUID v4，参数不能重复。</AlertDescription></Alert>}
    {failure && <Alert variant="destructive" className="text-foreground" role="alert"><AlertTitle>价格导入尚未确认</AlertTitle><AlertDescription className="break-all text-foreground">{failure}</AlertDescription></Alert>}
    {notice && <Alert role="status"><AlertTitle>价格导入状态</AlertTitle><AlertDescription className="break-all">{notice}</AlertDescription></Alert>}
    {isLoading && <p role="status" className="text-sm text-muted-foreground">正在读取原任务收据，不会联网或重新导入…</p>}
    <Card><CardHeader><CardTitle>来源与任务</CardTitle><CardDescription>固定来源 https://models.dev/api.json。单次下载最多32 MiB、30秒超时；仅下载阶段可取消。</CardDescription></CardHeader><CardContent className="space-y-4">
      {(hasPreview || hasOperation) && <div className="space-y-2 break-all text-xs leading-6 text-muted-foreground">{hasPreview && <p>预览ID：{previewID}</p>}{hasOperation && <p>导入ID：{operationID}</p>}<p>刷新或重新进入只读核对原任务，不会自动下载、导入或换用新ID。</p></div>}
      {preview && <dl className="space-y-1 break-all text-sm leading-6"><div><dt className="inline text-muted-foreground">来源：</dt><dd className="inline">{preview.sourceUrl}</dd></div><div><dt className="inline text-muted-foreground">获取时间：</dt><dd className="inline">{formatUTC(preview.fetchedAt)}</dd></div><div><dt className="inline text-muted-foreground">SHA-256：</dt><dd className="inline">{preview.sourceHash}</dd></div></dl>}
      <div className="flex flex-wrap gap-2">{!hasPreview && !hasOperation && <Button disabled={!connected || busy || !validAddress} onClick={() => void download()}><Download className="size-4" />下载价格预览</Button>}{downloadID && <Button variant="outline" disabled={isCancelling} onClick={() => void cancelDownload()}>{isCancelling ? "正在请求取消" : "取消下载"}</Button>}{(hasPreview || hasOperation) && <><Button variant="outline" disabled={!connected || busy || isLoading || !validAddress} onClick={() => onLeave(() => setReloadVersion(value => value + 1))}><RefreshCw className="size-4" />重新读取</Button><Button variant="outline" disabled={busy} onClick={startNew}>准备新下载</Button></>}</div>
    </CardContent></Card>
    {task && <Card><CardHeader><div className="flex flex-wrap items-center gap-2"><CardTitle>导入完成收据</CardTitle><Badge>已核对导入</Badge></div><CardDescription>这是原任务结果；后续价格变化不会改写本次收据。</CardDescription></CardHeader><CardContent className="space-y-3"><p className="text-sm">已导入 {task.result.importedList.length} 项，跳过 {task.result.skippedCount} 项相同价格。</p>{!task.request && <p className="text-sm text-muted-foreground">旧记录缺少原选择，仅供历史查看，不能据此重试导入。</p>}<div className="max-h-80 space-y-2 overflow-y-auto">{task.result.importedList.map(item => <p className="break-all rounded-md border p-3 text-sm" key={item.modelId}>{item.sourceProviderId} / {item.modelId} · 修订 {item.revision}</p>)}</div></CardContent></Card>}
    {preview && !task && <Card><CardHeader><CardTitle>选择价格来源</CardTitle><CardDescription>每个模型限一个来源，最多1000项。单位为美元 / 百万Token；未知与明确免费0分别保留。</CardDescription></CardHeader><CardContent className="space-y-4">
      <label htmlFor="pricing-import-query" className="block text-sm">筛选来源或模型<Input id="pricing-import-query" className="mt-2" value={filter} disabled={busy} placeholder="来源、模型ID或名称" onChange={event => { setFilter(event.target.value); setPage(0); }} /></label>
      <p className="text-sm text-muted-foreground">匹配 {filteredList.length} 项 · 已选 {selectedMap.size} 项</p>
      {hasOperation && !pendingRequest && <p className="text-sm text-muted-foreground">当前仅核对历史任务；此页面没有冻结原选择，不提供重试导入。</p>}
      {!filteredList.length && <p className="rounded-md border p-4 text-sm text-muted-foreground">没有匹配的模型价格。</p>}
      <div className="max-h-[36rem] space-y-2 overflow-y-auto">{filteredList.slice(page * 40, (page + 1) * 40).map(candidate => {
        const key = candidateKey(candidate.sourceProviderId, candidate.modelId); const checked = selectedMap.has(key);
        const disabled = busy || hasOperation || Boolean(pendingRequest) || !["ready", "conflict"].includes(candidate.state) || !checked && (selectedModelSet.has(candidate.modelId) || selectedMap.size >= 1000);
        return <label key={key} className="flex min-h-11 items-start gap-2 rounded-md border p-3 text-sm"><span className="flex size-11 shrink-0 items-center justify-center"><Checkbox aria-label={`选择 ${candidate.sourceProviderId} / ${candidate.modelId}`} checked={checked} disabled={disabled} onCheckedChange={value => { const next = new Map(selectedMap); if (value === true) next.set(key, candidate); else next.delete(key); setSelectedMap(next); }} /></span><span className="min-w-0 space-y-2"><span className="block break-all font-medium">{candidate.sourceProviderId} / {candidate.modelId}</span><span className="block break-all text-muted-foreground">{candidate.displayName} · {importStateLabelMap[candidate.state]}</span><span className="block break-all text-xs leading-6">输入 {formatImportPrice(candidate.inputPriceNanoUsd)} · 输出 {formatImportPrice(candidate.outputPriceNanoUsd)}<br />缓存读取 {formatImportPrice(candidate.cacheReadPriceNanoUsd)} · 缓存写入 {formatImportPrice(candidate.cacheWritePriceNanoUsd)}</span>{candidate.reason && <span className="block break-all text-xs leading-6 text-muted-foreground">{candidate.reason}</span>}</span></label>;
      })}</div>
      <div className="flex flex-wrap items-center justify-between gap-2"><Button variant="outline" disabled={busy || page === 0} onClick={() => setPage(value => value - 1)}>上一页</Button><span className="text-sm text-muted-foreground">{page + 1} / {Math.max(1, Math.ceil(filteredList.length / 40))}</span><Button variant="outline" disabled={busy || (page + 1) * 40 >= filteredList.length} onClick={() => setPage(value => value + 1)}>下一页</Button></div>
      <Button disabled={!canApply} onClick={() => setConfirmOpen(true)}>{pendingRequest ? "再次确认原导入" : "审查并导入价格"}</Button>
    </CardContent></Card>}
    <DialogPrimitiveRoot open={confirmOpen} onOpenChange={setConfirmOpen}><DialogContent className="max-h-[90vh] overflow-y-auto [&>[data-slot=dialog-close]]:size-11"><DialogHeader><DialogTitle>确认导入所选价格？</DialogTitle><DialogDescription>确认 {confirmationList.length} 项来源，替换所选非用户默认价。历史费用、Provider覆盖价与用户自定义价保持原值，原子提交期间不能强行取消。</DialogDescription></DialogHeader><p className="break-all text-xs leading-6 text-muted-foreground">原预览：{preview?.operationId}<br />来源摘要：{preview?.sourceHash}</p><ul className="max-h-64 space-y-2 overflow-y-auto rounded-md border p-3 text-sm">{confirmationList.map(selection => <li className="break-all" key={selection.modelId}>{selection.sourceProviderId} / {selection.modelId}</li>)}</ul><DialogFooter><Button variant="outline" onClick={() => setConfirmOpen(false)}>返回检查</Button><Button disabled={!canApply} onClick={() => void apply()}>确认导入价格</Button></DialogFooter></DialogContent></DialogPrimitiveRoot>
  </section>;
}
