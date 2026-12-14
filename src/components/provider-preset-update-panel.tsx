import { useEffect, useId, useRef, useState } from "react";
import { api, errorMessage, type Provider, type ProviderPresetField, type ProviderPresetUpdatePreview, type ProviderPresetUpdateRequest } from "../api";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Checkbox } from "./ui/checkbox";
import { protocolLabelMap } from "./provider-form";

const fieldLabelMap: Record<ProviderPresetField, string> = { name: "名称", nameZh: "中文名称", category: "分类", protocol: "协议", baseUrl: "Base URL", authType: "认证方式", models: "模型 ID" };
const valueLabelMap: Partial<Record<ProviderPresetField, Partial<Record<string, string>>>> = {
  protocol: protocolLabelMap,
  authType: { api_key: "API Key", oauth: "OAuth", custom_header: "自定义 Header", none: "无需认证" },
  category: { official: "官方", custom: "自定义", local: "本地", preset: "预设" },
};
type PreviewState = { status: "idle" | "loading" } | { status: "failed"; message: string } | { status: "loaded"; preview: ProviderPresetUpdatePreview | null };
const displayValue = (field: ProviderPresetField, value: string | string[] | null) => {
  if (Array.isArray(value)) return value.join("、");
  return value === null ? "未设置" : valueLabelMap[field]?.[value] ?? value;
};

export function ProviderPresetUpdatePanel({ provider, busy, onBusyChange, onUpdated }: {
  provider: Provider; busy: boolean; onBusyChange: (busy: boolean) => void; onUpdated: (provider: Provider) => void;
}) {
  const [state, setState] = useState<PreviewState>({ status: "idle" });
  const [failure, setFailure] = useState("");
  const [isConfirmed, setIsConfirmed] = useState(false);
  const requestRef = useRef<ProviderPresetUpdateRequest | undefined>(undefined);
  const submittingRef = useRef(false);
  const generationRef = useRef(0);
  const confirmationID = useId();
  useEffect(() => () => { generationRef.current += 1; }, []);

  const previewUpdate = async () => {
    if (busy || submittingRef.current || requestRef.current) return;
    const generation = ++generationRef.current;
    setState({ status: "loading" }); setFailure(""); setIsConfirmed(false);
    try {
      const preview = await api.previewProviderPresetUpdate(provider.providerId);
      if (preview && (preview.providerId !== provider.providerId || preview.providerRevision !== provider.revision || !/^[a-f0-9]{64}$/.test(preview.previewHash))) throw new Error("Provider 或预设预览已变化，请重新加载连接。");
      if (generation === generationRef.current) setState({ status: "loaded", preview });
    } catch (error) { if (generation === generationRef.current) setState({ status: "failed", message: errorMessage(error) }); }
  };

  const update = async () => {
    if (busy || submittingRef.current || state.status !== "loaded" || !state.preview?.canUpdate || !isConfirmed) return;
    requestRef.current ??= { operationId: crypto.randomUUID(), providerId: provider.providerId, expectedRevision: provider.revision, previewHash: state.preview.previewHash, confirm: true };
    submittingRef.current = true; onBusyChange(true); setFailure("");
    const generation = generationRef.current;
    try {
      const updated = await api.updateProviderPreset(requestRef.current);
      if (updated.providerId !== provider.providerId) throw new Error("更新结果归属无效，请按原操作重试。");
      if (generation === generationRef.current) onUpdated(updated);
    } catch (error) { if (generation === generationRef.current) setFailure(errorMessage(error)); }
    finally { submittingRef.current = false; onBusyChange(false); }
  };

  const preview = state.status === "loaded" ? state.preview : null;
  return <Card>
    <CardHeader><CardTitle>预设模板更新</CardTitle><CardDescription>检查内置模板的新版本，保留您修改过的字段、启用状态和凭据。</CardDescription></CardHeader>
    <CardContent className="space-y-4">
      <Button variant="outline" className="min-h-11" disabled={busy || state.status === "loading" || !!requestRef.current} onClick={() => void previewUpdate()}>{state.status === "loading" ? "正在检查…" : "检查预设更新"}</Button>
      {state.status === "failed" && <Alert variant="destructive"><AlertTitle>预设读取失败</AlertTitle><AlertDescription>{state.message}</AlertDescription></Alert>}
      {state.status === "loaded" && !preview && <p role="status" className="text-sm text-muted-foreground">此连接没有已记录的预设来源，请使用编辑功能调整配置。</p>}
      {preview && <>
        <p role="status" className="text-sm">{preview.presetId} · 模板版本 {preview.currentSeedVersion} → {preview.availableSeedVersion}。{preview.canUpdate ? "可更新，以下为确认后保存的配置。" : "当前已是最新内置模板。"}</p>
        <dl className="space-y-3">{preview.fieldList.map(field => <div key={field.field} className="rounded-md border p-3 text-sm">
          <dt className="flex flex-wrap items-center gap-2 font-medium">{fieldLabelMap[field.field]}<Badge variant="outline">{field.isUserOwned ? "保留用户配置" : "跟随模板"}</Badge></dt>
          <dd className="mt-2 grid gap-2 sm:grid-cols-2"><div className="min-w-0"><span className="text-xs text-muted-foreground">当前</span><p className="wrap-anywhere">{displayValue(field.field, field.currentValue)}</p></div><div className="min-w-0"><span className="text-xs text-muted-foreground">更新后</span><p className="wrap-anywhere">{displayValue(field.field, field.proposedValue)}</p></div></dd>
        </div>)}</dl>
        {preview.canUpdate && <><label htmlFor={confirmationID} className="flex min-h-11 items-center gap-3 text-sm"><Checkbox id={confirmationID} checked={isConfirmed} disabled={busy || !!requestRef.current} onCheckedChange={value => setIsConfirmed(value === true)} />已核对以上字段，确认更新本地连接配置</label><Button className="min-h-11" disabled={busy || !isConfirmed} onClick={() => void update()}>{requestRef.current ? "按原操作重试更新" : "确认更新模板"}</Button></>}
      </>}
      {failure && <Alert variant="destructive"><AlertTitle>更新未确认</AlertTitle><AlertDescription><p className="wrap-anywhere">{failure}</p><p className="mt-2">可按原操作重试；版本冲突时重新加载连接再检查。</p><p className="mt-2 break-all font-mono text-xs">操作 ID：{requestRef.current?.operationId}</p></AlertDescription></Alert>}
    </CardContent>
  </Card>;
}
