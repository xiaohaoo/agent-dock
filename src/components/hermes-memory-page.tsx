import { useCallback, useEffect, useRef, useState } from "react";
import { RefreshCw, Save, X } from "lucide-react";
import { api, errorMessage, type HermesMemoryKind, type HermesMemoryView } from "../api";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogPrimitiveRoot, DialogTitle } from "./ui/dialog";
import { Textarea } from "./ui/textarea";

type MemoryReadState = { status: "idle" | "loading" } | { status: "loaded"; view: HermesMemoryView } | { status: "failed"; message: string };
type WriteRequest = Parameters<typeof api.hermesMemoryWrite>[0];
type WriteIntent = { request: WriteRequest; contentHash: string };
type Props = { connected: boolean; busy: boolean; onBusyChange: (value: boolean) => void; onDirty: (value: boolean) => void; onBack: () => void; onLeave: (action: () => void) => void; onOpenRecovery: () => void };
const hashPattern = /^[0-9a-f]{64}$/;
const fileName = (kind: HermesMemoryKind) => kind === "memory" ? "MEMORY.md" : "USER.md";
const digest = async (content: string) => Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(content))), byte => byte.toString(16).padStart(2, "0")).join("");

async function validateView(view: HermesMemoryView) {
  if (!view || typeof view.writeSupported !== "boolean" || typeof view.writeBlockReason !== "string" || !Array.isArray(view.fileList) || view.fileList.length !== 2 || new Set(view.fileList.map(file => file.kind)).size !== 2) throw new Error("Hermes 记忆响应无效，请重新读取。");
  for (const file of view.fileList) {
    if (!["memory", "user"].includes(file.kind) || file.pathId !== "hermes/" + fileName(file.kind) || typeof file.exists !== "boolean" || typeof file.readOnly !== "boolean" || !view.writeSupported && !file.readOnly || file.exists && (typeof file.content !== "string" || typeof file.contentHash !== "string" || !hashPattern.test(file.contentHash) || new TextEncoder().encode(file.content).length > 2 * 1024 * 1024 || await digest(file.content) !== file.contentHash) || !file.exists && (file.content != null || file.contentHash != null)) throw new Error("Hermes 文件身份或正文摘要无效，请重新读取。");
  }
  return view;
}

