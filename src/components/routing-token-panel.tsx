import { useEffect, useRef, useState } from "react";
import { RefreshCw, ShieldCheck } from "lucide-react";
import { api, errorMessage } from "../api";
import type { RouteTokenStatus, ToolId } from "../api";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogPrimitiveRoot, DialogTitle } from "./ui/dialog";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

type Confirmation = { kind: "prepare"; status: RouteTokenStatus } | { kind: "recover"; operationID: string };
const stateLabelMap = { absent: "尚未准备", ready: "令牌已准备", unreadable: "凭据不可读取", recovery_required: "有待恢复操作" };

export function RoutingTokenPanel({ toolID, connected, busy, onBusyChange, onNotice }: { toolID: ToolId; connected: boolean; busy: boolean; onBusyChange: (value: boolean) => void; onNotice: (message: string) => void }) {
  const [status, setStatus] = useState<RouteTokenStatus>();
  const [isLoading, setIsLoading] = useState(false);
  const [isSaving, setIsSaving] = useState(false);
  const [error, setError] = useState("");
  const [confirmation, setConfirmation] = useState<Confirmation>();
  const mountedRef = useRef(true);
  const activeRef = useRef(false);
  const loadRequestIDRef = useRef(0);
  const triggerRef = useRef<HTMLButtonElement>(null);
  useEffect(() => { mountedRef.current = true; if (connected) void load(); return () => { mountedRef.current = false; loadRequestIDRef.current++; }; }, [connected, toolID]);
  async function load() {
    const requestID = ++loadRequestIDRef.current;
    setIsLoading(true); setStatus(undefined); setError("");
    try {
      const next = await api.routingTokenStatus(toolID);
      if (next.toolId !== toolID) throw new Error("令牌状态的工具身份不一致，请重新查询。");
      if (mountedRef.current && requestID === loadRequestIDRef.current) setStatus(next);
    } catch (cause) { if (mountedRef.current && requestID === loadRequestIDRef.current) setError(errorMessage(cause)); }
    finally { if (mountedRef.current && requestID === loadRequestIDRef.current) setIsLoading(false); }
  }
  async function execute() {
    if (!confirmation || activeRef.current || busy) return;
    const selected = confirmation;
    activeRef.current = true; setIsSaving(true); setConfirmation(undefined); setError(""); onBusyChange(true);
    try {
      if (selected.kind === "prepare") {
        const operationID = crypto.randomUUID();
        const receipt = await api.routingTokenPrepare({ operationId: operationID, toolId: toolID, expectedRevision: selected.status.revision, confirm: true });
        if (receipt.operationId !== operationID || receipt.toolId !== toolID) throw new Error("令牌准备收据身份不一致，请查询实际状态。");
        onNotice(receipt.cleanupRequired ? "新路由令牌已保存，旧条目清理尚未完成；请按原操作恢复。" : "路由令牌已保存到系统密钥链。工具配置尚未由此操作修改。");
      } else {
        const receipt = await api.routingTokenRecover(selected.operationID);
        if (receipt.operationId !== selected.operationID) throw new Error("令牌恢复收据身份不一致，请查询原操作。");
        if (!["completed", "rolled_back", "cleanup_required"].includes(receipt.status)) throw new Error("令牌恢复状态未确认，请查询原操作。");
        onNotice(receipt.status === "rolled_back" ? "新令牌未提交，已保留旧引用并完成清理。" : receipt.status === "cleanup_required" ? "当前令牌已保存，旧条目仍待清理。" : "原令牌操作已完成恢复，工具配置尚未由此操作修改。");
      }
      await load();
    } catch (cause) {
      await load();
      if (mountedRef.current) setError(`操作未确认完成：${errorMessage(cause)}`);
    } finally { activeRef.current = false; if (mountedRef.current) setIsSaving(false); onBusyChange(false); }
  }
  const unavailable = !connected || busy || isLoading || isSaving;
  return <Card className="mb-5" aria-label="工具路由令牌"><CardHeader><div className="flex flex-wrap items-center justify-between gap-3"><CardTitle className="flex items-center gap-2 text-base"><ShieldCheck className="size-4" aria-hidden="true" />入口认证</CardTitle><Badge variant="outline">{status ? stateLabelMap[status.state] : isLoading ? "正在核实" : "状态未知"}</Badge></div><CardDescription>每个工具独立使用系统密钥链中的路由令牌，与 Provider 凭据分开保存。此处准备令牌，工具配置仍需单独接管。</CardDescription></CardHeader><CardContent className="space-y-4">
    {status && <><p role="status" className="text-sm">{status.state === "ready" ? "令牌可读取，尚不代表工具已启用路由。" : status.state === "unreadable" ? "当前引用不可读取。退出路由后可明确确认更换令牌。" : status.state === "recovery_required" ? "已保留原操作及恢复依据，请先继续恢复。" : "尚无此工具的入口令牌。准备操作不会改写工具原生文件。"}</p><p className="text-xs text-muted-foreground">选用工具：{toolID.replace(/_/g, " ")} · {status.revision == null ? "尚无修订" : `修订 ${status.revision}`}</p>{status.pendingOperationId && <p className="break-all font-mono text-xs text-muted-foreground">操作 ID：{status.pendingOperationId}</p>}</>}
    {!connected && <p role="status" className="text-sm text-muted-foreground">请连接 Tauri 桌面程序后读取状态。</p>}
    {error && <Alert variant="destructive"><AlertTitle>令牌状态或操作失败</AlertTitle><AlertDescription className="break-words">{error}</AlertDescription></Alert>}
    {isSaving && <p role="status" className="text-sm">正在核实并保存凭据状态，请等待操作结果。</p>}
    <div className="flex flex-wrap gap-3"><Button variant="outline" className="min-h-11" disabled={unavailable} onClick={() => void load()}><RefreshCw className="size-4" aria-hidden="true" />重新查询</Button>{status?.pendingOperationId ? <Button className="min-h-11" disabled={unavailable} onClick={(event) => { triggerRef.current = event.currentTarget; if (status.pendingOperationId) setConfirmation({ kind: "recover", operationID: status.pendingOperationId }); }}>恢复原操作…</Button> : <Button className="min-h-11" disabled={unavailable || !status} onClick={(event) => { if (status) { triggerRef.current = event.currentTarget; setConfirmation({ kind: "prepare", status }); } }}>{status?.revision != null ? "更换令牌…" : "准备令牌…"}</Button>}</div>
    <DialogPrimitiveRoot open={Boolean(confirmation)} onOpenChange={(open) => { if (!open) setConfirmation(undefined); }}><DialogContent showCloseButton={false} onCloseAutoFocus={(event) => { event.preventDefault(); triggerRef.current?.focus(); }}><DialogHeader><DialogTitle>{confirmation?.kind === "recover" ? "恢复原令牌操作" : confirmation?.kind === "prepare" && confirmation.status.revision != null ? "更换入口令牌" : "准备入口令牌"}</DialogTitle><DialogDescription>{confirmation?.kind === "recover" ? "按原操作的引用和密钥链状态继续提交或清理，不会重新生成令牌。" : "令牌仅写入系统密钥链。工具正在使用路由或有配置待完成时，后端会停止更换；本操作不会修改工具原生文件。"}</DialogDescription></DialogHeader><DialogFooter><Button variant="outline" className="min-h-11" onClick={() => setConfirmation(undefined)}>取消</Button><Button className="min-h-11" disabled={busy} onClick={() => void execute()}>确认{confirmation?.kind === "recover" ? "恢复" : "准备"}</Button></DialogFooter></DialogContent></DialogPrimitiveRoot>
  </CardContent></Card>;
}
