import { useEffect, useId, useRef, useState } from "react";
import { Link } from "react-router-dom";
import { api, errorMessage, type Provider, type ProviderAccountKind, type ProviderQualificationAction, type ProviderQualificationRequest, type ProviderQualificationView } from "../api";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Checkbox } from "./ui/checkbox";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";

const accountLabelMap: Record<ProviderAccountKind, string> = { unknown: "尚未声明", api_service: "API 服务账号", official_subscription: "官方订阅账号", local_service: "本地模型服务" };
type QualificationState = { status: "loading" } | { status: "failed"; message: string } | { status: "loaded"; view: ProviderQualificationView };

export function ProviderQualificationPanel({ provider, busy, onBusyChange, onDirty, onUpdated }: {
  provider: Provider; busy: boolean; onBusyChange: (busy: boolean) => void; onDirty: (dirty: boolean) => void; onUpdated: () => void;
}) {
  const [state, setState] = useState<QualificationState>({ status: "loading" });
  const [change, setChange] = useState<ProviderQualificationAction | null>(null);
  const [isConfirmed, setIsConfirmed] = useState(false);
  const [failure, setFailure] = useState("");
  const [notice, setNotice] = useState("");
  const [reloadVersion, setReloadVersion] = useState(0);
  const submittingRef = useRef(false);
  const requestRef = useRef<ProviderQualificationRequest | undefined>(undefined);
  const mountedRef = useRef(false);
  const confirmID = useId();
  const accountID = useId();
  const probeID = useId();
  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  useEffect(() => { onDirty(change !== null); }, [change, onDirty]);
  useEffect(() => {
    let current = true;
    setState({ status: "loading" });
    void (async () => {
      try {
        const view = await api.providerQualification(provider.providerId);
        if (view.providerId !== provider.providerId) throw new Error("资格记录归属不符，请重新加载。");
        if (current) setState({ status: "loaded", view });
      } catch (error) { if (current) setState({ status: "failed", message: errorMessage(error) }); }
    })();
    return () => { current = false; };
  }, [provider.providerId, provider.revision, reloadVersion]);
  const selectChange = (next: ProviderQualificationAction | null) => {
    setChange(next); setIsConfirmed(false); setFailure(""); setNotice(""); requestRef.current = undefined;
  };
  const submit = async () => {
    if (busy || submittingRef.current || state.status !== "loaded" || !change || !isConfirmed) return;
    requestRef.current ??= { operationId: crypto.randomUUID(), providerId: provider.providerId, expectedProviderRevision: provider.revision, expectedRevision: state.view.revision, change, confirm: true };
    submittingRef.current = true; onBusyChange(true); setFailure("");
    try {
      const saved = await api.changeProviderQualification(requestRef.current);
      if (saved.providerId !== provider.providerId) throw new Error("保存结果归属不符，请按原操作重试。");
      if (mountedRef.current) {
        setState({ status: "loaded", view: saved }); setChange(null); setIsConfirmed(false); requestRef.current = undefined;
        onDirty(false); setNotice("模型资格变更已保存。"); onUpdated();
      }
    } catch (error) { if (mountedRef.current) setFailure(errorMessage(error)); }
    finally { submittingRef.current = false; if (mountedRef.current) onBusyChange(false); }
  };
  const view = state.status === "loaded" ? state.view : undefined;
  return <Card>
    <CardHeader><CardTitle>账号声明与模型路由资格</CardTitle><CardDescription>先声明服务用途，再选择近期六步诊断，明确确认后授予对应模型资格。订阅账号与未知类型不能授予。</CardDescription></CardHeader>
    <CardContent className="space-y-5">
      <p className="text-sm leading-6 text-muted-foreground">账号类型由您声明，不代表外部账号认证。诊断须在24小时内完成；资格至检查完成后7天到期，覆盖基础文本与函数工具的 JSON / SSE。图片、思考和原生工具兼容性仍需单独核实。更改声明会清除已有模型授权。</p>
      {state.status === "loading" && <p role="status" className="text-sm">正在读取本机资格…</p>}
      {state.status === "failed" && <Alert variant="destructive"><AlertTitle>资格读取失败</AlertTitle><AlertDescription>{state.message}</AlertDescription></Alert>}
      <div className="flex flex-wrap gap-2"><Button variant="outline" className="min-h-11" disabled={busy || !!change || state.status === "loading"} onClick={() => setReloadVersion(value => value + 1)}>刷新资格与诊断记录</Button><Button variant="outline" className="min-h-11" disabled={busy} asChild><Link to={`/providers/check?providerId=${encodeURIComponent(provider.providerId)}`}>前往六步协议检查</Link></Button></div>
      {view && <>
        <div className="space-y-2"><label htmlFor={accountID} className="text-sm font-medium">账号类型（当前：{accountLabelMap[view.accountKind]}）</label><Select value={change?.action === "declare" ? change.accountKind : view.accountKind} disabled={busy} onValueChange={(value: ProviderAccountKind) => selectChange({ action: "declare", accountKind: value })}><SelectTrigger id={accountID} className="min-h-11 w-full"><SelectValue /></SelectTrigger><SelectContent>{(Object.keys(accountLabelMap) as ProviderAccountKind[]).map(kind => <SelectItem key={kind} value={kind}>{accountLabelMap[kind]}</SelectItem>)}</SelectContent></Select></div>
        <div className="space-y-2"><label htmlFor={probeID} className="text-sm font-medium">成功的六步诊断（最近20条，保存时重新核对身份和时效）</label><Select value={change?.action === "grant" ? change.probeOperationId : ""} disabled={busy || !view.recentProbeList.length || !["api_service", "local_service"].includes(view.accountKind)} onValueChange={probeOperationId => selectChange({ action: "grant", probeOperationId })}><SelectTrigger id={probeID} className="min-h-11 w-full"><SelectValue placeholder="选择模型及检查时间" /></SelectTrigger><SelectContent>{view.recentProbeList.map(probe => <SelectItem key={probe.operationId} value={probe.operationId}>{probe.modelId} · {new Date(probe.checkedAt).toLocaleString()}</SelectItem>)}</SelectContent></Select></div>
        {!view.modelList.length ? <p className="text-sm text-muted-foreground">尚无模型授权。协议检查成功后仍需在此明确确认授予。</p> : <ul className="space-y-3">{view.modelList.map(model => <li key={model.modelId} className="flex flex-wrap items-center justify-between gap-3 rounded-md border p-3"><div className="min-w-0 space-y-1"><p className="break-all text-sm font-medium">{model.modelId}</p><p className="text-xs text-muted-foreground">到期：{new Date(model.expiresAt).toLocaleString()}</p><Badge variant="outline">{model.isEffective ? "本机模型资格有效" : "已过期或依据失效"}</Badge></div><Button variant="outline" className="min-h-11" disabled={busy} onClick={() => selectChange({ action: "revoke", modelId: model.modelId })}>撤销此模型资格</Button></li>)}</ul>}
      </>}
      {change && <div className="space-y-3 rounded-md border p-4"><p className="break-all text-sm font-medium">{change.action === "declare" ? `将声明为「${accountLabelMap[change.accountKind]}」并清除全部模型授权。` : change.action === "grant" ? `将使用诊断 ${change.probeOperationId} 授予该单一模型路由资格。` : `将撤销模型 ${change.modelId} 的资格，后续路由选择不再使用它。`}</p><label htmlFor={confirmID} className="flex items-start gap-3 text-sm leading-6"><Checkbox id={confirmID} checked={isConfirmed} disabled={busy} onCheckedChange={checked => setIsConfirmed(checked === true)} className="mt-1" />我已核对服务用途、模型范围和有效期，确认保存此变更。</label><div className="flex flex-wrap gap-2"><Button className="min-h-11" disabled={busy || !isConfirmed} onClick={() => void submit()}>确认保存资格变更</Button><Button variant="outline" className="min-h-11" disabled={busy} onClick={() => selectChange(null)}>取消变更</Button></div></div>}
      {failure && <Alert variant="destructive"><AlertTitle>资格变更未确认</AlertTitle><AlertDescription><p>{failure}</p><p className="mt-2">相同请求重试使用原操作 ID；重载前先取消草稿，再重新加载 Provider。</p><p className="mt-2 break-all font-mono text-xs">{requestRef.current?.operationId}</p></AlertDescription></Alert>}
      {notice && <p role="status" className="text-sm">{notice}</p>}
    </CardContent>
  </Card>;
}
