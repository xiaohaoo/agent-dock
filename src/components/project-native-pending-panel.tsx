import { useEffect, useRef, useState } from "react";
import { api, errorMessage } from "../api";
import type { ProjectNativePendingView } from "../api";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Button } from "./ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "./ui/card";

export function ProjectNativePendingPanel({ connected, busy, refreshVersion, onRecover }: { connected: boolean; busy: boolean; refreshVersion: number; onRecover: (pending: ProjectNativePendingView) => void }) {
  const [pendingList, setPendingList] = useState<ProjectNativePendingView[]>([]);
  const [failure, setFailure] = useState("");
  const [isLoading, setIsLoading] = useState(false);
  const requestIDRef = useRef(0);
  const refresh = async () => {
    const requestID = ++requestIDRef.current;
    setIsLoading(true);
    try {
      const list = await api.pendingProjectNative();
      if (requestID === requestIDRef.current) { setPendingList(list); setFailure(""); }
    } catch (error) { if (requestID === requestIDRef.current) setFailure(errorMessage(error)); }
    finally { if (requestID === requestIDRef.current) setIsLoading(false); }
  };
  useEffect(() => {
    if (connected) void refresh();
    return () => { requestIDRef.current += 1; };
  }, [connected, refreshVersion]);
  return <Card className="mb-5" aria-busy={isLoading}><CardHeader><div className="flex flex-wrap items-center justify-between gap-3"><CardTitle>原生配置待完成操作</CardTitle><Button variant="outline" className="min-h-11" disabled={!connected || busy || isLoading} onClick={() => void refresh()}>刷新原生状态</Button></div></CardHeader><CardContent>
    {failure && <Alert variant="destructive" className="mb-3"><AlertTitle className="text-foreground">原生待完成列表读取失败</AlertTitle><AlertDescription className="text-foreground">{failure} 已保留上次读取结果。</AlertDescription></Alert>}
    {!pendingList.length && !failure && <p className="text-sm text-muted-foreground">{!connected ? "连接桌面程序后读取原生操作状态。" : isLoading ? "正在查询原操作…" : "没有待完成的原生配置操作。"}</p>}
    <ul className="space-y-3">{pendingList.map((pending) => <li key={pending.operation.operationId} className="rounded-md border p-3"><p className="font-medium">{pending.projectName}</p><p className="mt-1 text-sm text-muted-foreground">{pending.operation.status === "recovery_required" ? "需要恢复" : "操作进行中"} · {pending.operation.files.length} 个文件{pending.operation.errorCode ? ` · ${pending.operation.errorCode}` : ""}</p><p className="mt-1 break-all font-mono text-xs text-muted-foreground">{pending.operation.operationId}</p><Button variant="outline" className="mt-3 min-h-11" disabled={busy} onClick={() => onRecover(pending)}>查看与恢复原操作</Button></li>)}</ul>
  </CardContent></Card>;
}
