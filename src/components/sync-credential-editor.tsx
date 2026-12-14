import { useEffect, useRef, useState } from "react";
import { api, errorMessage } from "../api";
import type { CredentialEdit, CredentialKind, SyncCredentialStatusView, SyncCredentialUpdateRequest, SyncTargetView } from "../api";
import { Button } from "./ui/button";
import { Checkbox } from "./ui/checkbox";
import { DialogPrimitiveRoot, DialogContent, DialogHeader, DialogTitle, DialogDescription } from "./ui/dialog";
import { Input } from "./ui/input";
import { Label } from "./ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

export function SyncCredentialEditor({ target, busy, onBusyChange, onDirty, onClose, onSaved }: {
  target: SyncTargetView; busy: boolean; onBusyChange: (value: boolean) => void;
  onDirty: (value: boolean) => void; onClose: () => void; onSaved: (value: SyncTargetView[]) => void;
}) {
  const [status, setStatus] = useState<SyncCredentialStatusView>();
  const [intentMap, setIntentMap] = useState<Record<string, "set" | "clear">>({});
  const [pendingRequest, setPendingRequest] = useState<SyncCredentialUpdateRequest>();
  const [isConfirmed, setIsConfirmed] = useState(false);
  const [notice, setNotice] = useState("");
  const [noticeIsError, setNoticeIsError] = useState(false);
  const inputRefMap = useRef<Record<string, HTMLInputElement | null>>({});
  const isDirty = Object.keys(intentMap).length > 0 || Boolean(pendingRequest);
  const showNotice = (message: string, isError = false) => { setNotice(message); setNoticeIsError(isError); };
  const slotList: Array<{ slot: string; label: string; kind: CredentialKind }> = target.config.kind === "s3"
    ? [{ slot: "secret_access_key", label: "Secret access key", kind: "api_key" }, { slot: "session_token", label: "Session token（可选）", kind: "oauth_access_token" }]
    : target.config.auth === "basic" ? [{ slot: "password", label: "密码", kind: "api_key" }] : target.config.auth === "bearer" ? [{ slot: "token", label: "Bearer Token", kind: "oauth_access_token" }] : [];
  useEffect(() => { onDirty(isDirty); }, [isDirty, onDirty]);
  useEffect(() => {
    let active = true;
    void api.syncCredentialStatus(target.targetId).then((value) => { if (active) setStatus(value); }).catch((error: unknown) => { if (active) showNotice(errorMessage(error), true); });
    return () => { active = false; };
  }, [target.targetId]);

  const reload = async (recover: boolean) => {
    onBusyChange(true);
    try {
      const recovery = recover ? await api.syncCredentialRecover() : undefined;
      setStatus(await api.syncCredentialStatus(target.targetId));
      onSaved(await api.syncTargets());
      setIntentMap({}); setPendingRequest(undefined); setIsConfirmed(false);
      showNotice(recovery ? `已恢复 ${recovery.completedCount} 个操作，${recovery.pendingCount} 个仍待处理。` : "已重新读取凭据状态。");
    } catch (error) { showNotice(errorMessage(error), true); }
    finally { onBusyChange(false); }
  };

  const save = async () => {
    if (!status || !isConfirmed) return;
    onBusyChange(true);
    const handleList: string[] = [];
    try {
      let request = pendingRequest;
      if (!request) {
        const changeList: CredentialEdit[] = [];
        for (const slot of slotList) {
          const intent = intentMap[slot.slot];
          if (intent === "clear") { changeList.push({ intent, kind: slot.kind, slot: slot.slot }); continue; }
          if (intent !== "set") continue;
          const byteArray = new TextEncoder().encode(inputRefMap.current[slot.slot]?.value ?? "");
          try {
            if (!byteArray.length || byteArray.length > 16 * 1024) throw new Error(`${slot.label} 必填，最多 16 KiB。`);
            const inputHandle = await api.syncCredentialPrepare({ targetId: target.targetId, expectedRevision: status.revision, slot: slot.slot });
            handleList.push(inputHandle);
            await api.credentialUpload(inputHandle, byteArray);
            changeList.push({ intent, kind: slot.kind, slot: slot.slot, inputHandle });
          } finally { byteArray.fill(0); const input = inputRefMap.current[slot.slot]; if (input) input.value = ""; }
        }
        if (!changeList.length) throw new Error("请至少选择一个凭据槽位。");
        request = { operationId: crypto.randomUUID(), targetId: target.targetId, expectedRevision: status.revision, changeList, confirm: true };
        setPendingRequest(request);
      }
      const saved = await api.syncCredentialUpdate(request);
      setIntentMap({}); setPendingRequest(undefined); setIsConfirmed(false);
      setStatus(undefined);
      setStatus(await api.syncCredentialStatus(target.targetId));
      onSaved(await api.syncTargets());
      showNotice(saved.cleanupRequired ? "新凭据已生效，旧凭据待清理，请执行恢复。" : "同步凭据已保存到系统密钥链。");
    } catch (error) { showNotice(errorMessage(error), true); }
    finally {
      // 不保留秘密正文；失败后只保留操作 ID 与句柄以查询／恢复结果。
      for (const input of Object.values(inputRefMap.current)) { if (input) input.value = ""; }
      for (const handle of handleList) { try { await api.credentialCancel(handle); } catch { /* 后端句柄仍有两分钟过期上限。 */ } }
      onBusyChange(false);
    }
  };

  const disabled = busy || !status || status.pending || Boolean(pendingRequest);
  return <DialogPrimitiveRoot open onOpenChange={(open) => { if (!open && !busy) onClose(); }}><DialogContent className="max-h-[90vh] overflow-y-auto" showCloseButton={!busy}><DialogHeader><DialogTitle>{target.name} · 同步凭据</DialogTitle><DialogDescription>凭据仅写入本机系统密钥链，不会导出或上传。</DialogDescription></DialogHeader>
    <div role="status" className="rounded-lg border p-3 text-sm leading-6">{!status ? "尚未读取凭据状态" : <><p>版本 {status.revision} · {status.pending ? "有待恢复操作" : "无待恢复操作"}</p>{status.slotList.length === 0 ? <p className="text-muted-foreground">尚未保存凭据</p> : status.slotList.map((slot) => <p key={slot.slot}>{slot.slot}：{slot.readable ? "已保存且可读取" : "引用存在，密钥链条目缺失"}</p>)}</>}</div>
    <form className="space-y-4" onSubmit={(event) => { event.preventDefault(); void save(); }}><fieldset disabled={disabled} className="space-y-3">{slotList.length === 0 ? <p className="text-sm text-muted-foreground">此目标使用无需认证模式。</p> : slotList.map((slot) => <div className="space-y-3 rounded-lg border p-3" key={slot.slot}><div className="flex flex-wrap items-center justify-between gap-3"><Label htmlFor={`sync-intent-${slot.slot}`}>{slot.label}</Label><Select value={intentMap[slot.slot] ?? "none"} disabled={disabled} onValueChange={(value) => { setIntentMap((old) => { const next = { ...old }; if (value === "set" || value === "clear") next[slot.slot] = value; else delete next[slot.slot]; return next; }); setIsConfirmed(false); }}><SelectTrigger id={`sync-intent-${slot.slot}`} className="min-h-11 w-40"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="none">保持不变</SelectItem><SelectItem value="set">设置／替换</SelectItem><SelectItem value="clear">清空</SelectItem></SelectContent></Select></div>{intentMap[slot.slot] === "set" && <><Label htmlFor={`sync-secret-${slot.slot}`} className="sr-only">{slot.label} 内容</Label><Input id={`sync-secret-${slot.slot}`} ref={(element) => { inputRefMap.current[slot.slot] = element; }} type="password" autoComplete="off" placeholder="输入新凭据，不回显已有值" onChange={() => setIsConfirmed(false)} /></>}</div>)}</fieldset>
      <label htmlFor="sync-credential-confirm" className="flex min-h-11 items-center gap-2 text-sm"><Checkbox id="sync-credential-confirm" disabled={busy || !status || !isDirty || Boolean(pendingRequest)} checked={isConfirmed} onCheckedChange={(value) => setIsConfirmed(value === true)} />确认所选凭据变更（清空不可撤销）</label>
      {pendingRequest && <p className="break-all text-xs leading-6 text-muted-foreground">操作 ID：{pendingRequest.operationId}。可按原请求重试，或恢复待完成操作后重新输入。</p>}
      {notice && <Alert role={noticeIsError ? "alert" : "status"} aria-live="polite" variant={noticeIsError ? "destructive" : "default"}><AlertTitle>{noticeIsError ? "凭据操作失败" : "凭据操作反馈"}</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}
      <div className="flex flex-wrap justify-end gap-2"><Button type="button" variant="outline" disabled={busy} onClick={() => onLeaveReload(true)}>恢复／重新加载</Button><Button type="button" variant="outline" disabled={busy} onClick={onClose}>关闭</Button><Button type="submit" disabled={busy || !status || !isConfirmed || !isDirty || status.pending && !pendingRequest}>{pendingRequest ? "重试本次操作" : "确认保存"}</Button></div>
    </form>
  </DialogContent></DialogPrimitiveRoot>;

  function onLeaveReload(recover: boolean) {
    if (isDirty && !pendingRequest) { showNotice("请先将槽位操作改为保持不变，再重新加载。", true); return; }
    void reload(recover);
  }
}
