import { useEffect, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { ArrowLeft, FileSearch } from "lucide-react";
import { api, errorMessage } from "../api";
import type { OperationStatusResponse, PromptNativePreview, PromptSyncSelection } from "../api";
import { PromptTargetPicker, promptTargetList } from "./prompt-target-picker";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogPrimitiveRoot, DialogTitle } from "./ui/dialog";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

type Props = { connected: boolean; busy: boolean; onBusyChange: (value: boolean) => void; onDirty: (value: boolean) => void; onBack: () => void; onImported: () => void; onRecovery: (operationID: string, toolID: PromptSyncSelection["toolId"]) => void };
const uuidPattern = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
const hashPattern = /^[a-f0-9]{64}$/;
const terminalList = ["committed", "completed", "failed", "cancelled", "rolled_back", "not_published"];
const phaseLabelMap: Record<string, string> = { preparing: "准备加密恢复点", publishing: "原子发布文件", files_published: "核实文件并提交资源", completed: "操作已结束", recovery_required: "需要确认恢复", rolling_back: "正在恢复原文件" };

function checkStatus(status: OperationStatusResponse, operationID: string, pathID: string) {
  const terminal = ["committed", "rolled_back", "not_published"].includes(status.status);
  if (status.operationId !== operationID || status.operationKind !== "prompt_sync" || status.ownerKind !== "tool" || status.ownerId !== null || !Array.isArray(status.files) || (terminal ? status.files.length !== 0 : status.files.length !== 1 || status.files[0].pathId !== pathID)) throw new Error("初始导入状态归属不符，请保留原操作 ID 核实。");
  if (status.status === "committed" && status.result !== "committed") throw new Error("初始导入的持久状态与结果不一致，请保留原操作 ID 核实。");
  return status;
}

