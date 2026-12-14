import { useEffect, useRef, useState } from "react";
import { api, errorMessage } from "../api";
import type { Provider, RoutingNativePreview, ToolBinding } from "../api";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogPrimitiveRoot, DialogTitle } from "./ui/dialog";
import { Label } from "./ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Table, TableBody, TableCaption, TableCell, TableHead, TableHeader, TableRow } from "./ui/table";

export function RoutingNativePanel({ providerList, binding, connected, busy, listening, onBusyChange, onChanged, onNotice }: {
  providerList: Provider[]; binding?: ToolBinding; connected: boolean; busy: boolean; listening: boolean;
  onBusyChange: (busy: boolean) => void; onChanged: () => Promise<void>; onNotice: (message: string) => void;
}) {
  const [providerId, setProviderId] = useState("");
  const [modelId, setModelId] = useState("");
  const [preview, setPreview] = useState<RoutingNativePreview>();
  const [error, setError] = useState("");
  const [operationId, setOperationId] = useState("");
  const [phase, setPhase] = useState<"idle" | "preview" | "publish">("idle");
  const activeRef = useRef(false);
  const mountedRef = useRef(true);
  const triggerRef = useRef<HTMLButtonElement>(null);
  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  useEffect(() => { setPreview(undefined); }, [providerList, binding?.revision, listening]);
  const eligibleList = providerList.filter((provider) => provider.enabled && provider.routeEligibility === "allowed" && provider.verificationState === "verified" && provider.protocol === "openai_responses" && provider.authType === "api_key");
  const provider = eligibleList.find((item) => item.providerId === providerId);
  const unavailable = busy || !connected || phase !== "idle";

  async function review(kind: "takeover" | "restore") {
    if (unavailable || activeRef.current) return;
    activeRef.current = true; setPhase("preview"); setPreview(undefined); setError(""); onBusyChange(true);
    try {
      const next = await api.routingCodexPreview(kind === "restore" ? { kind } : { kind, providerId, modelId });
      if (next.selection.kind !== kind) throw new Error("原生配置预览类型不一致，请重新审查。");
      if (mountedRef.current) setPreview(next);
    } catch (cause) { if (mountedRef.current) setError(errorMessage(cause)); }
    finally { activeRef.current = false; if (mountedRef.current) setPhase("idle"); onBusyChange(false); }
  }

  async function publish() {
    if (!preview || unavailable || activeRef.current) return;
    const reviewed = preview;
    const id = reviewed.selection.request.operationId;
    activeRef.current = true; setPhase("publish"); setPreview(undefined); setError(""); setOperationId(id); onBusyChange(true);
    try {
      const receipt = await api.routingCodexPublish({ selection: reviewed.selection, cliRevision: reviewed.cliRevision, confirm: true });
      if (receipt.operationId !== id || receipt.status !== "committed") throw new Error("原生配置发布尚未确认，请查看原操作。");
      onNotice(reviewed.selection.kind === "takeover" ? "Codex 路由配置已发布；请重启 Codex 后使用。" : "Codex 直连配置已恢复；请重启 Codex。监听可在确认其他工具已恢复后停止。");
    } catch (cause) { if (mountedRef.current) setError(`操作未确认完成：${errorMessage(cause)}`); }
    finally {
      try { await onChanged(); } catch (cause) { if (mountedRef.current) setError(`刷新实际状态失败：${errorMessage(cause)}`); }
      activeRef.current = false; if (mountedRef.current) setPhase("idle"); onBusyChange(false);
    }
  }

  return <Card className="mb-5" aria-label="Codex 原生路由"><CardHeader><CardTitle className="text-base">Codex 原生配置</CardTitle><CardDescription>支持 Windows / Codex 0.162.1 / 显式 CODEX_HOME。接管前请建立直连绑定、准备入口令牌、启用合格的故障转移成员并启动监听。</CardDescription></CardHeader><CardContent className="space-y-4">
    <p className="text-sm text-muted-foreground">预览会核对实际 CLI、工具路径、凭据和全部启用成员。Provider 诊断通过不会自动授予路由资格。</p>
    <div className="grid gap-4 sm:grid-cols-2"><div className="space-y-2"><Label htmlFor="native-route-provider">首选 Provider</Label><Select value={providerId} disabled={unavailable} onValueChange={(id) => { setProviderId(id); setModelId(""); setPreview(undefined); }}><SelectTrigger id="native-route-provider" className="min-h-11 w-full"><SelectValue placeholder="选择已核实的 Provider" /></SelectTrigger><SelectContent>{eligibleList.map((item) => <SelectItem key={item.providerId} value={item.providerId}>{item.name}</SelectItem>)}</SelectContent></Select></div><div className="space-y-2"><Label htmlFor="native-route-model">请求模型</Label><Select value={modelId} disabled={unavailable || !provider} onValueChange={(id) => { setModelId(id); setPreview(undefined); }}><SelectTrigger id="native-route-model" className="min-h-11 w-full"><SelectValue placeholder="选择模型" /></SelectTrigger><SelectContent>{provider?.models.map((id) => <SelectItem key={id} value={id}>{id}</SelectItem>)}</SelectContent></Select></div></div>
    {!eligibleList.length && <p role="status" className="text-sm">当前列表没有可接管的 Provider。资格未知或未核实的 Provider 不能用于路由。</p>}
    {error && <Alert variant="destructive"><AlertTitle>原生配置操作失败</AlertTitle><AlertDescription className="break-words">{error}</AlertDescription></Alert>}
    {operationId && <p className="break-all font-mono text-xs text-muted-foreground">最近发布操作：{operationId}</p>}
    {phase !== "idle" && <p role="status" className="text-sm">{phase === "preview" ? "正在核对实际环境并生成配置差异…" : "正在备份并原子发布配置，请等待结果。"}</p>}
    <div className="flex flex-wrap gap-3"><Button className="min-h-11" disabled={unavailable || !listening || binding?.mode !== "direct" || !provider || !modelId} onClick={(event) => { triggerRef.current = event.currentTarget; void review("takeover"); }}>预览路由接管…</Button><Button variant="outline" className="min-h-11" disabled={unavailable || binding?.mode !== "routing"} onClick={(event) => { triggerRef.current = event.currentTarget; void review("restore"); }}>预览直连恢复…</Button></div>
    <DialogPrimitiveRoot open={Boolean(preview)} onOpenChange={(open) => { if (!open) setPreview(undefined); }}><DialogContent className="max-h-[85vh] overflow-y-auto sm:max-w-3xl" onCloseAutoFocus={(event) => { event.preventDefault(); triggerRef.current?.focus(); }}><DialogHeader><DialogTitle>{preview?.selection.kind === "restore" ? "确认恢复 Codex 直连" : "确认接管 Codex 路由"}</DialogTitle><DialogDescription>确认后将保存加密恢复点并发布以下受管字段，其他用户配置保留。审查后环境发生变化会停止发布。</DialogDescription></DialogHeader>{preview && <><p className="text-sm">实际 Codex {preview.observedVersion} <Badge variant="outline">契约 v{preview.contractVersion}</Badge></p><Table><TableCaption>认证值始终隐藏；发布后需要重启 Codex。</TableCaption><TableHeader><TableRow><TableHead>字段</TableHead><TableHead>当前</TableHead><TableHead>发布后</TableHead></TableRow></TableHeader><TableBody>{preview.diffList.map((field) => <TableRow key={field.keyPath.join(".")}><TableCell className="max-w-56 break-all whitespace-normal font-mono text-xs">{field.keyPath.join(".")}{field.changed && <Badge variant="secondary" className="ml-2">将修改</Badge>}</TableCell><TableCell className="max-w-56 break-all whitespace-normal text-xs">{field.before == null ? "未设置" : field.redacted ? "已隐藏" : field.before}</TableCell><TableCell className="max-w-56 break-all whitespace-normal text-xs">{field.after == null ? "未设置" : field.redacted ? "已隐藏" : field.after}</TableCell></TableRow>)}</TableBody></Table></>}<DialogFooter><Button variant="outline" className="min-h-11" onClick={() => setPreview(undefined)}>取消</Button><Button className="min-h-11" disabled={unavailable} onClick={() => void publish()}>确认发布</Button></DialogFooter></DialogContent></DialogPrimitiveRoot>
  </CardContent></Card>;
}
