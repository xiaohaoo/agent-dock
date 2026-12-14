import { useEffect, useRef, useState } from "react";
import { CircleAlert, RotateCcw } from "lucide-react";
import { api, errorMessage } from "../api";
import type { SkillCleanupRecovery, SkillRecovery, SkillRecoveryRequest, SkillUpdateRecovery } from "../api";
import { Button } from "./ui/button";
import { Badge } from "./ui/badge";
import { Card, CardContent, CardHeader, CardTitle } from "./ui/card";
import { Dialog } from "./ui/dialog";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

const stateLabelMap = { published: "已发布，待保存记录", staged: "暂存完整，可继续安装", partial: "暂存不完整", absent: "尚未发布", conflict: "检测到冲突", plan_missing: "缺少历史安装计划" };
const stateDescriptionMap = {
  published: "核对实体后补交原来源和版本记录。",
  staged: "可继续发布，或放弃并清理已核验的暂存文件。",
  partial: "文件未完整暂存；可放弃本次安装后重新选择来源。",
  absent: "没有已发布或暂存实体；可结束本次安装。",
  conflict: "内容、目录或记录已变化，请保留现场并处理冲突后重新核验。",
  plan_missing: "旧记录缺少可核验依据；有文件时保留现场，不猜测安装版本。",
};

