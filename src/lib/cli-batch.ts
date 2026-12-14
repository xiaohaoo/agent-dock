import type { CliBatchView } from "../api";
import { cliTaskIDPattern, validateCliTask } from "./cli-task";

export function validateCliBatch(view: CliBatchView, operationID: string, previous?: CliBatchView) {
  const operation = view?.operation;
  if (!cliTaskIDPattern.test(operationID) || !operation || operation.operationId !== operationID || operation.operationKind !== "cli" || operation.ownerKind !== "app" || operation.ownerId != null || !["running", "accepted", "cancel_requested", "completed", "recovery_required", "cancelled", "failed"].includes(operation.status) || typeof operation.cancelRequested !== "boolean" || typeof operation.cancellable !== "boolean" || view.revision !== 0 || !["review", "apply"].includes(view.stage) || !Array.isArray(view.itemList) || !view.itemList.length || view.itemList.length > 3 || !Number.isSafeInteger(operation.progressCurrent) || operation.progressCurrent < 0 || operation.progressTotal !== view.itemList.length || operation.progressCurrent > view.itemList.length) throw Error("CLI 批次身份或状态无效，请核对原操作。");
  const childIDSet = new Set<string>(); const toolSet = new Set<string>();
  for (const item of view.itemList) {
    if (!item || !["claude_code", "codex", "gemini_cli"].includes(item.executable) || toolSet.has(item.executable) || !cliTaskIDPattern.test(item.operationId) || childIDSet.has(item.operationId) || item.operationId === operationID || !["pending_review", "ready", "running", "completed", "up_to_date", "unsupported", "failed", "cancelled"].includes(item.status) || item.errorCode !== null && typeof item.errorCode !== "string" || ["ready", "running", "completed"].includes(item.status) && !item.task || item.status === "unsupported" && item.errorCode !== "unsupported_version") throw Error("CLI 批次逐项身份或结果无效。");
    childIDSet.add(item.operationId); toolSet.add(item.executable);
    const hasError = ["unsupported", "failed", "cancelled"].includes(item.status);
    if (hasError !== Boolean(item.errorCode) || item.status === "cancelled" && item.errorCode !== "cancelled" || (item.status === "up_to_date") !== Boolean(item.noUpdate) || item.executable !== "codex" && !["pending_review", "unsupported", "cancelled"].includes(item.status)) throw Error("CLI 批次逐项状态与证据不一致。");
    if (item.noUpdate) {
      const evidence = item.noUpdate;
      const pattern = /^(0|[1-9][0-9]*)[.](0|[1-9][0-9]*)[.](0|[1-9][0-9]*)$/;
      const current = evidence.currentVersion?.split(".").map(Number);
      const latest = evidence.latestVersion?.split(".").map(Number);
      if (!pattern.test(evidence.currentVersion) || !pattern.test(evidence.latestVersion) || evidence.currentVersion.length > 32 || evidence.latestVersion.length > 32 || !current || !latest || current.some(part => !Number.isSafeInteger(part)) || latest.some(part => !Number.isSafeInteger(part)) || current[0] < latest[0] || current[0] === latest[0] && (current[1] < latest[1] || current[1] === latest[1] && current[2] < latest[2]) || !Number.isSafeInteger(evidence.checkedAt) || evidence.checkedAt <= 0 || !evidence.selection?.selection || !Number.isSafeInteger(evidence.selection.revision) || evidence.selection.revision < 1 || !cliTaskIDPattern.test(evidence.selection.selection.artifactOperationId)) throw Error("CLI 无更新证据无效。");
    }
    if (item.task) { validateCliTask(item.task, item.operationId); if (item.executable !== "codex" || item.task.intent !== "upgrade" || item.status === "completed" && item.task.operation.status !== "completed") throw Error("CLI 升级子任务归属或完成收据无效。"); }
    if (operation.status === "completed" && !["completed", "up_to_date"].includes(item.status)) throw Error("CLI 批次包含未成功项，不能显示全部完成。");
  }
  if (previous && (view.itemList.some((item, index) => { const old = previous.itemList[index]; return !old || item.operationId !== old.operationId || item.executable !== old.executable || old.status === "completed" && item.status !== "completed"; }) || view.itemList.length !== previous.itemList.length || previous.stage === "apply" && view.stage !== "apply")) throw Error("CLI 批次原计划已变化，已停止执行。");
  if (operation.status === "accepted" && (view.stage !== "review" || operation.phase !== "waiting_user" || !operation.cancellable || operation.cancelRequested || !view.itemList.some(item => item.status === "ready")) || operation.status === "cancel_requested" && (!operation.cancelRequested || operation.cancellable || operation.phase !== "cancelling") || ["completed", "cancelled", "failed", "recovery_required"].includes(operation.status) && operation.cancellable || view.stage === "review" && view.itemList.some(item => ["running", "completed"].includes(item.status))) throw Error("CLI 批次阶段与状态不一致。");
  if (previous) for (const item of view.itemList) {
    const old = previous.itemList.find(old => old.operationId === item.operationId);
    if (old && (["completed", "up_to_date", "unsupported"].includes(old.status) && item.status !== old.status || old.task && !item.task || old.noUpdate && JSON.stringify(old.noUpdate) !== JSON.stringify(item.noUpdate))) throw Error("CLI 批次已冻结的结果或证据变化。");
    if (item.task && old?.task) validateCliTask(item.task, item.operationId, old.task);
  }
  return view;
}
