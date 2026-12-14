import { useEffect, useRef, useState } from "react";
import { api, errorMessage } from "../api";
import type { CredentialEdit, CredentialKind, CredentialProviderStatus, CredentialUpdateRequest, Provider } from "../api";
import { Button } from "./ui/button";
import { Checkbox } from "./ui/checkbox";
import { Dialog } from "./ui/dialog";
import { Input } from "./ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

export function CredentialEditor({ provider, busy, onBusyChange, onDirty, onClose, onSaved }: {
  provider: Provider; busy: boolean; onBusyChange: (value: boolean) => void; onDirty: (value: boolean) => void; onClose: () => void; onSaved: (provider: Provider) => void;
}) {
  const [status, setStatus] = useState<CredentialProviderStatus>();
  const [group, setGroup] = useState<"api_key" | "oauth">(provider.authType === "oauth" ? "oauth" : "api_key");
  const [intent, setIntent] = useState<"set" | "clear">("set");
  const [isDirty, setIsDirty] = useState(false);
  const [isConfirmed, setIsConfirmed] = useState(false);
  const [notice, setNotice] = useState<{ kind: "info" | "error"; message: string }>();
  const [pendingRequest, setPendingRequest] = useState<CredentialUpdateRequest>();
  const keyRef = useRef<HTMLInputElement>(null);
  const accessRef = useRef<HTMLInputElement>(null);
  const refreshRef = useRef<HTMLInputElement>(null);

  useEffect(() => { onDirty(isDirty); }, [isDirty, onDirty]);
  useEffect(() => {
    let isActive = true;
    void api.credentialStatus(provider.providerId).then((value) => { if (isActive) setStatus(value); }).catch((error: unknown) => { if (isActive) setNotice({ kind: "error", message: errorMessage(error) }); });
    return () => { isActive = false; };
  }, [provider.providerId]);

  const clearInput = () => { for (const inputRef of [keyRef, accessRef, refreshRef]) { if (inputRef.current) inputRef.current.value = ""; } };
  const reload = async (recover: boolean) => {
    onBusyChange(true);
    try {
      const recovery = recover ? await api.credentialRecover() : undefined;
      const actual = await api.credentialStatus(provider.providerId);
      setStatus(actual);
      if (actual.pending) { setNotice({ kind: "error", message: "仍有待恢复操作，请解锁系统密钥链后再次恢复。" }); return; }
      clearInput(); setPendingRequest(undefined); setIsDirty(false); setIsConfirmed(false);
      onSaved(await api.getProvider(provider.providerId));
      setNotice({ kind: "info", message: recovery ? `已处理 ${recovery.completedCount} 个操作，仍有 ${recovery.pendingCount} 个待恢复；已重新读取当前凭据状态。` : "已重新读取凭据状态。" });
    } catch (error) { setNotice({ kind: "error", message: errorMessage(error) }); }
    finally { onBusyChange(false); }
  };
  const save = async () => {
    if (!status || !isConfirmed) return;
    onBusyChange(true);
    const handleList: string[] = [];
    try {
      let request = pendingRequest;
      if (!request) {
        const kindList: CredentialKind[] = group === "oauth" ? ["oauth_access_token", "oauth_refresh_token"] : ["api_key"];
        const inputList = group === "oauth" ? [accessRef.current, refreshRef.current] : [keyRef.current];
        const changeList: CredentialEdit[] = [];
        for (const [index, kind] of kindList.entries()) {
          if (intent === "clear") { changeList.push({ intent, kind, slot: "" }); continue; }
          const byteArray = new TextEncoder().encode(inputList[index]?.value ?? "");
          if (inputList[index]) inputList[index].value = "";
          try {
            if (byteArray.length === 0 || byteArray.length > 16 * 1024) throw new Error("凭据必填且最多 16 KiB，请重新输入。");
            const inputHandle = await api.credentialPrepare({ providerId: provider.providerId, expectedRevision: status.revision, kind, slot: "" });
            handleList.push(inputHandle);
            await api.credentialUpload(inputHandle, byteArray);
            changeList.push({ intent, kind, slot: "", inputHandle });
          } finally { byteArray.fill(0); }
        }
        request = { operationId: crypto.randomUUID(), providerId: provider.providerId, expectedRevision: status.revision, changeList, confirm: true };
        // 只保留不含秘密的请求，响应丢失时复用原 operationId 查询/重试。
        setPendingRequest(request);
      }
      const saved = await api.credentialUpdate(request);
      setNotice({ kind: "info", message: saved.cleanupRequired ? "新凭据已生效；旧凭据待清理，请点击恢复。" : "凭据已保存到系统密钥链。" });
      setStatus(await api.credentialStatus(provider.providerId));
      onSaved(await api.getProvider(provider.providerId));
      setPendingRequest(undefined); setIsDirty(false); setIsConfirmed(false); clearInput();
    } catch (error) { setNotice({ kind: "error", message: errorMessage(error) }); }
    finally {
      for (const handle of handleList) { try { await api.credentialCancel(handle); } catch { /* 句柄仍受后端有效期限制。 */ } }
      onBusyChange(false);
    }
  };

  return <Dialog title={`${provider.name} · 凭据`} onClose={onClose}>
    <p className="text-xs leading-6 text-muted-foreground">凭据保存在系统密钥链。OAuth 两个 Token 一起更新；路由资格和账号验证状态需单独核实。</p>
    <Card size="sm" className="my-4"><CardHeader><CardTitle>凭据状态</CardTitle><CardDescription>仅展示系统密钥链引用状态，不读取或回显凭据正文。</CardDescription></CardHeader><CardContent className="text-sm">
      {!status ? "正在读取凭据状态…" : <><p>revision {status.revision} · {status.pending ? "有待恢复操作" : "无待恢复操作"}</p>{status.slotList.length === 0 ? <p className="mt-2 text-muted-foreground">尚未保存凭据</p> : status.slotList.map((slot) => <p key={`${slot.kind}/${slot.slot}`} className="mt-2">{slot.kind}{slot.slot && ` / ${slot.slot}`}：{slot.readable ? "已保存且可读取" : "引用存在，条目缺失"}</p>)}</>}
    </CardContent></Card>
    <form onSubmit={(event) => { event.preventDefault(); void save(); }}>
      <fieldset disabled={busy || !status || status.pending || Boolean(pendingRequest)} className="space-y-4">
        <label htmlFor="provider-credential-group" className="block text-sm">凭据组<Select value={group} onValueChange={(value) => { clearInput(); setGroup(value === "oauth" ? "oauth" : "api_key"); setIsDirty(false); setIsConfirmed(false); }}><SelectTrigger id="provider-credential-group" className="mt-1 min-h-11 w-full"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="api_key">API Key</SelectItem><SelectItem value="oauth">OAuth Access / Refresh Token</SelectItem></SelectContent></Select></label>
        <label htmlFor="provider-credential-intent" className="block text-sm">操作<Select value={intent} onValueChange={(value) => { clearInput(); setIntent(value === "clear" ? "clear" : "set"); setIsDirty(true); setIsConfirmed(false); }}><SelectTrigger id="provider-credential-intent" className="mt-1 min-h-11 w-full"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="set">设置 / 替换</SelectItem><SelectItem value="clear">清除整组凭据</SelectItem></SelectContent></Select></label>
        {intent === "set" && (group === "api_key" ? <label htmlFor="provider-api-key" className="block text-sm">API Key<Input id="provider-api-key" ref={keyRef} type="password" autoComplete="off" className="mt-1" required onChange={() => setIsDirty(true)} /></label> : <>
          <label htmlFor="provider-access-token" className="block text-sm">Access Token<Input id="provider-access-token" ref={accessRef} type="password" autoComplete="off" className="mt-1" required onChange={() => setIsDirty(true)} /></label>
          <label htmlFor="provider-refresh-token" className="block text-sm">Refresh Token<Input id="provider-refresh-token" ref={refreshRef} type="password" autoComplete="off" className="mt-1" required onChange={() => setIsDirty(true)} /></label>
        </>)}
      </fieldset>
      <label htmlFor="provider-credential-confirm" className="mt-4 flex min-h-11 items-center gap-2 text-sm"><Checkbox id="provider-credential-confirm" disabled={busy || Boolean(pendingRequest)} checked={isConfirmed} onCheckedChange={(isChecked) => setIsConfirmed(isChecked === true)} />{intent === "clear" ? "确认清除所选组的凭据" : "确认替换所选组的凭据"}</label>
      {pendingRequest && <p className="mt-3 break-all text-xs text-muted-foreground">操作 ID：{pendingRequest.operationId}。重试复用此操作；恢复后可重新读取状态。</p>}
      {notice && <Alert role={notice.kind === "error" ? "alert" : "status"} variant={notice.kind === "error" ? "destructive" : "default"} className="mt-3"><AlertTitle>{notice.kind === "error" ? "凭据操作失败" : "凭据操作反馈"}</AlertTitle><AlertDescription className="break-words">{notice.message}</AlertDescription></Alert>}
      <div className="mt-5 flex flex-wrap justify-end gap-2">
        <Button type="button" variant="outline" disabled={busy || isDirty && !pendingRequest} onClick={() => void reload(true)}>恢复待完成操作</Button>
        <Button type="button" variant="outline" disabled={busy || isDirty && !pendingRequest} onClick={() => void reload(false)}>重新读取</Button>
        <Button type="button" variant="outline" disabled={busy} onClick={onClose}>关闭</Button>
        <Button type="submit" disabled={busy || !isConfirmed || !status || status.pending && !pendingRequest}>{pendingRequest ? "重试本次操作" : "确认保存"}</Button>
      </div>
    </form>
  </Dialog>;
}