export function SkillRecoveryPanel({ busy, onBusyChange, onRecovered, onOpenUpdate }: { onOpenUpdate: (operationID: string) => void; busy: boolean; onBusyChange: (busy: boolean) => void; onRecovered: () => void }) {
  const [recordList, setRecordList] = useState<SkillRecovery[]>([]);
  const [nextCursor, setNextCursor] = useState<string | null>();
  const [isLoading, setIsLoading] = useState(false);
  const [notice, setNotice] = useState("");
  const [noticeIsError, setNoticeIsError] = useState(false);
  const [confirmation, setConfirmation] = useState<{ record: SkillRecovery; request: SkillRecoveryRequest }>();
  const [pendingMap, setPendingMap] = useState<Record<string, SkillRecoveryRequest>>({});
  const [hasLoaded, setHasLoaded] = useState(false);
  const [updateRecoveryList, setUpdateRecoveryList] = useState<SkillUpdateRecovery[]>([]);
  const [cleanupRecoveryList, setCleanupRecoveryList] = useState<SkillCleanupRecovery[]>([]);
  const requestIDRef = useRef(0);
  const operationRequestIDMapRef = useRef<Record<string, number>>({});
  const clearNotice = () => { setNotice(""); setNoticeIsError(false); };
  const showNotice = (message: string, isError = false) => { setNotice(message); setNoticeIsError(isError); };
  const load = async (cursor?: string | null) => {
    const requestID = requestIDRef.current + 1;
    requestIDRef.current = requestID;
    setIsLoading(true); clearNotice();
    try {
      const page = await api.skillRecoveries(cursor);
      if (requestID !== requestIDRef.current) return;
      if (!cursor) {
        const [updateList, cleanupList] = await Promise.all([api.skillUpdateRecoveries(), api.skillCleanupRecoveries()]);
        if (requestID !== requestIDRef.current) return;
        setUpdateRecoveryList(updateList); setCleanupRecoveryList(cleanupList);
      }
      if (requestID !== requestIDRef.current) return;
      if (!cursor) setPendingMap({});
      setRecordList((currentList) => cursor ? [...currentList, ...page.items] : page.items);
      setNextCursor(page.nextCursor); setHasLoaded(true);
    } catch (error) {
      if (requestID === requestIDRef.current) showNotice(errorMessage(error), true);
    }
    finally {
      if (requestID === requestIDRef.current) setIsLoading(false);
    }
  };
  const retryCleanup = async (recovery: SkillCleanupRecovery) => {
    if (busy) return;
    const requestID = (operationRequestIDMapRef.current[recovery.operationId] ?? 0) + 1;
    operationRequestIDMapRef.current[recovery.operationId] = requestID;
    onBusyChange(true); clearNotice();
    try {
      const result = await api.cleanupSkillBackups(recovery.operationId);
      if (requestID !== operationRequestIDMapRef.current[recovery.operationId]) return;
      if (!result.failedCount) setCleanupRecoveryList((currentList) => currentList.filter((item) => item.operationId !== recovery.operationId));
      showNotice(result.failedCount ? `仍有 ${result.failedCount} 个旧备份未能安全清理，现场已保留。` : `已清理 ${result.removedCount} 个旧版本备份。`, Boolean(result.failedCount));
    } catch (error) {
      if (requestID === operationRequestIDMapRef.current[recovery.operationId]) showNotice(`旧备份清理未完成：${errorMessage(error)}。`, true);
    }
    finally {
      if (requestID === operationRequestIDMapRef.current[recovery.operationId]) onBusyChange(false);
    }
  };
  useEffect(() => () => {
    requestIDRef.current += 1;
    operationRequestIDMapRef.current = Object.fromEntries(Object.entries(operationRequestIDMapRef.current).map(([key, value]) => [key, value + 1]));
  }, []);
  const choose = (record: SkillRecovery, action: SkillRecoveryRequest["action"]) => {
    const pending = pendingMap[record.installOperationId] ?? record.pendingRequest;
    if (pending && pending.action !== action) { showNotice("此安装已有恢复动作，请先重试原动作或重新读取后台状态。", true); return; }
    setConfirmation({ record, request: pending ?? { operationId: crypto.randomUUID(), installOperationId: record.installOperationId, action, confirm: true } });
  };
  const apply = async () => {
    if (!confirmation || busy) return;
    const { request } = confirmation;
    const requestID = (operationRequestIDMapRef.current[request.installOperationId] ?? 0) + 1;
    operationRequestIDMapRef.current[request.installOperationId] = requestID;
    setPendingMap((currentMap) => ({ ...currentMap, [request.installOperationId]: request }));
    onBusyChange(true); clearNotice();
    try {
      const result = await api.recoverSkill(request);
      if (requestID !== operationRequestIDMapRef.current[request.installOperationId]) return;
      setRecordList((currentList) => currentList.filter((item) => item.installOperationId !== request.installOperationId));
      setNextCursor((cursor) => cursor ? String(Math.max(0, Number(cursor) - 1)) : cursor);
      setPendingMap((currentMap) => { const updatedMap = { ...currentMap }; delete updatedMap[request.installOperationId]; return updatedMap; });
      setConfirmation(undefined);
      showNotice(result.outcome === "completed" ? "安装已恢复，来源和版本记录已保存。" : "未发布安装已结束，已核验的暂存文件已清理。");
      onRecovered();
    } catch (error) {
      if (requestID === operationRequestIDMapRef.current[request.installOperationId]) showNotice(`恢复未完成：${errorMessage(error)}。重试将复用操作 ID。`, true);
    }
    finally {
      if (requestID === operationRequestIDMapRef.current[request.installOperationId]) onBusyChange(false);
    }
  };
  useEffect(() => { void load(); }, []);
  return <Card aria-labelledby="skill-recovery-heading" className="mb-5" size="sm">
    <CardHeader><div className="flex flex-wrap items-start justify-between gap-3"><div><CardTitle id="skill-recovery-heading" className="flex items-center gap-2"><RotateCcw size={18} aria-hidden="true" />安装恢复</CardTitle><p className="mt-1 text-sm leading-5 text-muted-foreground">核验中断安装的文件与记录，再选择后续操作。</p></div><Button variant="outline" disabled={busy || isLoading} onClick={() => void load()}>{isLoading ? "正在核验…" : "重新核验"}</Button></div></CardHeader>
    <CardContent>
    {isLoading && <p role="status" className="text-sm text-muted-foreground">正在读取并核对文件哈希，请稍候…</p>}
    {!isLoading && updateRecoveryList.length > 0 && <div className="space-y-3">{updateRecoveryList.map((recovery) => <Card key={recovery.operationId} size="sm"><CardContent><div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between"><div className="min-w-0"><p className="text-sm font-medium">批量更新中断，{recovery.itemList.length} 项已有检查点</p><p className="mt-1 break-all font-mono text-xs text-muted-foreground">操作：{recovery.operationId}</p></div><Button disabled={busy} onClick={() => onOpenUpdate(recovery.operationId)}>查看原批次</Button></div>{recovery.itemList.length > 0 && <ul className="mt-3 space-y-1 text-sm text-muted-foreground">{recovery.itemList.map((item) => <li key={item.skillId} className="break-all">{item.skillId}：{item.status}{item.errorCode ? `（${item.errorCode}）` : ""}</li>)}</ul>}</CardContent></Card>)}</div>}
    {!isLoading && cleanupRecoveryList.length > 0 && <div className="mt-4 space-y-3" aria-labelledby="skill-cleanup-heading"><div className="flex items-center gap-2"><h4 id="skill-cleanup-heading" className="text-sm font-medium">待清理的旧版本备份</h4><Badge variant="secondary">{cleanupRecoveryList.length} 项</Badge></div>{cleanupRecoveryList.map((recovery) => <Card key={recovery.operationId} size="sm" className="border-amber-500/50 bg-amber-500/5"><CardContent><div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between"><div className="min-w-0"><p className="text-sm font-medium">上次批量更新已完成，旧备份清理失败</p><p className="mt-1 break-all font-mono text-xs text-muted-foreground">更新操作：{recovery.operationId}</p></div><Button variant="outline" disabled={busy} onClick={() => void retryCleanup(recovery)}>重试清理</Button></div></CardContent></Card>)}</div>}
    {!isLoading && hasLoaded && !recordList.length && <p className="mt-4 text-sm text-muted-foreground">没有待恢复的单 Skill 安装。</p>}
    <div className="mt-4 space-y-3">{recordList.map((record) => {
      const pending = pendingMap[record.installOperationId] ?? record.pendingRequest;
      return <Card key={record.installOperationId} size="sm"><CardContent><div className="flex flex-col items-start gap-3 sm:flex-row sm:justify-between"><div className="w-full min-w-0 sm:flex-1"><p className="flex items-center gap-2 text-sm font-medium"><CircleAlert size={16} className="shrink-0" aria-hidden="true" />{stateLabelMap[record.state]}</p><p className="mt-2 text-sm leading-5 text-muted-foreground">{stateDescriptionMap[record.state]}</p><p className="mt-3 break-all font-mono text-xs text-muted-foreground">Skill：{record.skillId}<br />安装操作：{record.installOperationId}</p>{record.issueCode && <p className="mt-2 break-all text-xs text-muted-foreground">核验信息：{record.issueCode}</p>}{pending && <p className="mt-2 break-all font-mono text-xs text-muted-foreground">恢复操作：{pending.operationId}</p>}</div><div className="flex flex-wrap gap-2">
        {(record.canComplete || pending?.action === "complete") && <Button disabled={busy || isLoading || Boolean(pending && pending.action !== "complete")} onClick={() => choose(record, "complete")}>{pending?.action === "complete" ? "重试恢复" : record.state === "published" ? "保存安装记录" : "继续安装"}</Button>}
        {(record.canDiscard || pending?.action === "discard") && <Button variant="outline" disabled={busy || isLoading || Boolean(pending && pending.action !== "discard")} onClick={() => choose(record, "discard")}>{pending?.action === "discard" ? "重试结束" : "放弃本次安装"}</Button>}
      </div></div></CardContent></Card>;
    })}</div>
    {nextCursor && <div className="mt-4 flex justify-end"><Button variant="outline" disabled={busy || isLoading} onClick={() => void load(nextCursor)}>加载更多待恢复安装</Button></div>}
    {notice && <Alert variant={noticeIsError ? "destructive" : "default"} className="mt-4" role={noticeIsError ? "alert" : "status"}><AlertTitle>{noticeIsError ? "Skills 恢复未完成" : "Skills 恢复状态"}</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}
    {confirmation && <Dialog title={confirmation.request.action === "discard" ? "确认放弃这次安装" : "确认恢复安装"} closeDisabled={busy} onClose={() => { if (!busy) setConfirmation(undefined); }}>
      <p className="text-sm leading-6 text-muted-foreground">{confirmation.request.action === "discard" ? "将结束这次未发布安装，并删除仍与原计划一致的暂存文件。发现未知或已改写内容时会停止清理，请确认后继续。" : confirmation.record.state === "published" ? "将重新核对已发布的文件，并保存原安装来源及版本记录。" : "将重新核对暂存内容，发布完整 Skill 并保存安装记录。"}</p>
      <p className="mt-4 break-all font-mono text-xs text-muted-foreground">Skill：{confirmation.record.skillId}<br />恢复操作：{confirmation.request.operationId}</p>
      {busy && <p role="status" className="mt-4 text-sm">正在核验并提交恢复结果，请等待完成…</p>}
      {notice && <Alert variant={noticeIsError ? "destructive" : "default"} className="mt-4" role={noticeIsError ? "alert" : "status"}><AlertTitle>{noticeIsError ? "Skills 恢复未完成" : "Skills 恢复状态"}</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}
      <div className="mt-6 flex flex-wrap justify-end gap-2"><Button variant="outline" disabled={busy} onClick={() => setConfirmation(undefined)}>返回</Button><Button disabled={busy} onClick={() => void apply()}>{busy ? "处理中…" : confirmation.request.action === "discard" ? "确认放弃并清理" : "确认恢复"}</Button></div>
    </Dialog>}
    </CardContent>
  </Card>;
}
