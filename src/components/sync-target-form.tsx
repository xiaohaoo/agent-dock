import { useEffect, useState } from "react";
import { api, errorMessage } from "../api";
import type { SyncTargetConfig, SyncTargetView, SyncTargetWriteRequest } from "../api";
import { Button } from "./ui/button";
import { Checkbox } from "./ui/checkbox";
import { DialogPrimitiveRoot, DialogContent, DialogHeader, DialogTitle, DialogDescription } from "./ui/dialog";
import { Input } from "./ui/input";
import { Label } from "./ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

export function SyncTargetForm({ target, busy, onBusyChange, onDirty, onClose, onSaved }: {
  target?: SyncTargetView; busy: boolean; onBusyChange: (value: boolean) => void; onDirty: (value: boolean) => void; onClose: () => void; onSaved: (value: SyncTargetView) => void;
}) {
  const [targetID] = useState(() => target?.targetId ?? crypto.randomUUID());
  const [name, setName] = useState(target?.name ?? "");
  const [config, setConfig] = useState<SyncTargetConfig>(target?.config ?? { kind: "webdav", endpointUrl: "", auth: "basic", username: "" });
  const [pendingRequest, setPendingRequest] = useState<SyncTargetWriteRequest>();
  const [notice, setNotice] = useState("");
  const isDirty = name !== (target?.name ?? "") || JSON.stringify(config) !== JSON.stringify(target?.config ?? { kind: "webdav", endpointUrl: "", auth: "basic", username: "" }) || Boolean(pendingRequest);
  useEffect(() => { onDirty(isDirty); }, [isDirty, onDirty]);
  const save = async () => {
    onBusyChange(true);
    const request = pendingRequest ?? { operationId: crypto.randomUUID(), targetId: targetID, expectedRevision: target?.revision ?? 0, name, config, confirm: true };
    setPendingRequest(request);
    try { onSaved(await api.saveSyncTarget(request)); }
    catch (error) {
      setNotice(errorMessage(error));
      // 明确拒绝的参数仍可编辑；IPC 结果未知时保留原请求，避免重复提交。
      if (typeof error === "object" && error !== null && "code" in error && ["invalid_input", "conflict", "credential_conflict", "not_found"].includes(String(error.code))) setPendingRequest(undefined);
    }
    finally { onBusyChange(false); }
  };
  return <DialogPrimitiveRoot open onOpenChange={(open) => { if (!open && !busy) onClose(); }}><DialogContent className="max-h-[90vh] overflow-y-auto" showCloseButton={!busy}><DialogHeader><DialogTitle>{target ? "编辑同步目标" : "新增同步目标"}</DialogTitle><DialogDescription>仅保存连接配置；认证凭据在保存后单独设置。</DialogDescription></DialogHeader>
    <form className="space-y-4" onSubmit={(event) => { event.preventDefault(); void save(); }}><fieldset disabled={busy || Boolean(pendingRequest)} className="space-y-4">
      <div className="space-y-2"><Label htmlFor="sync-name">名称</Label><Input id="sync-name" required maxLength={128} value={name} onChange={(event) => setName(event.target.value)} /></div>
      <div className="space-y-2"><Label htmlFor="sync-kind">存储类型</Label><Select value={config.kind} disabled={busy || Boolean(pendingRequest)} onValueChange={(value) => { if (value === config.kind) return; if (value === "webdav") setConfig({ kind: "webdav", endpointUrl: "", auth: "basic", username: "" }); else if (value === "s3") setConfig({ kind: "s3", endpointUrl: "", region: "us-east-1", bucket: "", prefix: "agent-dock/", accessKeyId: "", forcePathStyle: true }); }}><SelectTrigger id="sync-kind" className="min-h-11"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="webdav">WebDAV</SelectItem><SelectItem value="s3">S3 兼容存储</SelectItem></SelectContent></Select></div>
      <div className="space-y-2"><Label htmlFor="sync-endpoint">HTTPS 端点</Label><Input id="sync-endpoint" type="url" required maxLength={2048} placeholder={config.kind === "webdav" ? "https://dav.example.com/agent-dock/" : "https://s3.example.com/"} value={config.endpointUrl} onChange={(event) => setConfig({ ...config, endpointUrl: event.target.value })} aria-describedby="sync-endpoint-help" /><p id="sync-endpoint-help" className="text-xs leading-6 text-muted-foreground">{config.kind === "webdav" ? "填写以 / 结尾的目录地址。" : "填写服务根地址，桶和前缀单独填写。"} 地址中不能含账号、密码或查询参数。</p></div>
      {config.kind === "webdav" ? <><div className="space-y-2"><Label htmlFor="sync-auth">认证方式</Label><Select value={config.auth} disabled={busy || Boolean(pendingRequest)} onValueChange={(value) => { if (value === "none" || value === "basic" || value === "bearer") setConfig({ ...config, auth: value, username: value === "basic" ? config.username : "" }); }}><SelectTrigger id="sync-auth" className="min-h-11"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="basic">Basic 用户名与密码</SelectItem><SelectItem value="bearer">Bearer Token</SelectItem><SelectItem value="none">无需认证</SelectItem></SelectContent></Select></div>{config.auth === "basic" && <div className="space-y-2"><Label htmlFor="sync-username">用户名</Label><Input id="sync-username" autoComplete="off" required maxLength={256} value={config.username} onChange={(event) => setConfig({ ...config, username: event.target.value })} /></div>}</> : <>
        <div className="grid gap-4 sm:grid-cols-2"><div className="space-y-2"><Label htmlFor="sync-region">区域</Label><Input id="sync-region" required maxLength={64} value={config.region} onChange={(event) => setConfig({ ...config, region: event.target.value })} /></div><div className="space-y-2"><Label htmlFor="sync-bucket">存储桶</Label><Input id="sync-bucket" required minLength={3} maxLength={63} value={config.bucket} onChange={(event) => setConfig({ ...config, bucket: event.target.value })} /></div></div>
        <div className="space-y-2"><Label htmlFor="sync-prefix">对象前缀</Label><Input id="sync-prefix" maxLength={512} value={config.prefix} onChange={(event) => setConfig({ ...config, prefix: event.target.value })} /></div><div className="space-y-2"><Label htmlFor="sync-access-id">Access key ID（账号标识）</Label><Input id="sync-access-id" required maxLength={256} autoComplete="off" value={config.accessKeyId} onChange={(event) => setConfig({ ...config, accessKeyId: event.target.value })} /></div><label className="flex min-h-11 items-center gap-2 text-sm" htmlFor="sync-path-style"><Checkbox id="sync-path-style" disabled={busy || Boolean(pendingRequest)} checked={config.forcePathStyle} onCheckedChange={(value) => setConfig({ ...config, forcePathStyle: value === true })} />使用路径风格寻址</label>
      </>}
      {Boolean(target?.configuredSlotList.length) && <p className="rounded-lg border p-3 text-sm leading-6 text-muted-foreground">此目标已有凭据。修改端点、认证方式或账号前，请先在凭据页清空对应槽位。</p>}
    </fieldset>{pendingRequest && <p className="break-all text-xs leading-6 text-muted-foreground">操作 ID：{pendingRequest.operationId}。可按原参数重试；如需修改，请重新打开编辑器。</p>}{notice && <Alert variant="destructive"><AlertTitle>同步目标保存失败</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}
    <div className="flex flex-wrap justify-end gap-2"><Button type="button" variant="outline" disabled={busy} onClick={onClose}>关闭</Button><Button type="submit" disabled={busy || !isDirty}>{pendingRequest ? "重试保存" : "保存目标"}</Button></div></form>
  </DialogContent></DialogPrimitiveRoot>;
}
