import { useEffect, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { ArrowLeft, RefreshCw, ShieldCheck } from "lucide-react";
import { api, errorMessage } from "../api";
import type { OperationStatusResponse, Skill, SkillNativeSyncPreview, SkillNativeSyncRecovery, SkillNativeSyncSelection } from "../api";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogPrimitiveRoot, DialogTitle } from "./ui/dialog";
import { Progress } from "./ui/progress";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

type Props = { connected: boolean; busy: boolean; onBusyChange: (value: boolean) => void; onDirty: (value: boolean) => void; onBack: () => void };
const actionLabelMap = { add: "新增", update: "更新", remove: "移除", unchanged: "无需改写" };
const terminalList = ["committed", "rolled_back"];

export function SkillToolSyncPage({ connected, busy, onBusyChange, onDirty, onBack }: Props) {
  const [query, setQuery] = useSearchParams();
  const selectedID = query.get("skillId") ?? "";
  const toolID = query.get("toolId") ?? "claude_code";
  const targetPath = query.get("targetPath") ?? `skills/agent-dock-${selectedID}`;
  const [skillList, setSkillList] = useState<Skill[]>([]);
  const [nextCursor, setNextCursor] = useState<string | null>();
  const [preview, setPreview] = useState<SkillNativeSyncPreview>();
  const [pendingList, setPendingList] = useState<SkillNativeSyncRecovery[]>([]);
  const [task, setTask] = useState<SkillNativeSyncRecovery>();
  const [status, setStatus] = useState<OperationStatusResponse>();
  const [working, setWorking] = useState(false);
  const [notice, setNotice] = useState("");
  const [noticeIsError, setNoticeIsError] = useState(false);
  const [readReady, setReadReady] = useState(false);
  const [readRequest, setReadRequest] = useState(0);
  const [confirmation, setConfirmation] = useState<"publish" | "rollback">();
  const activeRef = useRef(false);
  const mountedRef = useRef(true);
  const generationRef = useRef(0);
  const headingRef = useRef<HTMLHeadingElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const selected = skillList.find((skill) => skill.skillId === selectedID);
  const binding = selected?.bindingList.find((entry) => entry.toolId === toolID && entry.targetPath === targetPath);
  const baseUnavailable = !connected || busy || working;
  const unavailable = baseUnavailable || !readReady;
  const unresolved = Boolean(task && (!status || !terminalList.includes(status.status)));
  const clearNotice = () => { setNotice(""); setNoticeIsError(false); };
  const showNotice = (message: string, isError = false) => { setNotice(message); setNoticeIsError(isError); };

  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  useEffect(() => { onDirty(Boolean(preview)); return () => onDirty(false); }, [preview, onDirty]);
  useEffect(() => { if (preview) headingRef.current?.focus(); }, [preview]);
  useEffect(() => {
    if (!connected) { setReadReady(false); return; }
    let active = true;
    const generation = ++generationRef.current;
    async function load() {
      setReadReady(false);
      try {
        const [pageResult, pendingResult, itemResult] = await Promise.all([
          api.skills().then((value) => ({ value }), (error: unknown) => ({ error })),
          api.skillNativeSyncPending().then((value) => ({ value }), (error: unknown) => ({ error })),
          selectedID ? api.skill(selectedID).then((value) => ({ value }), (error: unknown) => ({ error })) : Promise.resolve({ value: undefined as Skill | undefined }),
        ]);
        if (!active || generation !== generationRef.current) return;
        const errorList: string[] = [];
        const item = "value" in itemResult ? itemResult.value : undefined;
        const pending = "value" in pendingResult ? pendingResult.value : undefined;
        if ("value" in pageResult) setSkillList(item && !pageResult.value.items.some((entry) => entry.skillId === item.skillId) ? [item, ...pageResult.value.items] : pageResult.value.items.map((entry) => entry.skillId === item?.skillId ? item : entry));
        else errorList.push(`Skills 列表：${errorMessage(pageResult.error)}`);
        if ("value" in pageResult) setNextCursor(pageResult.value.nextCursor);
        if ("value" in pendingResult) setPendingList(pendingResult.value);
        else errorList.push(`待恢复操作：${errorMessage(pendingResult.error)}`);
        if ("error" in itemResult) { if (selectedID) errorList.push(`Skill 详情：${errorMessage(itemResult.error)}`); }
        else if (item && item.skillId !== selectedID) errorList.push("Skill 读取归属不符");
        if (errorList.length) { showNotice(`读取未完成：${errorList.join("；")}。已保留成功读取的数据，确认全部读取成功后才能预览、发布或恢复。`, true); return; }
        const operationID = query.get("operationId");
        const recovery = pending?.find((entry) => entry.operationId === operationID && entry.selection.skillId === selectedID && entry.selection.toolId === toolID && entry.selection.targetPath === targetPath);
        if (recovery) setTask(recovery);
        else if (operationID && (toolID === "claude_code" || toolID === "gemini_cli" || toolID === "codex")) {
          const record = await api.skillNativeSyncRecord(operationID, selectedID, toolID, targetPath);
          if (active && generation === generationRef.current) setTask(record);
        }
        setReadReady(true);
      } catch (error) { if (active && generation === generationRef.current) showNotice(errorMessage(error), true); }
    }
    void load();
    return () => { active = false; };
  }, [connected, selectedID, toolID, targetPath, readRequest]);

  async function readStatus(currentTask: SkillNativeSyncRecovery) {
    const current = await api.skillNativeSyncStatus(currentTask.operationId, currentTask.selection);
    if (current.operationId !== currentTask.operationId || current.operationKind !== "skill_sync" || current.ownerKind !== "skill" || current.ownerId !== currentTask.selection.skillId) throw new Error("同步状态归属不符，请保留原操作 ID");
    return current;
  }
  useEffect(() => {
    if (!task || !connected) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    async function poll() {
      try {
        const current = await readStatus(task!);
        if (!active) return;
        setStatus(current);
        if (terminalList.includes(current.status) || current.status === "recovery_required") return;
      } catch (error) { if (active) showNotice(`${errorMessage(error)}；请保留原操作 ID。`, true); }
      if (active) timer = setTimeout(() => void poll(), 1200);
    }
    void poll();
    return () => { active = false; clearTimeout(timer); };
  }, [task, connected]);

  async function run(action: () => Promise<void>, allowUnread = false) {
    if ((allowUnread ? baseUnavailable : unavailable) || activeRef.current) return;
    activeRef.current = true; setWorking(true); onBusyChange(true); clearNotice();
    try { await action(); } catch (error) { if (mountedRef.current) showNotice(errorMessage(error), true); }
    finally { activeRef.current = false; onBusyChange(false); if (mountedRef.current) setWorking(false); }
  }
  function selection(): SkillNativeSyncSelection {
    if (!selected || !binding) throw new Error("请先在 Skills 页面添加工具绑定");
    return { skillId: selected.skillId, toolId: binding.toolId, targetPath: binding.targetPath, expectedSkillRevision: selected.revision, expectedBindingRevision: binding.revision };
  }
  function choose(skillID: string) {
    if (preview || unresolved || unavailable) return;
    setTask(undefined); setStatus(undefined); clearNotice();
    setQuery({ skillId: skillID, toolId: toolID, targetPath: `skills/agent-dock-${skillID}` });
  }
  async function publish() {
    const approved = preview;
    if (!approved || !readReady) return;
    const currentTask: SkillNativeSyncRecovery = { operationId: crypto.randomUUID(), selection: approved.selection, rollback: false, confirm: true };
    setTask(currentTask); setStatus(undefined); setPreview(undefined);
    const next = new URLSearchParams(query); next.set("operationId", currentTask.operationId);
    setQuery(next, { replace: true, state: { navigationIntent: "record-operation" } });
    try {
      const receipt = await api.skillNativeSyncExecute({ operationId: currentTask.operationId, preview: approved, confirm: true });
      if (receipt.operationId !== currentTask.operationId) throw new Error("同步收据归属不符");
      setStatus(await readStatus(currentTask));
      const currentSkill = await api.skill(currentTask.selection.skillId);
      setSkillList((previous) => previous.map((entry) => entry.skillId === currentSkill.skillId ? currentSkill : entry));
      showNotice(receipt.status === "committed" ? "Skill 已同步到工具目录；新会话会重新发现。" : "操作尚未完成，请核对状态并恢复。", receipt.status !== "committed");
    } catch (error) {
      // 请求失败后只在后端明确确认未登记时解除等待，网络异常保留原 ID。
      try { await readStatus(currentTask); } catch (statusError) {
        if (typeof statusError === "object" && statusError !== null && "code" in statusError && statusError.code === "not_found") setTask(undefined);
      }
      throw error;
    } finally { setPendingList(await api.skillNativeSyncPending()); }
  }
  async function recover(rollback: boolean) {
    if (!task || !readReady) return;
    const request = { ...task, rollback, confirm: true };
    setTask(request);
    try {
      const receipt = await api.skillNativeSyncRecover(request);
      if (receipt.operationId !== request.operationId) throw new Error("恢复收据归属不符");
      setStatus(await readStatus(request)); showNotice(rollback ? "已恢复本次同步前的受管文件。" : "已完成原操作的文件发布。");
      const currentSkill = await api.skill(request.selection.skillId);
      setSkillList((previous) => previous.map((entry) => entry.skillId === currentSkill.skillId ? currentSkill : entry));
    } finally { setPendingList(await api.skillNativeSyncPending()); }
  }
  return <div className="space-y-5">
    <div className="flex flex-wrap items-start justify-between gap-3"><div><h2 className="text-2xl font-semibold">Skills 工具同步</h2><p className="mt-1 text-sm text-muted-foreground">审查文件变化，将已安装 Skill 发布到工具原生目录。</p></div><Button variant="outline" className="min-h-11" disabled={baseUnavailable} onClick={onBack}><ArrowLeft size={16} />返回 Skills</Button></div>
    <Card><CardHeader><CardTitle>选择同步目标</CardTitle><CardDescription>Windows · Claude Code 2.1.220 / Gemini CLI 0.64.0 / Codex 0.162.1 · 显式工具配置目录</CardDescription></CardHeader><CardContent className="space-y-4">
      <div className="grid gap-4 md:grid-cols-2"><div className="space-y-2"><label htmlFor="skill-sync-resource" className="text-sm font-medium">Skill</label><Select value={selectedID} disabled={unavailable || Boolean(preview) || unresolved} onValueChange={choose}><SelectTrigger id="skill-sync-resource" className="min-h-11 w-full"><SelectValue placeholder="选择已安装的 Skill" /></SelectTrigger><SelectContent>{skillList.map((skill) => <SelectItem key={skill.skillId} value={skill.skillId}>{skill.name}</SelectItem>)}</SelectContent></Select></div><div className="space-y-2"><label htmlFor="skill-sync-tool" className="text-sm font-medium">工具</label><Select value={toolID} disabled={unavailable || Boolean(preview) || unresolved} onValueChange={(value) => { if (preview || unresolved || unavailable) return; setTask(undefined); setStatus(undefined); clearNotice(); setQuery({ skillId: selectedID, toolId: value, targetPath: `skills/agent-dock-${selectedID}` }); }}><SelectTrigger id="skill-sync-tool" className="min-h-11 w-full"><SelectValue placeholder="此工具尚未开放同步" /></SelectTrigger><SelectContent><SelectItem value="claude_code">Claude Code</SelectItem><SelectItem value="gemini_cli">Gemini CLI</SelectItem><SelectItem value="codex">Codex</SelectItem></SelectContent></Select></div></div>
      {toolID === "gemini_cli" && <p className="text-sm text-muted-foreground">需要绝对 GEMINI_CLI_HOME 和既有 .gemini 目录。同步不修改原生权限或管理员策略；项目同名 Skill 可能覆盖用户目录。原生加载已在 Node 22 验证，Node 24 退出异常尚未解决。</p>}
      {toolID === "codex" && <p className="text-sm text-muted-foreground">需要绝对 CODEX_HOME 和既有配置根。使用此版本仍兼容的 skills 目录；可通过 $Skill名称加载正文。同步保留原生禁用与目录预算设置，共享目录或项目的同名资源需要先明确归属。</p>}
      {nextCursor && <Button variant="outline" className="min-h-11" disabled={unavailable || Boolean(preview) || unresolved} onClick={() => void run(async () => { const page = await api.skills(undefined, nextCursor); setSkillList((previous) => [...previous, ...page.items.filter((item) => !previous.some((entry) => entry.skillId === item.skillId))]); setNextCursor(page.nextCursor); })}>加载更多 Skills</Button>}
      {selected && <div className="rounded-lg border bg-muted/30 p-3 text-sm"><p className="break-all font-mono text-xs">{targetPath}</p><p className="mt-2 text-muted-foreground">{binding ? `绑定${binding.enabled ? "已启用" : "已禁用"} · 修订 ${binding.revision}` : "尚无对应绑定，请返回 Skills 添加；目标使用上方稳定目录。"}</p></div>}
      <div className="flex flex-wrap gap-2"><Button className="min-h-11" disabled={unavailable || !binding || Boolean(preview) || unresolved} onClick={() => void run(async () => { const request = selection(); const result = await api.skillNativeSyncPreview(request); if (JSON.stringify(result.selection) !== JSON.stringify(request)) throw new Error("审查结果归属不符"); setPreview(result); })}><ShieldCheck size={16} />审查文件差异</Button>{preview && <Button className="min-h-11" variant="outline" disabled={unavailable} onClick={() => setPreview(undefined)}>放弃审查</Button>}</div>
    </CardContent></Card>
    {notice && <Alert variant={noticeIsError ? "destructive" : "default"} role={noticeIsError ? "alert" : "status"}><AlertTitle>{noticeIsError ? "Skills 同步未完成" : "Skills 同步状态"}</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription>{noticeIsError && !readReady && <Button variant="outline" className="mt-3 min-h-11" disabled={baseUnavailable} onClick={() => setReadRequest((current) => current + 1)}>重试读取</Button>}</Alert>}
    {preview && <Card><CardHeader><CardTitle><span ref={headingRef} tabIndex={-1}>文件变更审查</span></CardTitle><CardDescription>{preview.enabled ? "发布启用后的 Skill 文件" : "移除已禁用绑定的受管文件"}；其他用户文件保留。</CardDescription></CardHeader><CardContent className="space-y-4"><p className="text-sm text-muted-foreground">已检测版本 {preview.observedVersion} · {preview.fileList.length} 个受管文件</p><div className="max-h-80 space-y-2 overflow-auto">{preview.fileList.map((file) => <div key={file.relativePath} className="flex items-start justify-between gap-3 rounded-lg border p-3"><span className="min-w-0 break-all font-mono text-xs">{file.relativePath}</span><Badge variant={file.action === "remove" ? "destructive" : "outline"} className="shrink-0">{actionLabelMap[file.action]}</Badge></div>)}{!preview.fileList.length && <p className="text-sm text-muted-foreground">没有需要发布的受管文件。</p>}</div><Button ref={triggerRef} className="min-h-11" disabled={unavailable} onClick={() => setConfirmation("publish")}>确认同步</Button></CardContent></Card>}
    {task && <Card><CardHeader><CardTitle>同步操作</CardTitle><CardDescription className="break-all">{task.operationId}</CardDescription></CardHeader><CardContent className="space-y-3"><p role="status" className="text-sm">{status?.status === "committed" ? "已提交" : status?.status === "rolled_back" ? "已回滚" : status?.status === "recovery_required" ? "需要恢复" : "正在核对操作状态"}</p><Progress aria-label="Skills 同步进度" value={status?.progressTotal ? status.progressCurrent / status.progressTotal * 100 : 0} /><div className="flex flex-wrap gap-2"><Button className="min-h-11" variant="outline" disabled={baseUnavailable} onClick={() => void run(async () => setStatus(await readStatus(task)), true)}><RefreshCw size={16} />刷新状态</Button>{status?.cancellable && <Button className="min-h-11" variant="outline" disabled={!connected} onClick={() => void api.cancelOperation(task.operationId).catch((error: unknown) => showNotice(errorMessage(error), true))}>取消准备</Button>}{status?.status === "recovery_required" && <><Button className="min-h-11" disabled={unavailable || task.rollback} onClick={() => void run(() => recover(false))}>继续原操作</Button><Button ref={triggerRef} className="min-h-11" variant="destructive" disabled={unavailable} onClick={() => setConfirmation("rollback")}>回滚本次同步</Button></>}</div></CardContent></Card>}
    {pendingList.length > 0 && <Card><CardHeader><CardTitle>待恢复操作</CardTitle></CardHeader><CardContent className="space-y-3">{pendingList.map((entry) => <div key={entry.operationId} className="flex flex-wrap items-center justify-between gap-3 rounded-lg border p-3"><div className="min-w-0 text-xs"><p className="break-all font-mono">{entry.selection.toolId} · {entry.selection.targetPath}</p><p className="mt-1 break-all text-muted-foreground">{entry.operationId}</p></div><Button className="min-h-11" variant="outline" disabled={unavailable || Boolean(preview)} onClick={() => { setPreview(undefined); setStatus(undefined); setTask(entry); setQuery({ skillId: entry.selection.skillId, toolId: entry.selection.toolId, targetPath: entry.selection.targetPath, operationId: entry.operationId }); }}>查看恢复</Button></div>)}</CardContent></Card>}
    <DialogPrimitiveRoot open={Boolean(confirmation)} onOpenChange={(open) => { if (!open && !working) setConfirmation(undefined); }}><DialogContent onCloseAutoFocus={(event) => { event.preventDefault(); triggerRef.current?.focus(); }}><DialogHeader><DialogTitle>{confirmation === "rollback" ? "恢复同步前的文件？" : "发布这些文件变更？"}</DialogTitle><DialogDescription>{confirmation === "rollback" ? "恢复受管文件的原始内容。已登记回滚意图后，仅能继续回滚。" : preview?.enabled ? "文件会写入所选工具的 Skills 目录，并保留加密恢复依据。" : "将删除该绑定此前发布的受管文件。其他文件保留。"}</DialogDescription></DialogHeader><DialogFooter><Button variant="outline" className="min-h-11" disabled={working} onClick={() => setConfirmation(undefined)}>取消</Button><Button variant={confirmation === "rollback" || !preview?.enabled ? "destructive" : "default"} className="min-h-11" disabled={unavailable} onClick={() => { const action = confirmation; setConfirmation(undefined); void run(() => action === "rollback" ? recover(true) : publish()); }}>确认{confirmation === "rollback" ? "回滚" : "同步"}</Button></DialogFooter></DialogContent></DialogPrimitiveRoot>
  </div>;
}
