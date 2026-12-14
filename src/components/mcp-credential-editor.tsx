import { useEffect, useMemo, useRef, useState } from "react";
import { api, errorMessage } from "../api";
import type { CredentialKind, Mcp, McpCredentialEdit, McpCredentialStatus, McpCredentialUpdateRequest } from "../api";
import { Button } from "./ui/button";
import { Checkbox } from "./ui/checkbox";
import { Dialog } from "./ui/dialog";
import { Input } from "./ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

type CredentialIntent = "set" | "clear";
type DraftSlot = { slot: string; kind: CredentialKind; intent?: CredentialIntent; value: string };

export function McpCredentialEditor({ mcp, busy, onBusyChange, onDirty, onClose, onSaved }: {
  mcp: Mcp;
  busy: boolean;
  onBusyChange: (value: boolean) => void;
  onDirty: (value: boolean) => void;
  onClose: () => void;
  onSaved: (mcp: Mcp) => void;
}) {
  const [status, setStatus] = useState<McpCredentialStatus>();
  const [draftList, setDraftList] = useState<DraftSlot[]>(() => mcp.config.credentialSlotList.map((slot) => ({ slot: slot.slot, kind: slot.kind, value: "" })));
  const [isConfirmed, setIsConfirmed] = useState(false);
  const [pendingRequest, setPendingRequest] = useState<McpCredentialUpdateRequest>();
  const [notice, setNotice] = useState<{ kind: "info" | "error"; message: string }>();
  const inputRefMap = useRef<Record<string, HTMLInputElement | null>>({});
  const isDirty = draftList.some((slot) => Boolean(slot.intent) || slot.value.length > 0) || Boolean(pendingRequest);
  const savedSlotMap = useMemo(() => new Map((status?.slotList ?? []).map((slot) => [`${slot.kind}/${slot.slot}`, slot])), [status]);

  useEffect(() => { onDirty(isDirty); }, [isDirty, onDirty]);
  useEffect(() => {
    let active = true;
    void api.mcpCredentialStatus(mcp.mcpId).then((value) => { if (active) setStatus(value); }).catch((error: unknown) => { if (active) setNotice({ kind: "error", message: errorMessage(error) }); });
    return () => { active = false; };
  }, [mcp.mcpId]);

  const reload = async (recover: boolean) => {
    onBusyChange(true);
    try {
      const recovery = recover ? await api.mcpCredentialRecover() : undefined;
      setStatus(await api.mcpCredentialStatus(mcp.mcpId));
      setDraftList((items) => items.map((item) => ({ ...item, intent: undefined, value: "" })));
      setPendingRequest(undefined); setIsConfirmed(false);
      onSaved(await api.mcp(mcp.mcpId));
      setNotice({ kind: "info", message: recovery ? `已处理 ${recovery.completedCount} 个 MCP 凭据操作，仍有 ${recovery.pendingCount} 个待恢复。` : "已重新读取 MCP 凭据状态。" });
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
        const changeList: McpCredentialEdit[] = [];
        for (const draft of draftList) {
          const key = `${draft.kind}/${draft.slot}`;
          if (draft.intent === "clear") {
            if (savedSlotMap.has(key)) changeList.push({ intent: "clear", kind: draft.kind, slot: draft.slot });
            continue;
          }
          if (draft.intent !== "set") continue;
          const byteArray = new TextEncoder().encode(inputRefMap.current[key]?.value ?? draft.value);
          if (byteArray.length === 0 || byteArray.length > 16 * 1024) throw new Error(`槽位 ${draft.slot} 的凭据必填且最多 16 KiB。`);
          try {
            const inputHandle = await api.mcpCredentialPrepare({ mcpId: mcp.mcpId, expectedRevision: status.revision, kind: draft.kind, slot: draft.slot });
            handleList.push(inputHandle);
            await api.credentialUpload(inputHandle, byteArray);
            changeList.push({ intent: "set", kind: draft.kind, slot: draft.slot, inputHandle });
          } finally { byteArray.fill(0); if (inputRefMap.current[key]) inputRefMap.current[key]!.value = ""; }
        }
        if (!changeList.length) throw new Error("请选择需要设置或清除的 MCP 凭据槽位。");
        request = { operationId: crypto.randomUUID(), mcpId: mcp.mcpId, expectedRevision: status.revision, changeList, confirm: true };
        setPendingRequest(request);
      }
      const saved = await api.mcpCredentialUpdate(request);
      setStatus(await api.mcpCredentialStatus(mcp.mcpId));
      onSaved(await api.mcp(mcp.mcpId));
      setPendingRequest(undefined); setIsConfirmed(false); setDraftList((items) => items.map((item) => ({ ...item, intent: undefined, value: "" })));
      setNotice({ kind: "info", message: saved.cleanupRequired ? "MCP 新凭据已生效；旧凭据待清理，请点击恢复。" : "MCP 凭据已保存到系统密钥链。" });
    } catch (error) { setNotice({ kind: "error", message: errorMessage(error) }); }
    finally {
      for (const handle of handleList) { try { await api.credentialCancel(handle); } catch { /* 句柄仍受后端有效期限制。 */ } }
      onBusyChange(false);
    }
  };

  return <Dialog title={`${mcp.name} · MCP 凭据`} onClose={onClose}>
    <p className="text-xs leading-6 text-muted-foreground">凭据只保存于系统密钥链，数据库仅保存引用。MCP 原生文件同步仍受工具契约门禁保护。</p>
    <div className="my-4 rounded-md border p-3 text-sm">
      {!status ? "正在读取凭据状态…" : <><p>revision {status.revision} · {status.pending ? "有待恢复操作" : "无待恢复操作"}</p>{status.slotList.length === 0 ? <p className="mt-2 text-muted-foreground">尚未保存凭据</p> : status.slotList.map((slot) => <p key={`${slot.kind}/${slot.slot}`} className="mt-2">{slot.slot} · {slot.kind}：{slot.readable ? "已保存且可读取" : "引用存在，条目缺失"}</p>)}</>}
    </div>
    <form onSubmit={(event) => { event.preventDefault(); void save(); }}>
      <fieldset disabled={busy || !status || status.pending || Boolean(pendingRequest)} className="space-y-3">
        {draftList.length ? draftList.map((draft, index) => { const key = `${draft.kind}/${draft.slot}`; const intentID = `mcp-credential-intent-${index}`; const valueID = `mcp-credential-value-${index}`; const kindID = `mcp-credential-kind-${index}`; return <div key={key} className="rounded-md border p-3"><div className="flex items-center justify-between gap-3"><div><p className="text-sm font-medium" id={`mcp-credential-slot-${index}`}>{draft.slot}</p><p id={kindID} className="mt-1 text-xs text-muted-foreground">{draft.kind}</p></div><label htmlFor={intentID} className="sr-only">{draft.slot} 操作</label><Select value={draft.intent ?? "none"} onValueChange={(value) => { setDraftList((items) => items.map((item, itemIndex) => itemIndex === index ? { ...item, intent: value === "set" || value === "clear" ? value : undefined } : item)); setIsConfirmed(false); }}><SelectTrigger id={intentID} className="min-h-11" aria-labelledby={`mcp-credential-slot-${index}`}><SelectValue /></SelectTrigger><SelectContent><SelectItem value="none">不变</SelectItem><SelectItem value="set">设置 / 替换</SelectItem><SelectItem value="clear">清除</SelectItem></SelectContent></Select></div>{draft.intent === "set" && <><label htmlFor={valueID} className="sr-only">{draft.slot} 凭据</label><Input id={valueID} ref={(element) => { inputRefMap.current[key] = element; }} type="password" autoComplete="off" className="mt-3" placeholder="仅本次写入，不会回显" aria-describedby={kindID} onChange={() => setIsConfirmed(false)} /></>}</div>; }) : <p className="py-6 text-center text-sm text-muted-foreground">请先在 MCP 编辑页声明凭据槽位。</p>}
      </fieldset>
      <label htmlFor="mcp-credential-confirm" className="mt-4 flex min-h-11 items-center gap-2 text-sm"><Checkbox id="mcp-credential-confirm" disabled={busy || Boolean(pendingRequest) || !draftList.length} checked={isConfirmed} onCheckedChange={(isChecked) => setIsConfirmed(isChecked === true)} />确认按所选槽位更新 MCP 凭据</label>
      {pendingRequest && <p className="mt-3 break-all text-xs text-muted-foreground">操作 ID：{pendingRequest.operationId}。可重试该操作或恢复待完成状态。</p>}
      {notice && <Alert role={notice.kind === "error" ? "alert" : "status"} variant={notice.kind === "error" ? "destructive" : "default"} className="mt-3"><AlertTitle>{notice.kind === "error" ? "MCP 凭据操作失败" : "MCP 凭据操作反馈"}</AlertTitle><AlertDescription className="break-words">{notice.message}</AlertDescription></Alert>}
      <div className="mt-5 flex flex-wrap justify-end gap-2"><Button type="button" variant="outline" disabled={busy || isDirty && !pendingRequest} onClick={() => void reload(true)}>恢复待完成操作</Button><Button type="button" variant="outline" disabled={busy || isDirty && !pendingRequest} onClick={() => void reload(false)}>重新读取</Button><Button type="button" variant="outline" disabled={busy} onClick={onClose}>关闭</Button><Button type="submit" disabled={busy || !isConfirmed || !status || status.pending && !pendingRequest}>{pendingRequest ? "重试本次操作" : "确认保存"}</Button></div>
    </form>
  </Dialog>;
}
