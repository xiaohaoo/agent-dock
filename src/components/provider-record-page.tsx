import { useEffect, useRef, useState } from "react";
import { ArrowLeft, Pencil, RefreshCw } from "lucide-react";
import { api, errorMessage, type Provider, type ProviderPatch, type ProviderWriteRequest } from "../api";
import { ProviderForm, protocolLabelMap } from "./provider-form";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { ProviderPresetUpdatePanel } from "./provider-preset-update-panel";
import { ProviderQualificationPanel } from "./provider-qualification-panel";

type ProviderReadState = { status: "loading" } | { status: "failed"; message: string } | { status: "loaded"; provider: Provider };
const providerIDPattern = /^[\da-f]{8}-[\da-f]{4}-[\da-f]{4}-[\da-f]{4}-[\da-f]{12}$/i;
const categoryLabelMap = { custom: "自定义", official: "官方", local: "本地", preset: "预设" };
const authLabelMap = { api_key: "API Key", oauth: "OAuth", custom_header: "自定义 Header", none: "无需认证" };
const eligibilityLabelMap = { allowed: "允许", denied: "禁止", unknown: "未知" };
const verificationLabelMap = { verified: "已核实", unverified: "待核实", expired: "已过期", invalid: "无效" };

export function ProviderRecordPage({ mode, providerID, connected, busy, onBusyChange, onDirty, onLeave, onBack, onEdit, onSaved }: {
  mode: "create" | "view" | "edit";
  providerID?: string;
  connected: boolean;
  busy: boolean;
  onBusyChange: (value: boolean) => void;
  onDirty: (value: boolean) => void;
  onLeave: (action: () => void) => void;
  onBack: () => void;
  onEdit: (providerID: string) => void;
  onSaved: (provider: Provider) => void;
}) {
  const [readState, setReadState] = useState<ProviderReadState>({ status: "loading" });
  const [reloadVersion, setReloadVersion] = useState(0);
  const [saveError, setSaveError] = useState("");
  const saveRequestRef = useRef<ProviderWriteRequest | undefined>(undefined);
  const savingRef = useRef(false);
  const mountedRef = useRef(false);
  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  useEffect(() => {
    let current = true;
    setReadState({ status: "loading" });
    if (!connected || mode === "create") return () => { current = false; };
    if (!providerID || !providerIDPattern.test(providerID) || providerID.replace(/[0-]/g, "") === "") {
      setReadState({ status: "failed", message: "Provider ID 无效，请从列表选择连接。" });
      return () => { current = false; };
    }
    void (async () => {
      try {
        const provider = await api.getProvider(providerID);
        if (provider.providerId.toLowerCase() !== providerID.toLowerCase()) throw new Error("返回的 Provider 与当前地址不一致，请重新加载。");
        if (current) setReadState({ status: "loaded", provider });
      } catch (error) { if (current) setReadState({ status: "failed", message: errorMessage(error) }); }
    })();
    return () => { current = false; };
  }, [connected, mode, providerID, reloadVersion]);
  const reload = () => onLeave(() => {
    saveRequestRef.current = undefined;
    setSaveError("");
    setReloadVersion(value => value + 1);
  });
  const save = async (patch: ProviderPatch) => {
    if (!connected || busy || savingRef.current || mode === "view" || (mode === "edit" && readState.status !== "loaded")) return;
    const provider = mode === "edit" && readState.status === "loaded" ? readState.provider : undefined;
    let request: ProviderWriteRequest = { operationId: saveRequestRef.current?.operationId ?? crypto.randomUUID(), providerId: provider?.providerId, expectedRevision: provider?.revision ?? 0, patch, credentialChanges: [], confirm: true };
    // 响应丢失后，原版本和补丁不变时复用原收据；修改请求才生成新 ID。
    if (saveRequestRef.current && JSON.stringify(request) !== JSON.stringify(saveRequestRef.current)) request = { ...request, operationId: crypto.randomUUID() };
    saveRequestRef.current = request;
    savingRef.current = true; onBusyChange(true); setSaveError("");
    try {
      const saved = await api.saveProvider(request);
      if (!providerIDPattern.test(saved.providerId) || saved.providerId.replace(/[0-]/g, "") === "" || (provider && saved.providerId.toLowerCase() !== provider.providerId.toLowerCase())) throw new Error("保存结果的 Provider 归属无效，请按原操作重试。");
      if (mountedRef.current) onSaved(saved);
    } catch (error) { if (mountedRef.current) setSaveError(errorMessage(error)); }
    finally { savingRef.current = false; if (mountedRef.current) onBusyChange(false); }
  };
  const provider = mode !== "create" && readState.status === "loaded" ? readState.provider : undefined;
  const title = mode === "create" ? "新增 Provider" : mode === "edit" ? "编辑 Provider" : "Provider 详情";
  return <div className="space-y-5">
    <div className="flex flex-wrap items-start justify-between gap-4">
      <div><h2 className="text-2xl font-semibold">{title}</h2><p className="mt-2 max-w-2xl text-sm leading-6 text-muted-foreground">{mode === "view" ? "查看本地保存的连接、模型及核验状态。" : "保存连接和模型配置；凭据通过系统密钥链单独管理。"}</p></div>
      <div className="flex flex-wrap items-center gap-2">{provider && <Badge variant="outline">版本 {provider.revision}</Badge>}<Button className="min-h-11" variant="outline" disabled={busy} onClick={onBack}><ArrowLeft size={16} aria-hidden="true" />返回 Providers</Button>{mode !== "create" && <Button className="min-h-11" variant="outline" disabled={!connected || busy || readState.status === "loading"} onClick={reload}><RefreshCw size={16} aria-hidden="true" />重新加载</Button>}</div>
    </div>
    {!connected ? <p role="status" className="text-sm text-muted-foreground">连接本地数据库后查看或编辑 Provider。</p> : mode !== "create" && readState.status === "loading" ? <p role="status" className="text-sm text-muted-foreground">正在加载 Provider…</p> : mode !== "create" && readState.status === "failed" ? <Alert variant="destructive"><AlertTitle>Provider 读取失败</AlertTitle><AlertDescription><p className="wrap-anywhere">{readState.message}</p><p className="mt-2">可以重新加载，或返回列表选择其他连接。</p></AlertDescription></Alert> : mode === "view" && provider ? <Card>
      <CardHeader><div className="flex flex-wrap items-start justify-between gap-3"><div className="min-w-0"><CardTitle className="wrap-anywhere">{provider.name}</CardTitle>{provider.nameZh && <CardDescription className="mt-1 wrap-anywhere">{provider.nameZh}</CardDescription>}</div><Button className="min-h-11" disabled={busy} onClick={() => onEdit(provider.providerId)}><Pencil size={16} aria-hidden="true" />编辑 Provider</Button></div></CardHeader>
      <CardContent><dl className="grid gap-5 text-sm sm:grid-cols-2">
        <div className="col-span-full"><dt className="text-muted-foreground">Base URL</dt><dd className="mt-2 break-all">{provider.baseUrl}</dd></div>
        <div><dt className="text-muted-foreground">协议</dt><dd className="mt-2">{protocolLabelMap[provider.protocol]}</dd></div>
        <div><dt className="text-muted-foreground">分类</dt><dd className="mt-2">{categoryLabelMap[provider.category]}</dd></div>
        <div><dt className="text-muted-foreground">认证方式</dt><dd className="mt-2">{authLabelMap[provider.authType]}</dd></div>
        <div><dt className="text-muted-foreground">连接状态</dt><dd className="mt-2">{provider.enabled ? "已启用" : "已禁用"}</dd></div>
        <div><dt className="text-muted-foreground">路由资格</dt><dd className="mt-2">{eligibilityLabelMap[provider.routeEligibility]}</dd></div>
        <div><dt className="text-muted-foreground">核验状态</dt><dd className="mt-2">{verificationLabelMap[provider.verificationState]}</dd></div>
        <div className="col-span-full"><dt className="text-muted-foreground">模型 ID</dt><dd className="mt-2 flex flex-wrap gap-2">{provider.models.map(model => <Badge key={model} variant="outline" className="h-auto max-w-full whitespace-normal break-all py-1">{model}</Badge>)}</dd></div>
        <div className="col-span-full"><dt className="text-muted-foreground">Provider ID</dt><dd className="mt-2 break-all font-mono text-xs">{provider.providerId}</dd></div>
      </dl></CardContent>
    </Card> : <>
      {saveError && <Alert variant="destructive"><AlertTitle>保存未确认</AlertTitle><AlertDescription><p className="wrap-anywhere">{saveError}</p><p className="mt-2">草稿已保留。相同请求可按原操作再次保存；版本冲突时可重新加载最新配置。</p><p className="mt-2 break-all font-mono text-xs">操作 ID：{saveRequestRef.current?.operationId}</p></AlertDescription></Alert>}
      <Card><CardContent><ProviderForm key={`${providerID ?? "new"}:${reloadVersion}`} provider={provider} busy={busy} onDirty={onDirty} onSave={patch => void save(patch)} onClose={onBack} /></CardContent></Card>
    </>}
    {mode === "view" && provider && connected && <ProviderQualificationPanel key={`qualification:${provider.providerId}:${provider.revision}`} provider={provider} busy={busy} onBusyChange={onBusyChange} onDirty={onDirty} onUpdated={() => setReloadVersion(value => value + 1)} />}
    {mode === "view" && provider && connected && <ProviderPresetUpdatePanel key={`${provider.providerId}:${provider.revision}`} provider={provider} busy={busy} onBusyChange={onBusyChange} onUpdated={updated => { setReloadVersion(value => value + 1); onSaved(updated); }} />}
  </div>;
}
