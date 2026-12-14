import { useEffect, useRef, useState } from "react";
import { api, errorMessage } from "../api";
import type { OperationStatusResponse, ProjectApplyRequest, ProjectApplyResult, ProjectNativePendingView, ProjectNativePreview } from "../api";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";
import { ProjectConfigurationDiffView } from "./project-configuration-diff";

export type ProjectNativeTarget =
  | { kind: "apply"; name: string; request: ProjectApplyRequest }
  | { kind: "recovery"; pending: ProjectNativePendingView };

const phaseLabelMap: Record<string, string> = { preparing: "准备文件与加密恢复点", publishing: "正在发布文件", files_published: "文件已发布，等待联合提交", committing: "正在提交", completed: "已完成", recovery_required: "需要恢复", cancelling: "正在请求取消", rolling_back: "正在回滚" };
const terminalStatusSet = new Set(["committed", "completed", "rolled_back", "cancelled", "failed", "recovery_required", "not_published"]);

export function ProjectNativePublicationDialog({ target, onBusyChange, onChanged, onClose }: {
  target: ProjectNativeTarget; onBusyChange: (busy: boolean) => void; onChanged: (result?: ProjectApplyResult) => void; onClose: () => void;
}) {
  const operationID = target.kind === "apply" ? target.request.operationId : target.pending.operation.operationId;
  const projectID = target.kind === "apply" ? target.request.projectId : target.pending.projectId;
  const [preview, setPreview] = useState<ProjectNativePreview>();
  const [status, setStatus] = useState<OperationStatusResponse | undefined>(target.kind === "recovery" ? target.pending.operation : undefined);
  const [failure, setFailure] = useState("");
  const [statusFailure, setStatusFailure] = useState("");
  const [isBusy, setIsBusy] = useState(false);
  const [hasSubmitted, setHasSubmitted] = useState(false);
  const [hasCompleted, setHasCompleted] = useState(false);
  const [runVersion, setRunVersion] = useState(0);
  const [isCancelling, setIsCancelling] = useState(false);
  const [isRollbackConfirmed, setIsRollbackConfirmed] = useState(false);
  const [outcome, setOutcome] = useState("");
  const [preparationId, setPreparationId] = useState<string | null>(null);
  const [isPreparationCancelRequested, setIsPreparationCancelRequested] = useState(false);
  const preparationRef = useRef<string | null>(null);
  const [canResumeStored, setCanResumeStored] = useState(target.kind === "recovery" && target.pending.canResume);
  const submittingRef = useRef(false);
  const isDone = hasCompleted || status?.status === "committed" || status?.status === "rolled_back";
  const canResume = status?.status === "recovery_required" && !status.cancelRequested && canResumeStored;
  const canCancelPreparation = isBusy && preparationId !== null && (!hasSubmitted || !status || status.cancellable);

  const loadPreview = async () => {
    if (target.kind !== "apply" || submittingRef.current || hasSubmitted) return;
    submittingRef.current = true; setIsBusy(true); onBusyChange(true); setFailure(""); setPreview(undefined);
    const currentPreparationId = crypto.randomUUID();
    preparationRef.current = currentPreparationId; setPreparationId(currentPreparationId); setIsPreparationCancelRequested(false); setOutcome("");
    try {
      const result = await api.previewProjectNative(target.request, currentPreparationId);
      if (result.review.operationId !== operationID || result.review.projectId !== projectID || result.review.snapshotId !== target.request.snapshotId || !/^[a-f0-9]{64}$/.test(result.intentHash) || !result.fileList.length) throw new Error("原生预检回执不匹配，请重新预检。");
      setPreview(result);
    } catch (error) { setFailure(errorMessage(error)); }
    finally { preparationRef.current = null; setPreparationId(null); submittingRef.current = false; setIsBusy(false); onBusyChange(false); }
  };

  useEffect(() => { if (target.kind === "apply") void loadPreview(); }, [target]);
  useEffect(() => {
    if (!hasSubmitted && target.kind !== "recovery") return;
    let disposed = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const poll = async () => {
      try {
        const current = await api.operationStatus(operationID);
        if (current.operationId !== operationID || current.ownerKind !== "project" || current.ownerId !== projectID) throw new Error("原生操作状态归属不匹配。");
        if (disposed) return;
        setStatus(current); setStatusFailure("");
        if (current.status === "recovery_required") {
          setCanResumeStored(false);
          const pendingList = await api.pendingProjectNative();
          if (disposed) return;
          setCanResumeStored(pendingList.some((pending) => pending.operation.operationId === operationID && pending.projectId === projectID && pending.canResume));
        }
        // 续交核验仍处于待恢复状态；本次调用返回前继续轮询，才能发现取消权限开放。
        if (terminalStatusSet.has(current.status) && !submittingRef.current) return;
      } catch (error) {
        if (disposed) return;
        const isMissing = typeof error === "object" && error !== null && "code" in error && error.code === "not_found";
        if (target.kind === "apply" && isMissing) {
          // 首次准备尚无持久操作；继续等原调用，不把预期的缺失显示成失败。
          setStatusFailure("");
          if (!submittingRef.current) return;
        } else setStatusFailure(`状态暂未确认：${errorMessage(error)}`);
      }
      if (!disposed) timer = setTimeout(() => void poll(), 1000);
    };
    void poll();
    return () => { disposed = true; if (timer) clearTimeout(timer); };
  }, [operationID, projectID, hasSubmitted, runVersion, target.kind]);

  const execute = async (action: "apply" | "resume" | "rollback") => {
    if (submittingRef.current || isDone || (action === "apply" && (!preview || target.kind !== "apply"))) return;
    submittingRef.current = true; setIsBusy(true); onBusyChange(true); setHasSubmitted(true); setFailure(""); setOutcome(""); setRunVersion((version) => version + 1);
    const currentPreparationId = action === "apply" ? crypto.randomUUID() : null;
    preparationRef.current = currentPreparationId; setPreparationId(currentPreparationId); setIsPreparationCancelRequested(false);
    if (action === "apply") setStatus(undefined);
    try {
      if (action === "rollback") {
        await api.toolRecoverPending(operationID);
        const current = await api.operationStatus(operationID);
        if (current.operationId !== operationID || current.ownerId !== projectID || current.status !== "rolled_back") throw new Error("回滚结果尚未确认，请查询原操作。");
        setHasCompleted(true); setStatus(current); setOutcome("已恢复原生文件，原操作已回滚。"); onChanged();
      } else {
        const result = action === "resume" ? await api.resumeProjectNative(operationID) : target.kind === "apply" && preview && currentPreparationId ? await api.applyProjectNative({ application: target.request, expectedIntentHash: preview.intentHash }, currentPreparationId) : undefined;
        if (!result || result.operationId !== operationID || result.projectId !== projectID || (target.kind === "apply" && result.snapshotId !== target.request.snapshotId) || result.status !== "committed" || result.nativeProjectionPending) throw new Error("发布结果尚未确认，请保留原操作并查询状态。");
        setHasCompleted(true); setOutcome("项目原生文件与内部绑定已联合提交。"); onChanged(result);
      }
    } catch (error) { setFailure(errorMessage(error)); onChanged(); }
    finally { preparationRef.current = null; setPreparationId(null); submittingRef.current = false; setIsBusy(false); onBusyChange(false); setIsRollbackConfirmed(false); setRunVersion((version) => version + 1); }
  };

  const requestCancel = async () => {
    if (isCancelling || isPreparationCancelRequested || (!canCancelPreparation && !status?.cancellable)) return;
    setIsCancelling(true); setFailure("");
    const requestedPreparationId = preparationRef.current;
    try {
      if (requestedPreparationId) {
        const cancelled = await api.cancelProjectNativePreparation(requestedPreparationId);
        // 迟到的旧调用响应不能覆盖新一轮预检或发布。
        if (preparationRef.current !== requestedPreparationId) return;
        if (cancelled.preparationId !== requestedPreparationId || cancelled.operationId !== operationID || cancelled.projectId !== projectID || !["preparation", "operation"].includes(cancelled.source)) throw new Error("取消回执归属不匹配，请查询原调用结果。");
        setIsPreparationCancelRequested(true);
        setOutcome(cancelled.source === "operation" ? "已请求取消原操作；最终结果以原操作状态为准。" : "已请求停止本次准备，请等待原调用结果。");
      } else { setStatus(await api.cancelOperation(operationID)); setOutcome("已登记取消请求；最终结果以原操作状态为准。"); }
    }
    catch (error) { if (!requestedPreparationId || preparationRef.current === requestedPreparationId) setFailure(errorMessage(error)); }
    finally { setIsCancelling(false); }
  };

  return <Dialog title={`${target.kind === "apply" ? target.name : target.pending.projectName} · 原生配置`} closeDisabled={isBusy} onClose={() => { if (!submittingRef.current) onClose(); }}>
    <p className="text-sm leading-6">确认后将按预检结果写入工具配置，并保留加密恢复点。文件发布开始后，请等待提交结果。</p>
    {failure && <Alert variant="destructive" className="mt-4"><AlertTitle className="text-foreground">原生配置处理未确认</AlertTitle><AlertDescription className="whitespace-pre-wrap break-words text-foreground">{failure}</AlertDescription></Alert>}
    {outcome && <Alert className="mt-4" role="status"><AlertTitle>操作反馈</AlertTitle><AlertDescription>{outcome}</AlertDescription></Alert>}
    {statusFailure && <Alert variant="destructive" className="mt-4"><AlertTitle className="text-foreground">状态读取失败</AlertTitle><AlertDescription className="text-foreground">{statusFailure}</AlertDescription></Alert>}
    <p className="mt-4 break-all font-mono text-xs text-muted-foreground">操作 ID：{operationID}</p>
    <div className="mt-3 rounded-md border p-3 text-sm" role="status" aria-live="polite" aria-busy={isBusy}>
      {status ? <><p>{status.status === "recovery_required" && status.cancellable ? "正在核验原操作，可请求取消" : phaseLabelMap[status.phase ?? status.status] ?? status.status}</p><p className="mt-1">文件记录：{status.files.filter((file) => ["published", "after"].includes(file.state)).length} / {status.files.length} 已发布；{status.files.filter((file) => file.state === "staged").length} 已暂存。</p>{status.errorCode && <p className="mt-1">错误码：{status.errorCode}</p>}</> : isBusy ? "正在准备，请等待…" : preview ? "原生文件预检完成，尚未写入。" : "尚无已确认的原生预检。"}
    </div>
    {preview && <>
      <ProjectConfigurationDiffView diff={preview.review.configurationDiff} isPreview={!isDone} isResolved={preview.review.resolutionsReviewed} />
      <ul className="mt-4 space-y-2" aria-label="原生文件预检">{preview.fileList.map((file) => <li key={`${file.toolId}:${file.pathId}`} className="rounded-md border p-3 text-sm"><p className="break-words font-medium">{file.pathId} · {file.hasChange ? (file.afterExists ? "将写入" : "将删除") : "无需改写"}</p><p className="mt-1 text-muted-foreground">CLI {file.observedVersion} · 契约 {file.contractVersion}</p><p className="mt-1 break-all font-mono text-xs text-muted-foreground">原摘要：{file.beforeHash}<br />目标摘要：{file.afterHash}</p></li>)}</ul>
    </>}
    {status?.status === "recovery_required" && <p className="mt-4 text-sm">原操作与恢复依据已保留。续交将重新核验全部文件和来源；存在外部改动或恢复方向不符时会停止。</p>}
    {isRollbackConfirmed && <Alert className="mt-4"><AlertTitle>确认回滚原生配置</AlertTitle><AlertDescription>这会依据原操作的加密恢复点恢复工具文件，并放弃该操作的续交。外部修改冲突时保留现场。</AlertDescription></Alert>}
    <div className="mt-5 flex flex-wrap justify-end gap-2">
      <Button variant="outline" className="min-h-11" disabled={isBusy} onClick={onClose}>关闭</Button>
      {target.kind === "apply" && !hasSubmitted && <Button variant="outline" className="min-h-11" disabled={isBusy} onClick={() => void loadPreview()}>重新预检</Button>}
      {hasSubmitted || target.kind === "recovery" ? <Button variant="outline" className="min-h-11" disabled={isBusy} onClick={() => setRunVersion((version) => version + 1)}>查询原操作</Button> : null}
      {(canCancelPreparation || status?.cancellable) && <Button variant="outline" className="min-h-11" disabled={isCancelling || isPreparationCancelRequested || status?.cancelRequested} onClick={() => void requestCancel()}>请求取消</Button>}
      {status?.status === "recovery_required" && !isBusy && <Button variant="destructive" className="min-h-11" onClick={() => { if (isRollbackConfirmed) void execute("rollback"); else setIsRollbackConfirmed(true); }}>{isRollbackConfirmed ? "确认回滚" : "回滚原生配置"}</Button>}
      {isRollbackConfirmed && <Button variant="outline" className="min-h-11" disabled={isBusy} onClick={() => setIsRollbackConfirmed(false)}>保留现场</Button>}
      {canResume && <Button className="min-h-11" disabled={isBusy || isRollbackConfirmed} onClick={() => void execute("resume")}>确认续交原操作</Button>}
      {target.kind === "apply" && preview && !isDone && status?.status !== "recovery_required" && <Button className="min-h-11" disabled={isBusy || isRollbackConfirmed} onClick={() => void execute("apply")}>{hasSubmitted ? "重试原操作" : "确认写入原生配置"}</Button>}
    </div>
  </Dialog>;
}
