import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import typescript from "typescript";

const source = await readFile(new URL("../src/lib/session-steps.ts", import.meta.url), "utf8");
const compiledSource = typescript.transpileModule(source, {
  compilerOptions: { module: typescript.ModuleKind.ESNext, target: typescript.ScriptTarget.ES2022 },
}).outputText;
const sessionSteps = await import(`data:text/javascript;base64,${Buffer.from(compiledSource).toString("base64")}`);
const { buildSessionStepList, sessionStepHasFailure, sessionStepHasPendingToolCall } = sessionSteps;

const event = (messageId, sequence, messageType, metadataJson = {}) => ({
  messageId,
  sequence,
  messageType,
  metadataJson,
});

const claudeStepList = buildSessionStepList([
  event("call", 2, "tool_call", { id: "toolu_1", name: "read_file" }),
  event("text", 3, "text"),
  event("result", 4, "tool_result", { tool_use_id: "toolu_1", status: "success" }),
]);
assert.equal(claudeStepList.length, 2);
assert.deepEqual(claudeStepList[0].messageList.map((message) => message.messageId), ["call", "result"]);
assert.equal(sessionStepHasFailure(claudeStepList[0]), false);

const pendingStepList = buildSessionStepList([
  event("pending-call", 1, "tool_call", { id: "pending_1", name: "read_file" }),
]);
assert.equal(pendingStepList.length, 1);
assert.equal(pendingStepList[0].isExplicit, true);
assert.equal(sessionStepHasPendingToolCall(pendingStepList[0]), true);
assert.equal(sessionStepHasFailure(pendingStepList[0]), false);

const codexStepList = buildSessionStepList([
  event("call", 1, "tool_call", { call_id: "call_1", turnId: "turn_1" }),
  event("result", 3, "tool_result", { call_id: "call_1", turnId: "turn_1", status: "failed" }),
]);
assert.equal(codexStepList.length, 1);
assert.equal(sessionStepHasFailure(codexStepList[0]), true);

const partialTurnMetadataStepList = buildSessionStepList([
  event("call-with-turn", 1, "tool_call", { call_id: "call_partial_turn", turnId: "turn_partial" }),
  event("result-without-turn", 2, "tool_result", { call_id: "call_partial_turn", status: "success" }),
]);
assert.equal(partialTurnMetadataStepList.length, 1);
assert.deepEqual(partialTurnMetadataStepList[0].messageList.map((message) => message.messageId), [
  "call-with-turn", "result-without-turn",
]);

const conflictingTurnMetadataStepList = buildSessionStepList([
  event("call-turn-a", 1, "tool_call", { call_id: "call_conflict", turnId: "turn_a" }),
  event("result-turn-b", 2, "tool_result", { call_id: "call_conflict", turnId: "turn_b" }),
]);
assert.equal(conflictingTurnMetadataStepList.length, 2);
assert.equal(conflictingTurnMetadataStepList.some((step) => step.messageList.length > 1), false);

const codexTurnStepList = buildSessionStepList([
  event("user", 1, "text", { turnId: "turn_2" }),
  event("assistant-call-1", 2, "tool_call", { call_id: "call_2a", turnId: "turn_2" }),
  event("assistant-call-2", 3, "tool_call", { call_id: "call_2b", turnId: "turn_2" }),
  event("result-1", 4, "tool_result", { call_id: "call_2a", turnId: "turn_2", status: "success" }),
  event("result-2", 5, "tool_result", { call_id: "call_2b", turnId: "turn_2", status: "failed" }),
  event("assistant-final", 6, "text", { turnId: "turn_2" }),
]);
assert.equal(codexTurnStepList.length, 1);
assert.deepEqual(codexTurnStepList[0].messageList.map((message) => message.messageId), [
  "user", "assistant-call-1", "assistant-call-2", "result-1", "result-2", "assistant-final",
]);
assert.equal(sessionStepHasFailure(codexTurnStepList[0]), true);

const pendingCodexTurnStepList = buildSessionStepList([
  event("turn-user", 1, "text", { turnId: "turn_3" }),
  event("turn-call", 2, "tool_call", { call_id: "call_pending", turnId: "turn_3" }),
]);
assert.equal(pendingCodexTurnStepList.length, 1);
assert.equal(sessionStepHasPendingToolCall(pendingCodexTurnStepList[0]), true);

const geminiStepList = buildSessionStepList([
  event("gemini-call", 1, "tool_call", { toolCallId: "gemini_call_1", name: "read_file" }),
  event("gemini-result", 2, "tool_result", { toolCallId: "gemini_call_1", status: "success" }),
  event("gemini-failed-call", 3, "tool_call", { toolCallId: "gemini_call_2", name: "write_file" }),
  event("gemini-error", 4, "error", { toolCallId: "gemini_call_2" }),
]);
assert.equal(geminiStepList.length, 2);
assert.deepEqual(geminiStepList[0].messageList.map((message) => message.messageId), ["gemini-call", "gemini-result"]);
assert.deepEqual(geminiStepList[1].messageList.map((message) => message.messageId), ["gemini-failed-call", "gemini-error"]);
assert.equal(sessionStepHasFailure(geminiStepList[0]), false);
assert.equal(sessionStepHasFailure(geminiStepList[1]), true);

const cancelledStepList = buildSessionStepList([
  event("cancel-call", 1, "tool_call", { id: "cancel_1" }),
  event("cancel-result", 2, "tool_result", { tool_use_id: "cancel_1", status: "cancelled" }),
]);
assert.equal(sessionStepHasFailure(cancelledStepList[0]), true);

const ambiguousStepList = buildSessionStepList([
  event("call-a", 1, "tool_call", { id: "duplicate" }),
  event("call-b", 2, "tool_call", { id: "duplicate" }),
  event("result", 3, "tool_result", { tool_use_id: "duplicate" }),
]);
assert.equal(ambiguousStepList.filter((step) => step.isExplicit).length, 0);

const reversedStepList = buildSessionStepList([
  event("result", 1, "tool_result", { tool_use_id: "toolu_reversed" }),
  event("call", 2, "tool_call", { id: "toolu_reversed" }),
]);
assert.equal(reversedStepList.filter((step) => step.isExplicit).length, 1);
assert.equal(sessionStepHasPendingToolCall(reversedStepList.find((step) => step.isExplicit)), true);

console.log("session step checks passed");
