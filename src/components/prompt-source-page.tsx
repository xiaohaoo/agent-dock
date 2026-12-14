import { useEffect, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { ArrowLeft, FileSearch } from "lucide-react";
import { api, errorMessage } from "../api";
import type { OperationStatusResponse, PromptSourcePreview, PromptSyncSelection } from "../api";
import { PromptTargetPicker, promptTargetList } from "./prompt-target-picker";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogPrimitiveRoot, DialogTitle } from "./ui/dialog";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

type Props = { connected: boolean; busy: boolean; onBusyChange: (value: boolean) => void; onDirty: (value: boolean) => void; onBack: () => void; onSync: (toolID: PromptSyncSelection["toolId"]) => void };
const uuidPattern = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
const hashPattern = /^[a-f0-9]{64}$/;
const terminalList = ["committed", "completed", "failed", "rolled_back", "not_published", "cancelled"];

function checkStatus(status: OperationStatusResponse, operationID: string) {
  if (status.operationId !== operationID || status.operationKind !== "prompt_sync" || status.ownerKind !== "tool" || status.ownerId !== null) throw new Error("重新导入状态归属不符，请按原操作 ID 核实。");
  return status;
}

export function PromptSourcePage({ connected, busy, onBusyChange, onDirty, onBack, onSync }: Props) {
  const [searchParams, setSearchParams] = useSearchParams();
  const target = promptTargetList.find((item) => item.selection.toolId === (searchParams.get("toolId") ?? "claude_code")) ?? promptTargetList[0];
  const selection: PromptSyncSelection = target.selection;
  const supportedTarget = !searchParams.has("toolId") || searchParams.get("toolId") === selection.toolId;
  const operationID = searchParams.get("operationId");
  const [preview, setPreview] = useState<PromptSourcePreview>();
  const [working, setWorking] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [notice, setNotice] = useState("");
  const [noticeIsError, setNoticeIsError] = useState(false);
  const [statusNotice, setStatusNotice] = useState("");
  const [status, setStatus] = useState<OperationStatusResponse>();
  const [missingRecord, setMissingRecord] = useState(false);
  const activeRef = useRef(false);
  const mountedRef = useRef(true);
  const operationRef = useRef(operationID);
  operationRef.current = operationID;
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const headingRef = useRef<HTMLHeadingElement>(null);
  const unavailable = !connected || busy || working;
  const validID = supportedTarget && (!operationID || uuidPattern.test(operationID));
  const unresolved = Boolean(operationID && !missingRecord && (!status || !terminalList.includes(status.status)));
  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  useEffect(() => { onDirty(Boolean(preview)); return () => onDirty(false); }, [preview, onDirty]);
  useEffect(() => { if (preview) headingRef.current?.focus(); }, [preview]);

  const refreshStatus = async (id: string) => {
    const current = checkStatus(await api.promptOperationStatus(id, selection, "source_reimport"), id);
    if (mountedRef.current && operationRef.current === id) { setStatus(current); setStatusNotice(""); setMissingRecord(false); }
    return current;
  };
  useEffect(() => {
    setStatus(undefined); setMissingRecord(false);
    if (!connected || !operationID || !validID || working) return;
    let active = true;
    void api.promptOperationStatus(operationID, selection, "source_reimport").then((value) => {
      const current = checkStatus(value, operationID);
      if (active) { setStatus(current); setStatusNotice(""); }
    }).catch((error: unknown) => {
      if (!active) return;
      const missing = typeof error === "object" && error !== null && "code" in error && error.code === "not_found";
      setMissingRecord(missing); setStatusNotice(missing ? "没有持久收据，不能认定导入成功。可重新审查当前来源，提交前会再次核对版本。" : "状态暂不可用，请保留原操作 ID，刷新后核实。");
    });
    return () => { active = false; };
  }, [connected, operationID, validID, working]);
  const showNotice = (message: string, isError = false) => { setNotice(message); setNoticeIsError(isError); };
  const start = () => { if (unavailable || activeRef.current) return false; activeRef.current = true; setWorking(true); onBusyChange(true); showNotice(""); return true; };
  const finish = () => { activeRef.current = false; if (mountedRef.current) { setWorking(false); onBusyChange(false); } };
  const review = async () => {
    if (!validID || unresolved || !start()) return;
    setPreview(undefined);
    try {
      const current = await api.promptSourcePreview(selection);
      if (current.selection.toolId !== selection.toolId || current.selection.targetPath !== selection.targetPath || !hashPattern.test(current.sourceHash) || !hashPattern.test(current.configHash) || current.observedVersion !== target.version || (current.cliRevision !== null && (!Number.isSafeInteger(current.cliRevision) || current.cliRevision < 1)) || !Array.isArray(current.itemList) || !current.itemList.length || current.itemList.length > 200) throw new Error("来源预览归属或摘要无效，请重新加载。");
      const idSet = new Set<string>();
      for (const item of current.itemList) {
        if (!uuidPattern.test(item.promptId) || idSet.has(item.promptId) || typeof item.name !== "string" || typeof item.localContent !== "string" || typeof item.sourceContent !== "string" || !item.sourceContent.length || typeof item.contentChanged !== "boolean" || typeof item.orderChanged !== "boolean" || item.contentChanged !== (item.localContent !== item.sourceContent)) throw new Error("来源预览段落不一致，请重新加载。");
        idSet.add(item.promptId);
      }
      if (mountedRef.current) setPreview(current);
    } catch (error) { if (mountedRef.current) showNotice(errorMessage(error), true); }
    finally { finish(); }
  };
  const execute = async () => {
    if (!preview || unresolved || !start()) return;
    const reviewed = preview, id = crypto.randomUUID();
    operationRef.current = id; setStatus(undefined); setMissingRecord(false); setPreview(undefined); setConfirming(false); setStatusNotice("");
    const query = new URLSearchParams(searchParams); query.set("operationId", id);
    setSearchParams(query, { replace: true, state: { navigationIntent: "record-operation" } });
    try {
      const receipt = await api.promptSourceReimport({ operationId: id, selection: reviewed.selection, expectedSourceHash: reviewed.sourceHash, expectedConfigHash: reviewed.configHash, expectedCliRevision: reviewed.cliRevision, confirm: true });
      if (receipt.operationId !== id || receipt.status !== "committed" || receipt.importedCount !== reviewed.itemList.length) throw new Error("重新导入回执不一致，请按原操作 ID 核实。");
      const persisted = await refreshStatus(id);
      if (persisted.status !== receipt.status) throw new Error("重新导入回执与持久状态不一致。");
      if (mountedRef.current) showNotice(`已重新导入 ${receipt.importedCount} 个段落。工具文件保持原样，可继续编辑或预览同步。`);
    } catch (error) {
      if (mountedRef.current) showNotice(`未确认导入成功：${errorMessage(error)}`, true);
      try { await refreshStatus(id); } catch { if (mountedRef.current) setStatusNotice("请保留原操作 ID，刷新核实当前状态。"); }
    } finally { finish(); }
  };
  const reload = async () => {
    if (!operationID || !start()) return;
    try { await refreshStatus(operationID); }
    catch (error) { if (mountedRef.current) setStatusNotice(errorMessage(error)); }
    finally { finish(); }
  };

  return <div className="space-y-5">
    <div className="flex flex-wrap items-start justify-between gap-3"><div><h2 className="text-2xl font-semibold">Prompt 来源审查</h2><p className="mt-1 text-sm text-muted-foreground">比较工具中的外部编辑，再确认重新导入。</p></div><Button variant="outline" className="min-h-11" disabled={unavailable} onClick={onBack}><ArrowLeft size={16} />返回 Prompt</Button></div>
    <PromptTargetPicker toolID={selection.toolId} disabled={unavailable} onChange={(toolID) => setSearchParams(new URLSearchParams({ toolId: toolID }))} />
    {!connected && <p role="status" className="text-sm text-muted-foreground">请在桌面应用中连接本地服务后读取来源。</p>}
    {!validID && <Alert variant="destructive"><AlertTitle>操作地址无效</AlertTitle><AlertDescription>请从 Prompt 列表重新进入。</AlertDescription></Alert>}
    {notice && <Alert role={noticeIsError ? "alert" : "status"} aria-live="polite" variant={noticeIsError ? "destructive" : "default"}><AlertTitle>{noticeIsError ? "来源导入未确认" : "来源导入反馈"}</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}
    <Card><CardHeader><CardTitle className="flex items-center gap-2"><FileSearch size={18} />{target.label} · {selection.targetPath}</CardTitle><CardDescription>Windows · {target.version} · 显式 {target.directory} 中已同步的用户指令文件。</CardDescription></CardHeader><CardContent className="space-y-4"><p className="text-sm leading-6 text-muted-foreground">只导入已有受管段落的正文和顺序，保留启停状态。确认会替换这些段落的本机编辑；区外用户正文保留在工具文件中。</p><div className="flex flex-wrap gap-2"><Button className="min-h-11" disabled={unavailable || unresolved || !validID || Boolean(preview)} onClick={() => void review()}>{working ? "处理中…" : "读取并比较来源"}</Button><Button variant="outline" className="min-h-11" disabled={unavailable} onClick={() => onSync(selection.toolId)}>前往工具同步</Button></div></CardContent></Card>
    {preview && <Card><CardHeader><h3 ref={headingRef} tabIndex={-1} className="font-semibold outline-none focus-visible:ring-2 focus-visible:ring-ring">重新导入预览</h3><CardDescription>{preview.itemList.length} 个已知段落 · 请核对将覆盖的本机正文</CardDescription></CardHeader><CardContent className="space-y-4">{preview.itemList.map((item) => <article key={item.promptId} className="space-y-3 rounded-lg border p-4"><div className="flex flex-wrap items-center justify-between gap-2"><h4 className="break-all text-sm font-semibold">{item.name}</h4><div className="flex flex-wrap gap-2"><Badge variant="outline">{item.contentChanged ? "正文变化" : "正文一致"}</Badge>{item.orderChanged && <Badge variant="secondary">顺序变化</Badge>}</div></div><div className="grid gap-3 lg:grid-cols-2"><div><p className="mb-2 text-xs text-muted-foreground">本机正文</p><pre className="max-h-72 overflow-auto whitespace-pre-wrap break-words rounded bg-muted p-3 font-mono text-xs leading-6">{item.localContent}</pre></div><div><p className="mb-2 text-xs text-muted-foreground">工具文件正文</p><pre className="max-h-72 overflow-auto whitespace-pre-wrap break-words rounded bg-muted p-3 font-mono text-xs leading-6">{item.sourceContent}</pre></div></div></article>)}<div className="flex flex-wrap gap-2"><Button className="min-h-11" disabled={unavailable} onClick={(event) => { triggerRef.current = event.currentTarget; setConfirming(true); }}>确认重新导入</Button><Button variant="outline" className="min-h-11" disabled={unavailable} onClick={() => setPreview(undefined)}>取消审查</Button></div></CardContent></Card>}
    {operationID && validID && <Card><CardHeader><CardTitle>重新导入操作</CardTitle><CardDescription className="break-all font-mono text-xs">{operationID}</CardDescription></CardHeader><CardContent className="space-y-3"><p role="status" className="text-sm">{working ? "正在核实来源并提交本机事务，请等待完成。" : status?.status === "committed" ? "持久状态：已提交" : status ? `持久状态：${status.status}` : "正在核实持久记录"}</p>{statusNotice && <Alert variant="destructive"><AlertTitle>导入状态暂不可读</AlertTitle><AlertDescription className="break-words">{statusNotice}</AlertDescription></Alert>}<Button variant="outline" className="min-h-11" disabled={unavailable} onClick={() => void reload()}>刷新导入状态</Button></CardContent></Card>}
    <DialogPrimitiveRoot open={confirming} onOpenChange={(open) => { if (!working) setConfirming(open); }}><DialogContent onCloseAutoFocus={(event) => { event.preventDefault(); triggerRef.current?.focus(); }}><DialogHeader><DialogTitle>用来源正文替换本机段落？</DialogTitle><DialogDescription>将重新核对文件、资源版本和归属，一次提交预览中的全部段落及顺序。本机尚未同步的编辑会被替换，请先核对差异。</DialogDescription></DialogHeader><DialogFooter><Button variant="outline" className="min-h-11" disabled={working} onClick={() => setConfirming(false)}>取消</Button><Button className="min-h-11" disabled={unavailable} onClick={() => void execute()}>确认导入</Button></DialogFooter></DialogContent></DialogPrimitiveRoot>
  </div>;
}
