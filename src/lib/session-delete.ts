import type { SessionDeletePreview, SessionDeleteRequest, SessionDeleteScope, SessionDeleteTaskView } from "../api";

export const sessionIDPattern = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
export const deleteOperationIDPattern = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
export const deleteHashPattern = /^[0-9a-f]{64}$/;
export function sameDeleteSelection(first: string[], second: string[]) {
  const firstList = [...first].sort();
  const secondList = [...second].sort();
  return firstList.length === secondList.length && firstList.every((id, index) => id === secondList[index]);
}
export function validateDeletePreview(preview: SessionDeletePreview, scope: SessionDeleteScope, selectedCount: number): SessionDeletePreview {
  if (!preview || !["indexed_sessions", "source_files"].includes(scope) || preview.indexScope !== scope || typeof preview.scopeSha256 !== "string" || !deleteHashPattern.test(preview.scopeSha256) || !Number.isSafeInteger(preview.sessionCount) || preview.sessionCount < 0 || !Number.isSafeInteger(preview.messageCount) || preview.messageCount < 0 || !Number.isSafeInteger(preview.sourceFileCount) || preview.sourceFileCount < 0 || !Array.isArray(preview.sourcePathList) || preview.sourcePathList.length !== preview.sourceFileCount || new Set(preview.sourcePathList).size !== preview.sourceFileCount || preview.sourceFileCount > selectedCount || preview.sourceFileCount > preview.sessionCount || preview.sourcePathList.some(path => typeof path !== "string" || !path || new TextEncoder().encode(path).length > 4096 || Array.from(path).some(char => char.charCodeAt(0) < 32 || char.charCodeAt(0) >= 127 && char.charCodeAt(0) <= 159)) || scope === "indexed_sessions" && preview.sessionCount > selectedCount || preview.sessionCount > 0 && preview.sourceFileCount === 0 || preview.sessionCount === 0 && preview.messageCount !== 0) throw Error("删除预览的范围、数量或来源摘要不一致。");
  return preview;
}
export function validateDeleteTask(view: SessionDeleteTaskView, operationID: string, selection?: { sessionIDList: string[]; scope: SessionDeleteScope; scopeSha256: string }): SessionDeleteTaskView {
  const operation = view?.operation;
  if (!operation || operation.operationId !== operationID || operation.operationKind !== "session_delete" || operation.ownerKind !== "session" || operation.ownerId != null || operation.status !== "completed" || operation.phase !== "completed" || operation.cancellable !== false || operation.cancelRequested !== false || operation.errorCode != null || !Array.isArray(operation.files) || operation.files.length || !view.result || !["indexed_sessions", "source_files"].includes(view.result.indexScope) || !Number.isSafeInteger(view.result.deletedCount) || view.result.deletedCount < 0 || operation.progressCurrent !== view.result.deletedCount) throw Error("删除操作的归属或完成收据不一致。");
  if (view.request) {
    const request: SessionDeleteRequest = view.request;
    if (!view.preview || view.result.deletedCount === 0 || request.operationId !== operationID || request.confirm !== true || !Array.isArray(request.sessionIdList) || request.sessionIdList.length < 1 || request.sessionIdList.length > 200 || request.sessionIdList.some(id => typeof id !== "string" || !sessionIDPattern.test(id) || id !== id.toLowerCase() || id === "00000000-0000-0000-0000-000000000000") || new Set(request.sessionIdList).size !== request.sessionIdList.length || request.indexScope !== view.result.indexScope || request.expectedScopeSha256 !== view.preview.scopeSha256) throw Error("删除原请求或预览身份不一致。");
    validateDeletePreview(view.preview, request.indexScope, request.sessionIdList.length);
    if (view.preview.sessionCount !== view.result.deletedCount || operation.progressTotal !== view.preview.sessionCount || selection && (request.indexScope !== selection.scope || request.expectedScopeSha256 !== selection.scopeSha256 || !sameDeleteSelection(request.sessionIdList, selection.sessionIDList))) throw Error("删除结果与当前确认范围不一致。");
  } else if (view.preview) throw Error("旧删除收据缺少原请求，不能绑定预览。");
  return view;
}