export function PromptNativeImportPage({ connected, busy, onBusyChange, onDirty, onBack, onImported, onRecovery }: Props) {
  const [searchParams, setSearchParams] = useSearchParams();
  const target = promptTargetList.find((item) => item.selection.toolId === (searchParams.get("toolId") ?? "claude_code")) ?? promptTargetList[0];
  const selection: PromptSyncSelection = target.selection;
  const supportedTarget = !searchParams.has("toolId") || searchParams.get("toolId") === selection.toolId;
  const operationID = searchParams.get("operationId");
  const [preview, setPreview] = useState<PromptNativePreview>();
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
  const statusGenerationRef = useRef(0);
  const importedRef = useRef<string | null>(null);
  operationRef.current = operationID;
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const headingRef = useRef<HTMLHeadingElement>(null);
  const unavailable = !connected || busy || working;
  const validID = supportedTarget && (!operationID || uuidPattern.test(operationID));
  const unresolved = Boolean(operationID && !missingRecord && (!status || !terminalList.includes(status.status)));
  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  useEffect(() => { onDirty(Boolean(preview)); return () => onDirty(false); }, [preview, onDirty]);
  useEffect(() => { if (preview) headingRef.current?.focus(); }, [preview]);
  useEffect(() => {
    if (status?.status === "committed" && status.result === "committed" && importedRef.current !== status.operationId) {
      importedRef.current = status.operationId;
      onImported();
    }
  }, [status, onImported]);

  const refreshStatus = async (id: string) => {
    const generation = ++statusGenerationRef.current;
    const current = checkStatus(await api.promptOperationStatus(id, selection, "native_import"), id, target.pathID);
    if (mountedRef.current && operationRef.current === id && generation === statusGenerationRef.current) { setStatus(current); setStatusNotice(""); setMissingRecord(false); }
    return current;
  };
  useEffect(() => {
    if (!connected || !operationID || !validID) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      const generation = ++statusGenerationRef.current;
      try {
        const current = checkStatus(await api.promptOperationStatus(operationID, selection, "native_import"), operationID, target.pathID);
        if (!active || operationRef.current !== operationID || generation !== statusGenerationRef.current) return;
        setStatus(current); setStatusNotice(""); setMissingRecord(false);
        if (terminalList.includes(current.status) || current.status === "recovery_required") return;
      } catch (error: unknown) {
        if (!active || operationRef.current !== operationID || generation !== statusGenerationRef.current) return;
        const missing = typeof error === "object" && error !== null && "code" in error && error.code === "not_found";
        if (!activeRef.current) {
          setMissingRecord(missing);
          setStatusNotice(missing ? "尚无持久收据，不能认定导入成功。可重新发现当前文件后预览。" : `无法核实原导入状态：${errorMessage(error)}`);
          return;
        }
      }
      if (active) timer = setTimeout(() => void poll(), 750);
    };
    timer = setTimeout(() => void poll(), working ? 150 : 0);
    return () => { active = false; clearTimeout(timer); };
  }, [connected, operationID, validID, working]);
  useEffect(() => { setStatus(undefined); setMissingRecord(false); setStatusNotice(""); setPreview(undefined); }, [operationID]);
  const showNotice = (message: string, isError = false) => { setNotice(message); setNoticeIsError(isError); };
  const start = () => { if (unavailable || activeRef.current) return false; activeRef.current = true; setWorking(true); onBusyChange(true); showNotice(""); return true; };
  const finish = () => { activeRef.current = false; if (mountedRef.current) { setWorking(false); onBusyChange(false); } };
  const discover = async () => {
    if (!validID || unresolved || !start()) return;
    setPreview(undefined);
    try {
      const current = await api.promptNativePreview(selection);
      if (current.selection.toolId !== selection.toolId || current.selection.targetPath !== selection.targetPath || !hashPattern.test(current.sourceHash) || !hashPattern.test(current.configHash) || current.observedVersion !== target.version || (current.cliRevision !== null && (!Number.isSafeInteger(current.cliRevision) || current.cliRevision < 1)) || typeof current.content !== "string" || !current.content.trim() || new TextEncoder().encode(current.content).length > 1024 * 1024 || !Number.isInteger(current.existingPromptCount) || current.existingPromptCount < 0 || current.existingPromptCount >= 200) throw new Error("初始导入预览的目标、摘要或正文无效，请重新发现。");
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
      const receipt = await api.promptNativeImport({ operationId: id, selection: reviewed.selection, expectedSourceHash: reviewed.sourceHash, expectedConfigHash: reviewed.configHash, expectedCliRevision: reviewed.cliRevision, confirm: true });
      if (receipt.operationId !== id || receipt.status !== "committed") throw new Error("初始导入回执未确认提交，请按原操作 ID 核实。");
      const persisted = await refreshStatus(id);
      if (persisted.status !== "committed" || persisted.result !== "committed") throw new Error("初始导入回执与持久状态不一致。");
      if (mountedRef.current) showNotice("已导入并接管用户指令。可返回 Prompt 编辑正文或按工具禁用。");
    } catch (error) {
      if (mountedRef.current) showNotice(`未确认导入成功：${errorMessage(error)}`, true);
      try { await refreshStatus(id); } catch { if (mountedRef.current) setStatusNotice("请保留原操作 ID，刷新核实；存在待恢复发布时可进入配置恢复。"); }
    } finally { finish(); }
  };
  const reload = async () => {
    if (!operationID || !start()) return;
    try { await refreshStatus(operationID); }
    catch (error) { if (mountedRef.current) setStatusNotice(errorMessage(error)); }
    finally { finish(); }
  };

  return <div className="space-y-5">
    <div className="flex flex-wrap items-start justify-between gap-3"><div><h2 className="text-2xl font-semibold">原生 Prompt 导入</h2><p className="mt-1 text-sm text-muted-foreground">发现工具文件，核对正文后导入并接管。</p></div><Button variant="outline" className="min-h-11" disabled={unavailable} onClick={onBack}><ArrowLeft size={16} />返回 Prompt</Button></div>
    <ol aria-label="导入步骤" className="flex flex-wrap gap-3 text-sm text-muted-foreground"><li>1. 发现并预览</li><li>2. 确认导入与接管</li><li>3. 核实提交状态</li></ol>
    <PromptTargetPicker toolID={selection.toolId} disabled={unavailable} onChange={(toolID) => setSearchParams(new URLSearchParams({ toolId: toolID }))} />
    {!connected && <p role="status" className="text-sm text-muted-foreground">请在桌面应用中连接本地服务后发现文件。</p>}
    {!validID && <Alert variant="destructive"><AlertTitle>操作地址无效</AlertTitle><AlertDescription>请从 Prompt 列表重新进入。</AlertDescription></Alert>}
    {notice && <Alert role={noticeIsError ? "alert" : "status"} aria-live="polite" variant={noticeIsError ? "destructive" : "default"}><AlertTitle>{noticeIsError ? "原生 Prompt 导入未确认" : "原生 Prompt 导入反馈"}</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}
    <Card><CardHeader><CardTitle className="flex items-center gap-2"><FileSearch size={18} />{target.label} · {selection.targetPath}</CardTitle><CardDescription>Windows · {target.version} · 显式 {target.directory} 中既有的用户指令文件。</CardDescription></CardHeader><CardContent className="space-y-4"><p className="text-sm leading-6 text-muted-foreground">先读取原始正文。确认后整份原文会迁入一个受管段落，并与已启用的本地 Prompt 一起发布；此后可编辑、同步或禁用，禁用会从工具文件移除此段正文。写入前保存原始文件的加密恢复点。</p><Button className="min-h-11" disabled={unavailable || unresolved || !validID || Boolean(preview)} onClick={() => void discover()}>{working ? "处理中…" : "发现并预览文件"}</Button></CardContent></Card>
    {preview && <Card><CardHeader><div className="flex flex-wrap items-center justify-between gap-2"><h3 ref={headingRef} tabIndex={-1} className="font-semibold outline-none focus-visible:ring-2 focus-visible:ring-ring">原始文件正文</h3><Badge variant="outline">将新增 1 个资源</Badge></div><CardDescription>目标已有 {preview.existingPromptCount} 个本地 Prompt；本次原文只迁入一次。</CardDescription></CardHeader><CardContent className="space-y-4"><pre className="max-h-96 overflow-auto whitespace-pre-wrap break-words rounded bg-muted p-4 font-mono text-xs leading-6">{preview.content}</pre><p className="text-sm text-muted-foreground">请确认整份原文适合由 Agent Dock 管理。取消预览不会修改数据库或文件。</p><div className="flex flex-wrap gap-2"><Button className="min-h-11" disabled={unavailable} onClick={(event) => { triggerRef.current = event.currentTarget; setConfirming(true); }}>导入并接管</Button><Button variant="outline" className="min-h-11" disabled={unavailable} onClick={() => setPreview(undefined)}>取消预览</Button></div></CardContent></Card>}
    {operationID && validID && <Card><CardHeader><CardTitle>导入操作</CardTitle><CardDescription className="break-all font-mono text-xs">{operationID}</CardDescription></CardHeader><CardContent className="space-y-3"><p role="status" className="text-sm">{working ? `${status ? phaseLabelMap[status.phase ?? ""] ?? "正在核实发布状态" : "正在登记导入操作"}，原子阶段请等待完成。` : status?.status === "committed" ? "持久状态：已提交" : status?.status === "rolled_back" ? "持久状态：已回滚，未导入新资源" : status?.status === "not_published" ? "持久状态：未发布，未导入新资源" : status ? `持久状态：${status.status}` : "正在核实持久记录"}</p>{statusNotice && <Alert variant="destructive"><AlertTitle>导入状态暂不可读</AlertTitle><AlertDescription className="break-words">{statusNotice}</AlertDescription></Alert>}<div className="flex flex-wrap gap-2"><Button variant="outline" className="min-h-11" disabled={unavailable} onClick={() => void reload()}>刷新导入状态</Button>{status?.status === "recovery_required" && <Button variant="outline" className="min-h-11" disabled={unavailable} onClick={() => onRecovery(operationID, selection.toolId)}>查看导入恢复</Button>}</div></CardContent></Card>}
    <DialogPrimitiveRoot open={confirming} onOpenChange={(open) => { if (!working) setConfirming(open); }}><DialogContent onCloseAutoFocus={(event) => { event.preventDefault(); triggerRef.current?.focus(); }}><DialogHeader><DialogTitle>导入并接管整份用户指令？</DialogTitle><DialogDescription>原文件正文将转为一个受管资源并启用，后续禁用会将它从工具文件移除。发布前保存加密原始恢复点，正文不会再作为区外原文重复加载。文件或本机来源发生变化时会停止。</DialogDescription></DialogHeader><DialogFooter><Button variant="outline" className="min-h-11" disabled={working} onClick={() => setConfirming(false)}>取消</Button><Button className="min-h-11" disabled={unavailable} onClick={() => void execute()}>确认导入与接管</Button></DialogFooter></DialogContent></DialogPrimitiveRoot>
  </div>;
}
