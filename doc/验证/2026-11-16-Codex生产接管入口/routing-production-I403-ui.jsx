import React, { useState } from "react";
import { createRoot } from "react-dom/client";
import { api } from "/src/api.ts";
import { RoutingNativePanel } from "/src/components/routing-native-panel.tsx";
import "/src/App.css";

// 正式组件及类型化 API，只有 IPC 是显式替身；不冒充真实桌面证据。
document.documentElement.classList.toggle("dark", new URLSearchParams(location.search).get("theme") === "dark");
const providerId = "55555555-5555-4555-8555-555555555555";
const state = window.nativeFixture = { calls: [], mode: "success", bindingMode: "direct", refreshCount: 0 };
const providers = [{ providerId, name: "已核实样例", enabled: true, routeEligibility: "allowed", verificationState: "verified", protocol: "openai_responses", authType: "api_key", models: ["route-model", "second-model"] }];
api.routingCodexPreview = async request => {
  state.calls.push({ action: "preview", request });
  if (state.mode === "preview-error") throw { code: "unsupported_version", message: "CLI 版本不在核实范围" };
  if (state.mode === "hold-preview") await new Promise(resolve => state.release = resolve);
  const operationId = crypto.randomUUID();
  const native = request.kind === "takeover"
    ? { operationId, toolId: "codex", providerId: request.providerId, modelId: request.modelId, expectedBindingRevision: 2, expectedTokenRevision: 1, expectedConfigHash: "a".repeat(64), listenPort: 15721, confirm: true }
    : { operationId, takeoverOperationId: crypto.randomUUID(), expectedBindingRevision: 3, expectedConfigHash: "b".repeat(64), confirm: true };
  return { selection: request.kind === "takeover" ? { kind: "takeover", request: native, sourceSha256: "c".repeat(64) } : { kind: "restore", request: native }, cliRevision: null, contractVersion: 7, observedVersion: "0.162.1", diffList: [
    { keyPath: ["model"], before: "original-model", after: request.kind === "takeover" ? request.modelId : "original-model", changed: true, redacted: false },
    { keyPath: ["model_providers", "agent_dock", "experimental_bearer_token"], before: "malicious-private-before", after: "malicious-private-after", changed: true, redacted: true },
  ] };
};
api.routingCodexPublish = async request => {
  state.calls.push({ action: "publish", request });
  if (state.mode === "publish-error") throw { code: "external_modified", message: "审查后配置已变化，请重新加载" };
  if (state.mode === "hold-publish") await new Promise(resolve => state.release = resolve);
  state.bindingMode = request.selection.kind === "takeover" ? "routing" : "direct";
  return { operationId: state.mode === "wrong-receipt" ? crypto.randomUUID() : request.selection.request.operationId, status: "committed" };
};
function Fixture() {
  const [busy, setBusy] = useState(false), [binding, setBinding] = useState({ toolId: "codex", revision: 2, mode: "direct" });
  const [notice, setNotice] = useState("");
  return <main className="mx-auto max-w-5xl p-5"><RoutingNativePanel providerList={providers} binding={binding} connected={!new URLSearchParams(location.search).has("offline")} busy={busy} listening={!new URLSearchParams(location.search).has("stopped")} onBusyChange={setBusy} onNotice={setNotice} onChanged={async () => { state.refreshCount++; setBinding(current => ({ ...current, revision: current.revision + 1, mode: state.bindingMode })); }} /><p role="status">{notice}</p></main>;
}
createRoot(document.getElementById("root")).render(<Fixture />);
