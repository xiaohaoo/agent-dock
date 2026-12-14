import type { SessionIndexResult, SessionIndexTaskView, ToolId } from "../api";

export const indexOperationIDPattern = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
export const indexTerminalStatusList = ["completed", "failed", "cancelled"];
export const indexToolList: ToolId[] = ["claude_code", "codex", "gemini_cli"];

export function validateIndexResult(result: SessionIndexResult, operationID: string, filePath: string): SessionIndexResult {
  if (!result || result.operationId?.toLowerCase() !== operationID.toLowerCase() || result.filePath !== filePath || !["indexed", "pending", "error", "missing"].includes(result.status) || result.hasMore !== (result.status === "pending") || !Number.isSafeInteger(result.indexedMessageCount) || result.indexedMessageCount < 0 || !Number.isSafeInteger(result.byteOffset) || result.byteOffset < 0 || result.errorOffset != null && (!Number.isSafeInteger(result.errorOffset) || result.errorOffset < result.byteOffset) || (result.status === "error") !== (result.errorOffset != null)) throw Error("会话索引结果身份、状态或偏移不一致。");
  return result;
}

export function validateIndexTask(view: SessionIndexTaskView, filePath: string, toolID: ToolId, operationID?: string): SessionIndexTaskView {
  if (!view || !view.request || !view.status || !indexOperationIDPattern.test(view.request.operationId) || operationID && view.request.operationId.toLowerCase() !== operationID.toLowerCase() || view.request.relativePath !== filePath || view.request.toolId !== toolID || view.request.confirm !== true || view.status.operationId?.toLowerCase() !== view.request.operationId.toLowerCase() || view.status.operationKind !== "session_index" || view.status.ownerKind !== "session" || view.status.ownerId != null || !["accepted", "running", "cancel_requested", ...indexTerminalStatusList].includes(view.status.status)) throw Error("会话索引任务归属不匹配。");
  if (view.result) {
    validateIndexResult(view.result, view.request.operationId, filePath);
    if (view.status.progressCurrent !== view.result.indexedMessageCount || !((view.status.status === "completed" && ["indexed", "pending", "missing"].includes(view.result.status)) || view.status.status === "failed" && view.result.status === "error")) throw Error("会话索引任务与完成收据不一致。");
  } else if (view.status.status === "completed") throw Error("会话索引完成收据缺失。");
  return view;
}
