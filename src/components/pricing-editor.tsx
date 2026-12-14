import { useEffect, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { ArrowLeft, RefreshCw } from "lucide-react";
import { api, errorMessage, type Pricing, type PricingPatch, type PricingUpdateTaskView, type Provider, type PriceImportSource } from "../api";
import { formatPrice, parsePrice, priceFieldList, pricingIDPattern, pricingOperationIDPattern, validatePricing, validatePricingTask, type PriceField } from "../lib/pricing";
import { formatUTC } from "../lib/time";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogPrimitiveRoot, DialogTitle } from "./ui/dialog";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";

export function PricingEditor({ connected, providerList, busy, onBusyChange, onDirty, onLeave, onBack }: { connected: boolean; providerList: Provider[]; busy: boolean; onBusyChange: (value: boolean) => void; onDirty: (value: boolean) => void; onLeave: (action: () => void) => void; onBack: () => void }) {
  const [query, setQuery] = useSearchParams();
  const modelQuery = query.get("modelId") ?? "";
  const providerQuery = query.get("providerId") ?? "";
  const operationID = (query.get("operationId") ?? "").toLowerCase();
  const hasOperation = query.has("operationId");
  const validAddress = query.getAll("modelId").length <= 1 && query.getAll("providerId").length <= 1 && query.getAll("operationId").length <= 1 && (!modelQuery || modelQuery.trim() === modelQuery && Array.from(modelQuery).length <= 200 && !/[\u0000-\u001f\u007f-\u009f]/.test(modelQuery)) && (!providerQuery || pricingIDPattern.test(providerQuery) && providerQuery !== "00000000-0000-0000-0000-000000000000") && (!hasOperation || pricingOperationIDPattern.test(operationID));
  const [modelID, setModelID] = useState(modelQuery);
  const [providerID, setProviderID] = useState(providerQuery);
  const [displayName, setDisplayName] = useState("");
  const [pricing, setPricing] = useState<Pricing>();
  const [importSource, setImportSource] = useState<PriceImportSource | null>(null);
  const [isLoaded, setIsLoaded] = useState(false);
  const [priceInputMap, setPriceInputMap] = useState<Record<PriceField, string>>({ inputPriceNanoUsd: "", outputPriceNanoUsd: "", cacheReadPriceNanoUsd: "", cacheWritePriceNanoUsd: "" });
  const [baseline, setBaseline] = useState("");
  const [task, setTask] = useState<PricingUpdateTaskView>();
  const [pendingRequest, setPendingRequest] = useState<{ operationID: string; patch: PricingPatch }>();
  const [noReceipt, setNoReceipt] = useState(false);
  const [isLoading, setIsLoading] = useState(false);
  const [isSaving, setIsSaving] = useState(false);
  const [confirmOpen, setConfirmOpen] = useState(false);
  const [failure, setFailure] = useState("");
  const [notice, setNotice] = useState("");
  const [reloadVersion, setReloadVersion] = useState(0);
  const mutationRef = useRef(false);
  const mountedRef = useRef(false);
  const pendingRef = useRef(pendingRequest);
  const busyCallbackRef = useRef(onBusyChange);
  pendingRef.current = pendingRequest; busyCallbackRef.current = onBusyChange;
  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  const isDirty = !task && (Boolean(pendingRequest) || isLoaded && JSON.stringify({ displayName, priceInputMap }) !== baseline);
  useEffect(() => { onDirty(isDirty); return () => onDirty(false); }, [isDirty, onDirty]);
  useEffect(() => {
    let current = true;
    setFailure(""); setTask(undefined); setNoReceipt(false);
    if (!hasOperation) setIsLoaded(false);
    if (!connected || !validAddress) { setIsLoading(false); return; }
    if (!hasOperation && !modelQuery) { setIsLoading(false); return; }
    setIsLoading(true);
    void (async () => {
      try {
        if (hasOperation) {
          try {
            const frozen = pendingRef.current?.operationID === operationID ? pendingRef.current.patch : undefined;
            const view = validatePricingTask(await api.pricingUpdateStatus(operationID), operationID, frozen);
            if (modelQuery && view.result.modelId !== modelQuery || (modelQuery || query.has("providerId")) && view.result.providerId !== (providerQuery || null)) throw Error("原价格收据与地址中的模型或Provider不一致。");
            if (current && !mutationRef.current) setTask(view);
          } catch (error) {
            if (typeof error !== "object" || error === null || !("code" in error) || error.code !== "not_found") throw error;
            if (!pendingRef.current || pendingRef.current.operationID !== operationID) throw Error("未发现已提交收据，且当前页面没有冻结原请求。请重新读取当前价格，不能推断保存成功或自动重试。");
            if (current && !mutationRef.current) setNoReceipt(true);
          }
          return;
        }
        setIsLoaded(false); setPricing(undefined); setImportSource(null);
        let saved: Pricing | undefined;
        try { saved = validatePricing(await api.pricing(modelQuery, providerQuery || undefined), modelQuery, providerQuery); }
        catch (error) { if (providerQuery || typeof error !== "object" || error === null || !("code" in error) || error.code !== "not_found") throw error; }
        const inputMap = { inputPriceNanoUsd: formatPrice(saved?.inputPriceNanoUsd ?? null), outputPriceNanoUsd: formatPrice(saved?.outputPriceNanoUsd ?? null), cacheReadPriceNanoUsd: formatPrice(saved?.cacheReadPriceNanoUsd ?? null), cacheWritePriceNanoUsd: formatPrice(saved?.cacheWritePriceNanoUsd ?? null) };
        const source = saved?.priceSource === "imported" ? await api.pricingImportSource(modelQuery) : null;
        if (current && !mutationRef.current) {
          const name = saved?.displayName ?? modelQuery;
          setModelID(modelQuery); setProviderID(providerQuery); setDisplayName(name); setPricing(saved); setPriceInputMap(inputMap); setImportSource(source); setIsLoaded(true); setBaseline(JSON.stringify({ displayName: name, priceInputMap: inputMap }));
        }
      } catch (error) { if (current && !mutationRef.current) setFailure(errorMessage(error)); }
      finally { if (current && !mutationRef.current) setIsLoading(false); }
    })();
    return () => { current = false; };
  }, [connected, validAddress, hasOperation, operationID, modelQuery, providerQuery, reloadVersion]);
  const canSave = connected && validAddress && !busy && !isSaving && !isLoading && !failure && !task && (hasOperation ? noReceipt && pendingRequest?.operationID === operationID : isLoaded);
  const savePricing = async () => {
    if (!canSave || mutationRef.current) return;
    let frozen = pendingRequest;
    try {
      if (!frozen) frozen = { operationID: crypto.randomUUID(), patch: { providerId: providerID || undefined, modelRecordId: pricing?.modelRecordId, modelId: modelID, displayName, inputPriceNanoUsd: parsePrice(priceInputMap.inputPriceNanoUsd), outputPriceNanoUsd: parsePrice(priceInputMap.outputPriceNanoUsd), cacheReadPriceNanoUsd: parsePrice(priceInputMap.cacheReadPriceNanoUsd), cacheWritePriceNanoUsd: parsePrice(priceInputMap.cacheWritePriceNanoUsd), expectedRevision: pricing?.revision ?? 0, confirm: true } };
      if (!frozen.patch.displayName.trim()) throw Error("请输入显示名称。");
    } catch (error) { setFailure(errorMessage(error)); setConfirmOpen(false); return; }
    const request = frozen;
    mutationRef.current = true; setIsSaving(true); busyCallbackRef.current(true); setPendingRequest(request); pendingRef.current = request; setConfirmOpen(false); setFailure(""); setNotice("");
    if (!hasOperation) { const next = new URLSearchParams(query); next.set("operationId", request.operationID); setQuery(next, { replace: true, state: { navigationIntent: "record-operation" } }); }
    try {
      validatePricing(await api.savePricing(request.operationID, request.patch), request.patch.modelId, request.patch.providerId ?? "");
      const view = validatePricingTask(await api.pricingUpdateStatus(request.operationID), request.operationID, request.patch);
      if (mountedRef.current) { setTask(view); setNotice("已核对原保存收据；历史费用保持原价格快照。"); }
    } catch (error) { if (mountedRef.current) setNotice("保存结果尚需核对：" + errorMessage(error) + "。已保留冻结原请求与操作ID，不会自动换ID重发。"); }
    finally { mutationRef.current = false; if (mountedRef.current) { setIsSaving(false); setIsLoading(false); busyCallbackRef.current(false); setReloadVersion(value => value + 1); } }
  };
  const loadPricing = () => onLeave(() => {
    const next = new URLSearchParams(); if (modelID.trim()) next.set("modelId", modelID.trim()); if (providerID) next.set("providerId", providerID);
    setNotice(""); setConfirmOpen(false); setPendingRequest(undefined); pendingRef.current = undefined; setQuery(next); setReloadVersion(value => value + 1);
  });
  const reload = () => onLeave(() => { setNotice(""); setConfirmOpen(false); setReloadVersion(value => value + 1); });
  const prepareNext = () => onLeave(() => {
    const next = new URLSearchParams(); const value = task?.result;
    if (value?.modelId ?? modelQuery) next.set("modelId", value?.modelId ?? modelQuery); if (value?.providerId ?? providerQuery) next.set("providerId", value?.providerId ?? providerQuery);
    setConfirmOpen(false); setPendingRequest(undefined); pendingRef.current = undefined; setNotice(""); setQuery(next);
  });
  const shown = task?.result;
  return <section className="space-y-5 [--destructive:oklch(0.52_0.245_27.325)] dark:[--destructive:oklch(0.80_0.191_22.216)]">
    <div className="flex flex-wrap items-start justify-between gap-4"><div><h2 className="text-2xl font-semibold">模型自定义价格</h2><p className="mt-2 max-w-2xl text-sm leading-6 text-muted-foreground">配置全局默认价或Provider逐项覆盖价。保存仅影响后续请求，不重计历史账目。</p></div><div className="flex flex-wrap gap-2"><Button variant="outline" disabled={busy} onClick={onBack}><ArrowLeft size={16} aria-hidden="true" />返回用量</Button><Button variant="outline" disabled={busy || isLoading || !connected} onClick={reload}><RefreshCw size={16} aria-hidden="true" />重新读取</Button></div></div>
    {!validAddress && <Alert variant="destructive"><AlertTitle>价格入口无效</AlertTitle><AlertDescription className="text-destructive">请使用单一模型、Provider及有效UUID v4操作ID。</AlertDescription></Alert>}
    {!connected && <Alert><AlertTitle>后端未连接</AlertTitle><AlertDescription>连接桌面后端后才能读取或保存价格。</AlertDescription></Alert>}
    {failure && <Alert variant="destructive"><AlertTitle>价格或收据未确认</AlertTitle><AlertDescription className="break-all text-destructive">{failure}</AlertDescription></Alert>}
    {notice && <Alert><AlertTitle>操作提示</AlertTitle><AlertDescription className="break-all">{notice}</AlertDescription></Alert>}
    {isLoading && <p role="status" className="text-sm">正在读取价格或核对原保存收据…</p>}
    {hasOperation && <Card><CardHeader><div className="flex flex-wrap justify-between gap-3"><CardTitle>原保存收据</CardTitle><Badge variant="outline">{task ? "已核对保存" : "尚未确认"}</Badge></div><CardDescription className="break-all font-mono">{operationID}</CardDescription></CardHeader><CardContent className="space-y-3 text-sm">{shown ? <><p className="break-all">{shown.providerId ? "Provider覆盖价" : "全局默认价"} · {shown.modelId} · revision {shown.revision}</p><p>这是原保存时的价格，不代表当前最新版本。</p><dl className="grid gap-3 sm:grid-cols-2">{priceFieldList.map(field => <div key={field.key}><dt className="text-muted-foreground">{field.label}（美元 / 百万Token）</dt><dd className="mt-1">{formatPrice(shown[field.key]) || (shown.providerId ? "默认价回退" : "未知")}</dd></div>)}</dl>{!task?.request && <p>旧记录缺少原请求，仅供历史查看，不能据此重试保存。</p>}</> : <p>刷新及重新进入仅查询，不会自动保存。</p>}{noReceipt && <p>未发现已提交收据。这不表示保存成功；再次确认只提交当前页面保留的冻结原请求及原ID。</p>}<Button variant="outline" disabled={busy} onClick={prepareNext}>重新读取当前价格并准备编辑</Button></CardContent></Card>}
    {!hasOperation && <Card><CardHeader><CardTitle>选择价格范围</CardTitle><CardDescription>Provider覆盖价只适用于该Provider已登记的模型。</CardDescription></CardHeader><CardContent className="space-y-4">
      <label htmlFor="pricing-provider-scope" className="block text-sm">价格范围<Select value={providerID || "__global__"} disabled={busy || isLoading || isLoaded} onValueChange={value => { setProviderID(value === "__global__" ? "" : value); setModelID(""); }}><SelectTrigger id="pricing-provider-scope" className="mt-2 min-h-11 w-full"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="__global__">全局默认价</SelectItem>{providerList.map(provider => <SelectItem key={provider.providerId} value={provider.providerId}>{provider.name} · 覆盖价</SelectItem>)}</SelectContent></Select></label>
      <label htmlFor="pricing-model-id" className="block text-sm">模型ID<Input id="pricing-model-id" className="mt-2" list="pricing-model-list" value={modelID} maxLength={200} disabled={busy || isLoading || isLoaded} onChange={event => setModelID(event.target.value)} /></label><datalist id="pricing-model-list">{Array.from(new Set(providerList.filter(provider => !providerID || provider.providerId === providerID).flatMap(provider => provider.models))).map(model => <option key={model} value={model} />)}</datalist>
      {!isLoaded && <Button disabled={busy || isLoading || !connected || !validAddress || !modelID.trim()} onClick={loadPricing}>读取 / 新建价格</Button>}
      {isLoaded && <Button variant="outline" disabled={busy || isLoading} onClick={() => onLeave(() => setQuery(new URLSearchParams()))}>更换模型或价格范围</Button>}
    </CardContent></Card>}
    {isLoaded && !task && <Card><CardHeader><CardTitle>{providerID ? "Provider模型覆盖价" : "全局默认价"}</CardTitle><CardDescription className="break-all">{modelID} · {pricing ? `当前来源：${pricing.priceSource} · revision ${pricing.revision}` : "当前无默认价，保存后创建自定义价格。"}</CardDescription></CardHeader><CardContent><form className="space-y-4" onSubmit={event => { event.preventDefault(); setFailure(""); setConfirmOpen(true); }}>
      {importSource && <p className="break-all text-xs leading-6 text-muted-foreground">来源：{importSource.sourceUrl} / {importSource.sourceProviderId}<br />导入时间：{formatUTC(importSource.importedAt)}<br />SHA-256：{importSource.sourceHash}</p>}
      <label htmlFor="pricing-display-name" className="block text-sm">显示名称<Input id="pricing-display-name" className="mt-2" value={displayName} maxLength={200} disabled={busy || Boolean(providerID) || Boolean(pendingRequest)} required onChange={event => { setDisplayName(event.target.value); setFailure(""); }} /></label>
      <div className="grid gap-4 sm:grid-cols-2">{priceFieldList.map(field => <label key={field.key} htmlFor={`pricing-${field.key}`} className="text-sm">{field.label}（美元 / 百万Token）<Input id={`pricing-${field.key}`} className="mt-2" inputMode="decimal" value={priceInputMap[field.key]} disabled={busy || Boolean(pendingRequest)} aria-describedby="pricing-price-help" placeholder={providerID ? "默认价回退" : "未知"} onChange={event => { setPriceInputMap({ ...priceInputMap, [field.key]: event.target.value }); setFailure(""); }} /></label>)}</div>
      {providerID && pricing && <div className="rounded-md border p-3 text-sm leading-6"><p className="font-medium">读取时的生效价</p>{priceFieldList.map(field => <p key={field.key}>{field.label}：{formatPrice(pricing[field.effectiveKey]) || "未知"} · {pricing[field.key] === null ? "默认价回退" : "Provider覆盖"}</p>)}</div>}
      <p id="pricing-price-help" className="text-sm leading-6 text-muted-foreground">{providerID ? "留空逐项使用全局默认价；默认价缺失时为未知。" : "留空表示单价未知。"}0表示明确免费。最多9位小数；保存不会重新计算历史账目。</p>
      <Button type="submit" disabled={!canSave}>{pendingRequest ? "再次确认原保存" : "审查并保存价格"}</Button>
    </form></CardContent></Card>}
    <DialogPrimitiveRoot open={confirmOpen} onOpenChange={setConfirmOpen}><DialogContent className="max-h-[90vh] overflow-y-auto [&>[data-slot=dialog-close]]:size-11"><DialogHeader><DialogTitle>确认保存模型价格？</DialogTitle><DialogDescription className="break-all">{pendingRequest?.patch.modelId ?? modelID} · {providerID ? "Provider覆盖价" : "全局默认价"}。仅影响后续请求，历史费用不重计；提交后不强行取消。</DialogDescription></DialogHeader><dl className="space-y-2 rounded-md border p-3 text-sm">{priceFieldList.map(field => <div className="flex flex-wrap justify-between gap-2" key={field.key}><dt>{field.label}（美元 / 百万Token）</dt><dd className="break-all font-medium">{(pendingRequest ? formatPrice(pendingRequest.patch[field.key]) : priceInputMap[field.key].trim()) || (providerID ? "默认价回退" : "未知")}</dd></div>)}</dl><DialogFooter><Button variant="outline" onClick={() => setConfirmOpen(false)}>返回检查</Button><Button disabled={!canSave} onClick={() => void savePricing()}>确认保存价格</Button></DialogFooter></DialogContent></DialogPrimitiveRoot>
  </section>;
}
