import type { Session } from "../api";

export type SessionMessage = Session["messageList"][number];

export type SessionStep = {
  key: string;
  messageList: SessionMessage[];
  isExplicit: boolean;
  hasPendingToolCall: boolean;
};

export function sessionStepHasFailure(step: SessionStep): boolean {
  return step.messageList.some((message) => {
    const record = metadataRecord(message.metadataJson);
    const status = stringField(record, ["status", "result_status", "resultStatus"]);
    return message.messageType === "error"
      || record?.is_error === true
      || status === "error"
      || status === "failed"
      || status === "cancelled"
      || status === "canceled";
  });
}

export function sessionStepHasPendingToolCall(step: SessionStep): boolean {
  return step.hasPendingToolCall;
}

function metadataRecord(value: unknown): Record<string, unknown> | undefined {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? value as Record<string, unknown>
    : undefined;
}

function stringField(record: Record<string, unknown> | undefined, keyList: string[]): string | undefined {
  if (!record) return undefined;
  for (const key of keyList) {
    if (typeof record[key] === "string" && record[key]) return record[key] as string;
  }
  return undefined;
}

function explicitTurnKey(message: SessionMessage): string | undefined {
  const record = metadataRecord(message.metadataJson);
  const value = stringField(record, ["stepId", "step_id", "turnId", "turn_id", "roundId", "round_id"]);
  return value ? `turn:${value}` : undefined;
}

function toolCallKey(message: SessionMessage): string | undefined {
  if (message.messageType !== "tool_call" && message.messageType !== "tool_result" && message.messageType !== "error") return undefined;
  const record = metadataRecord(message.metadataJson);
  const callID = message.messageType === "tool_call"
    ? stringField(record, ["call_id", "callId", "id", "toolCallId"])
    : stringField(record, ["tool_use_id", "toolUseId", "call_id", "callId", "toolCallId"]);
  return callID ? `tool:${callID}` : undefined;
}

export function buildSessionStepList(messageList: SessionMessage[]): SessionStep[] {
  const toolEventMap = new Map<string, SessionMessage[]>();
  for (const message of messageList) {
    const key = toolCallKey(message);
    if (!key) continue;
    const eventList = toolEventMap.get(key);
    if (eventList) eventList.push(message);
    else toolEventMap.set(key, [message]);
  }
  const pairedToolEventMap = new Map<string, SessionMessage[]>();
  const pendingToolKeySet = new Set<string>();
  for (const [key, eventList] of toolEventMap) {
    const callList = eventList.filter((event) => event.messageType === "tool_call");
    if (callList.length !== 1) continue;
    const call = callList[0];
    const callTurnKey = explicitTurnKey(call);
    const resultList = eventList.filter((event) => {
      if ((event.messageType !== "tool_result" && event.messageType !== "error") || event.sequence <= call.sequence) return false;
      const resultTurnKey = explicitTurnKey(event);
      return !callTurnKey || !resultTurnKey || callTurnKey === resultTurnKey;
    });
    if (resultList.length) pairedToolEventMap.set(key, [call, ...resultList]);
    else pendingToolKeySet.add(key);
  }

  const stepMap = new Map<string, SessionStep>();
  const pairedGroupKeyMap = new Map<string, string>();
  for (const [key, eventList] of pairedToolEventMap) {
    const call = eventList[0];
    const groupKey = explicitTurnKey(call) ?? eventList.slice(1).map(explicitTurnKey).find((turnKey) => turnKey !== undefined) ?? key;
    for (const event of eventList) pairedGroupKeyMap.set(event.messageId, groupKey);
  }
  for (const message of messageList) {
    const key = toolCallKey(message);
    const isKnownToolEvent = key !== undefined && (pairedToolEventMap.get(key)?.includes(message) || (pendingToolKeySet.has(key) && message.messageType === "tool_call"));
    const groupKey = explicitTurnKey(message) ?? pairedGroupKeyMap.get(message.messageId) ?? (isKnownToolEvent ? key : `event:${message.messageId}`);
    const step = stepMap.get(groupKey);
    if (step) {
      step.messageList.push(message);
      if (key !== undefined && pendingToolKeySet.has(key) && message.messageType === "tool_call") {
        step.hasPendingToolCall = true;
      }
    } else stepMap.set(groupKey, {
      key: groupKey,
      messageList: [message],
      isExplicit: groupKey !== `event:${message.messageId}`,
      hasPendingToolCall: key !== undefined && pendingToolKeySet.has(key),
    });
  }
  return [...stepMap.values()].sort((left, right) => left.messageList[0].sequence - right.messageList[0].sequence);
}