export function HermesMemoryPage({ connected, busy, onBusyChange, onDirty, onBack, onLeave, onOpenRecovery }: Props) {
  const [readState, setReadState] = useState<MemoryReadState>({ status: "idle" });
  const [editingKind, setEditingKind] = useState<HermesMemoryKind>();
  const [draftContent, setDraftContent] = useState("");
  const [initialContent, setInitialContent] = useState("");
  const [confirmation, setConfirmation] = useState<WriteIntent>();
  const [submitted, setSubmitted] = useState<WriteIntent>();
  const [isUnresolved, setIsUnresolved] = useState(false);
  const [saveError, setSaveError] = useState("");
  const [notice, setNotice] = useState("");
  const requestIDRef = useRef(0);
  const activeRequestIDRef = useRef<number | undefined>(undefined);
  const mutationRef = useRef(false);
  const mountedRef = useRef(true);
  const busyRef = useRef(busy);
  busyRef.current = busy;

  const readMemory = useCallback(async () => {
    if (!connected || activeRequestIDRef.current !== undefined || mutationRef.current) return;
    const requestID = ++requestIDRef.current;
    activeRequestIDRef.current = requestID;
    setReadState({ status: "loading" });
    try {
      const view = await validateView(await api.hermesMemory());
      if (activeRequestIDRef.current === requestID && mountedRef.current) setReadState({ status: "loaded", view });
    } catch (error) {
      if (activeRequestIDRef.current === requestID && mountedRef.current) setReadState({ status: "failed", message: errorMessage(error) });
    } finally { if (activeRequestIDRef.current === requestID) activeRequestIDRef.current = undefined; }
  }, [connected]);

  useEffect(() => {
    mountedRef.current = true;
    if (connected) void readMemory();
    else setReadState({ status: "idle" });
    return () => { mountedRef.current = false; activeRequestIDRef.current = undefined; };
  }, [connected, readMemory]);
  useEffect(() => { onDirty(Boolean(editingKind && (draftContent !== initialContent || submitted))); return () => onDirty(false); }, [draftContent, editingKind, initialContent, submitted, onDirty]);

  const closeEditor = () => {
    setEditingKind(undefined); setDraftContent(""); setInitialContent(""); setConfirmation(undefined); setSubmitted(undefined); setIsUnresolved(false); setSaveError(""); onDirty(false);
  };
  const openEditor = (kind: HermesMemoryKind) => {
    if (busyRef.current || mutationRef.current || readState.status !== "loaded") return;
    const file = readState.view.fileList.find(item => item.kind === kind);
    if (!file || file.readOnly || !readState.view.writeSupported) return;
    closeEditor(); setEditingKind(kind); setDraftContent(file.content ?? ""); setInitialContent(file.content ?? ""); setNotice("");
  };
  const askSave = async () => {
    if (!connected || busyRef.current || mutationRef.current || isUnresolved || !editingKind || readState.status !== "loaded") return;
    const file = readState.view.fileList.find(item => item.kind === editingKind);
    if (!file || file.readOnly || !readState.view.writeSupported) return;
    if (new TextEncoder().encode(draftContent).length > 2 * 1024 * 1024 || /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f]/.test(draftContent)) { setSaveError("正文超过 2 MiB 或含不允许的控制字符。"); return; }
    mutationRef.current = true; onBusyChange(true);
    try {
      const intent = submitted?.request.content === draftContent ? submitted : { request: { operationId: crypto.randomUUID(), kind: editingKind, expectedHash: file.contentHash ?? null, content: draftContent, confirm: true }, contentHash: await digest(draftContent) };
      if (mountedRef.current) { setConfirmation(intent); setSaveError(""); }
    } catch (error) { if (mountedRef.current) setSaveError("无法准备保存确认：" + errorMessage(error)); }
    finally { mutationRef.current = false; if (mountedRef.current) onBusyChange(false); }
  };
  const checkStatus = async (intent: WriteIntent, failureMessage = "") => {
    try {
      const view = await api.hermesMemoryStatus(intent.request.operationId);
      if (!mountedRef.current) return false;
      const operation = view?.operation;
      if (!operation || operation.operationId !== intent.request.operationId || operation.operationKind !== "config_publish" || operation.ownerKind !== "tool" || operation.ownerId != null || view.kind !== intent.request.kind || view.pathId !== "hermes/" + fileName(intent.request.kind) || view.expectedHash !== intent.request.expectedHash || view.contentHash !== intent.contentHash) throw new Error("Hermes 原操作身份或目标摘要不一致，请在工具配置页核对恢复记录。");
      if (operation.status === "committed" && operation.result === "committed") { closeEditor(); setNotice("保存成功，原操作已持久提交；正在重新检查文件。"); return true; }
      if (!["accepted", "running", "recovery_required", "rolled_back", "not_published"].includes(operation.status)) throw new Error("Hermes 原操作状态无效，请核对恢复记录。");
      setIsUnresolved(true); setSaveError(operation.status === "recovery_required" ? "原操作需要恢复。请先在工具配置页核对并恢复，保留当前操作 ID。" : operation.status === "rolled_back" || operation.status === "not_published" ? "原操作已回滚或未发布。请重新读取最新文件，再开始新的编辑。" : "原操作尚未提交，请稍后核对；不会自动重新发布。");
    } catch (error) {
      if (!mountedRef.current) return false;
      if (error && typeof error === "object" && "code" in error && error.code === "not_found") { setIsUnresolved(false); setSaveError((failureMessage ? failureMessage + "。" : "") + "当前数据库未登记原操作。可修改草稿，或再次明确确认同一请求；文件仍会按原哈希检查。"); }
      else { setIsUnresolved(true); setSaveError("原操作暂不可核实：" + errorMessage(error) + "。请保留操作 ID，勿重复发布。"); }
    }
    return false;
  };
  const saveMemory = async () => {
    if (!confirmation || !connected || busyRef.current || mutationRef.current) return;
    const intent = confirmation;
    setConfirmation(undefined); setSubmitted(intent); setIsUnresolved(true); setSaveError(""); setNotice("");
    mutationRef.current = true; onBusyChange(true);
    let saved = false;
    let failureMessage = "";
    try {
      try {
        const result = await api.hermesMemoryWrite(intent.request);
        if (!mountedRef.current) return;
        if (result.operationId !== intent.request.operationId || result.kind !== intent.request.kind || result.pathId !== "hermes/" + fileName(intent.request.kind) || result.contentHash !== intent.contentHash || !["published", "unchanged", "committed"].includes(result.status)) throw new Error("Hermes 保存响应与原请求不一致。");
        if (result.status === "unchanged" && intent.request.expectedHash === intent.contentHash) { closeEditor(); setNotice("正文未变化，无需发布。"); saved = true; }
      } catch (error) { failureMessage = "保存返回失败或结果未知：" + errorMessage(error); if (mountedRef.current) setSaveError(failureMessage); }
      if (!saved && mountedRef.current) saved = await checkStatus(intent, failureMessage);
    } finally { mutationRef.current = false; if (mountedRef.current) onBusyChange(false); }
    if (saved && mountedRef.current) await readMemory();
  };
  const reconcile = async () => {
    if (!submitted || !connected || busyRef.current || mutationRef.current) return;
    mutationRef.current = true; onBusyChange(true);
    let saved = false;
    try { saved = await checkStatus(submitted); }
    finally { mutationRef.current = false; if (mountedRef.current) onBusyChange(false); }
    if (saved && mountedRef.current) await readMemory();
  };
  const loading = readState.status === "loading";
  const isLocked = busy || mutationRef.current;

  return <div className="max-w-6xl space-y-5">
    <div className="flex flex-wrap items-start justify-between gap-3"><div><h2 className="text-2xl font-semibold">Hermes 记忆文件</h2><p className="mt-1 text-sm leading-6 text-muted-foreground">管理当前 profile 的长期记忆和用户偏好，保存前核对原文件哈希。</p></div><div className="flex flex-wrap gap-2"><Button variant="outline" disabled={isLocked} onClick={() => onLeave(onBack)}>返回 Prompt</Button><Button variant="outline" disabled={!connected || loading || isLocked} onClick={() => onLeave(() => { closeEditor(); void readMemory(); })}><RefreshCw size={16} aria-hidden="true" />重新读取</Button></div></div>
    {notice && <Alert role="status"><AlertTitle>保存反馈</AlertTitle><AlertDescription>{notice}</AlertDescription></Alert>}
    {saveError && <Alert variant="destructive" className="text-[color-mix(in_oklab,var(--destructive),var(--foreground)_25%)]"><AlertTitle>保存尚未完成</AlertTitle><AlertDescription className="break-words text-foreground">{saveError}</AlertDescription></Alert>}
    {submitted && <Card size="sm"><CardContent className="space-y-3"><p className="break-all font-mono text-xs text-muted-foreground">操作 ID：{submitted.request.operationId}</p><div className="flex flex-wrap gap-2"><Button variant="outline" disabled={!connected || isLocked} onClick={() => void reconcile()}>核对原操作</Button><Button variant="outline" disabled={isLocked} onClick={() => onLeave(onOpenRecovery)}>前往工具配置恢复</Button></div></CardContent></Card>}
    {!connected ? <p role="status" className="text-sm text-muted-foreground">连接本地数据库后读取记忆文件。</p> : readState.status === "loading" ? <p role="status" className="text-sm text-muted-foreground">正在读取并检查两种记忆文件…</p> : readState.status === "failed" ? <Card size="sm" role="alert"><CardHeader><CardTitle role="heading" aria-level={3}>读取失败</CardTitle><CardDescription className="wrap-anywhere">{readState.message}</CardDescription></CardHeader><CardContent><p className="text-sm text-muted-foreground">请处理文件访问或凭据检查问题，再重新读取。</p></CardContent></Card> : readState.status === "loaded" ? <>
      <Card size="sm"><CardHeader><div className="flex flex-wrap items-center justify-between gap-3"><CardTitle role="heading" aria-level={3}>当前 profile</CardTitle><Badge variant={readState.view.writeSupported ? "secondary" : "outline"}>{readState.view.writeSupported ? "可编辑" : "只读"}</Badge></div><CardDescription>仅管理当前 HERMES_HOME 下 memories 目录中的两个文件；未设置时读取默认 .hermes/memories。</CardDescription></CardHeader><CardContent><p role="note" className="text-sm text-muted-foreground">{readState.view.writeSupported ? "CLI 已核实为支持版本；保存前检查凭据、原文件与加密恢复点。" : readState.view.writeBlockReason}</p></CardContent></Card>
      <div className="grid min-w-0 gap-4 xl:grid-cols-2">{readState.view.fileList.map(file => <Card key={file.kind} size="sm" className="min-w-0" aria-labelledby={"hermes-" + file.kind + "-heading"}>
        <CardHeader><div className="flex flex-wrap items-center justify-between gap-3"><CardTitle role="heading" aria-level={3} id={"hermes-" + file.kind + "-heading"}>{fileName(file.kind)}</CardTitle><Badge variant="outline">{file.exists ? "已发现" : "不存在"}</Badge></div><CardDescription>{file.kind === "memory" ? "长期记忆" : "用户偏好"}</CardDescription></CardHeader>
        <CardContent className="space-y-3">{editingKind === file.kind ? <><Textarea aria-label={fileName(file.kind) + " 编辑器"} value={draftContent} disabled={isLocked || isUnresolved} onChange={event => { setDraftContent(event.target.value); setSubmitted(undefined); setSaveError(""); }} className="min-h-[24rem] font-mono text-sm leading-6" /><p className="text-xs text-muted-foreground">{file.exists ? "保存将替换当前文件全文。" : "保存将创建该文件；不存在的 profile 目录不会自动创建。"}</p><div className="flex flex-wrap gap-2"><Button disabled={!connected || isLocked || isUnresolved} onClick={() => void askSave()}><Save size={16} aria-hidden="true" />保存</Button><Button variant="outline" disabled={isLocked} onClick={() => onLeave(closeEditor)}><X size={16} aria-hidden="true" />取消编辑</Button></div></> : file.exists ? <><pre tabIndex={0} aria-label={fileName(file.kind) + " 正文"} className="max-h-[32rem] overflow-y-auto whitespace-pre-wrap wrap-anywhere rounded-md bg-muted/40 p-4 font-mono text-sm leading-6">{file.content || "（空文件）"}</pre><p className="text-xs text-muted-foreground">原始文件 SHA-256：<span className="break-all font-mono">{file.contentHash}</span></p></> : <p className="text-sm text-muted-foreground">当前 profile 没有该文件。</p>}
        {editingKind !== file.kind && <Button variant="outline" disabled={!readState.view.writeSupported || file.readOnly || isLocked} onClick={() => onLeave(() => openEditor(file.kind))}>{file.exists ? "编辑" : "新建并编辑"}</Button>}{file.readOnly && <p className="text-xs text-muted-foreground">{file.readOnlyReason ?? "当前文件只读"}</p>}</CardContent>
      </Card>)}</div><p role="status" className="text-xs text-muted-foreground">已读取当前 profile 的两种记忆文件。重新读取会检查最新正文及受管凭据。</p>
    </> : null}
    <DialogPrimitiveRoot open={Boolean(confirmation)} onOpenChange={open => { if (!open && !isLocked) setConfirmation(undefined); }}><DialogContent showCloseButton={false} className="max-h-[85vh] overflow-y-auto sm:max-w-lg"><DialogHeader><DialogTitle>确认保存 Hermes 记忆</DialogTitle><DialogDescription>将替换所选文件全文。已有文件先建立加密恢复点，发布阶段不可强行中断；其他文件保持原样。</DialogDescription></DialogHeader><p className="text-sm">文件：{confirmation && fileName(confirmation.request.kind)}</p><p className="break-all text-xs text-muted-foreground">路径标识：{confirmation && "hermes/" + fileName(confirmation.request.kind)}</p><p className="break-all font-mono text-xs text-muted-foreground">原 SHA-256：{confirmation?.request.expectedHash ?? "文件不存在"}</p><p className="break-all font-mono text-xs text-muted-foreground">操作 ID：{confirmation?.request.operationId}</p><DialogFooter><Button variant="outline" autoFocus disabled={isLocked} onClick={() => setConfirmation(undefined)}>返回</Button><Button disabled={!connected || isLocked} onClick={() => void saveMemory()}>确认保存</Button></DialogFooter></DialogContent></DialogPrimitiveRoot>
  </div>;
}
