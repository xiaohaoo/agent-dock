import { useEffect, useRef, useState } from "react";
import { ArrowLeft, RefreshCw } from "lucide-react";
import { api, errorMessage, type Prompt, type PromptWriteRequest, type ToolId } from "../api";
import { PromptForm } from "./prompt-form";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent } from "./ui/card";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

type PromptReadState = { status: "loading" } | { status: "failed"; message: string } | { status: "loaded"; prompt: Prompt };
const promptIDPattern = /^[\da-f]{8}-[\da-f]{4}-[\da-f]{4}-[\da-f]{4}-[\da-f]{12}$/i;

export function PromptEditorPage({ promptID, connected, busy, toolOptionList, onBusyChange, onDirty, onLeave, onBack, onSaved }: {
  promptID?: string;
  connected: boolean;
  busy: boolean;
  toolOptionList: Array<{ toolId: ToolId; label: string }>;
  onBusyChange: (value: boolean) => void;
  onDirty: (value: boolean) => void;
  onLeave: (action: () => void) => void;
  onBack: () => void;
  onSaved: (prompt: Prompt) => void;
}) {
  const [readState, setReadState] = useState<PromptReadState>({ status: "loading" });
  const [reloadVersion, setReloadVersion] = useState(0);
  const [saveError, setSaveError] = useState("");
  const saveRequestRef = useRef<PromptWriteRequest | undefined>(undefined);
  const savingRef = useRef(false);
  const mountedRef = useRef(false);
  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  useEffect(() => {
    let current = true;
    setReadState({ status: "loading" });
    if (!connected || !promptID) return () => { current = false; };
    if (!promptIDPattern.test(promptID) || promptID.replace(/[0-]/g, "") === "") {
      setReadState({ status: "failed", message: "Prompt ID 无效，请从列表选择文件。" });
      return () => { current = false; };
    }
    void (async () => {
      try {
        const prompt = await api.prompt(promptID);
        if (prompt.promptId.toLowerCase() !== promptID.toLowerCase()) throw new Error("返回的 Prompt 与当前地址不一致，请重新加载。");
        if (current) setReadState({ status: "loaded", prompt });
      } catch (error) { if (current) setReadState({ status: "failed", message: errorMessage(error) }); }
    })();
    return () => { current = false; };
  }, [connected, promptID, reloadVersion]);
  const reload = () => onLeave(() => {
    saveRequestRef.current = undefined;
    setSaveError("");
    setReloadVersion(value => value + 1);
  });
  const save = async (name: string, promptType: string, content: string, enabled: boolean, bindingPatchList: PromptWriteRequest["bindingPatchList"]) => {
    if (!connected || busy || savingRef.current || (promptID && readState.status !== "loaded")) return;
    const prompt = promptID && readState.status === "loaded" ? readState.prompt : undefined;
    let request: PromptWriteRequest = { operationId: saveRequestRef.current?.operationId ?? crypto.randomUUID(), promptId: prompt?.promptId, expectedRevision: prompt?.revision ?? 0, name, promptType, content, enabled, bindingPatchList, confirm: true };
    // 正文及绑定不变时沿用原收据；响应丢失后的重试不会重复新增或追加版本。
    if (saveRequestRef.current && JSON.stringify(request) !== JSON.stringify(saveRequestRef.current)) request = { ...request, operationId: crypto.randomUUID() };
    saveRequestRef.current = request;
    savingRef.current = true; onBusyChange(true); setSaveError("");
    try {
      const saved = await api.savePrompt(request);
      if (!promptIDPattern.test(saved.promptId) || saved.promptId.replace(/[0-]/g, "") === "" || (prompt && saved.promptId.toLowerCase() !== prompt.promptId.toLowerCase())) throw new Error("保存结果的 Prompt 归属无效，请按原操作重试。");
      if (mountedRef.current) onSaved(saved);
    } catch (error) { if (mountedRef.current) setSaveError(errorMessage(error)); }
    finally { savingRef.current = false; if (mountedRef.current) onBusyChange(false); }
  };
  const prompt = promptID && readState.status === "loaded" ? readState.prompt : undefined;
  return <div className="space-y-5">
    <div className="flex flex-wrap items-start justify-between gap-4">
      <div><h2 className="text-2xl font-semibold">{promptID ? "编辑 Prompt" : "新增 Prompt"}</h2><p className="mt-2 max-w-2xl text-sm leading-6 text-muted-foreground">编辑正文与工具绑定；保存后通过工具同步页面发布到指令文件。</p></div>
      <div className="flex flex-wrap items-center gap-2">{prompt && <Badge variant="outline">版本 {prompt.revision}</Badge>}<Button variant="outline" className="min-h-11" disabled={busy} onClick={onBack}><ArrowLeft size={16} aria-hidden="true" />返回 Prompt</Button>{promptID && <Button variant="outline" className="min-h-11" disabled={!connected || busy || readState.status === "loading"} onClick={reload}><RefreshCw size={16} aria-hidden="true" />重新加载</Button>}</div>
    </div>
    {!connected ? <p role="status" className="text-sm text-muted-foreground">连接本地数据库后编辑 Prompt。</p> : promptID && readState.status === "loading" ? <p role="status" className="text-sm text-muted-foreground">正在加载 Prompt…</p> : promptID && readState.status === "failed" ? <Alert variant="destructive"><AlertTitle>Prompt 读取失败</AlertTitle><AlertDescription><p className="wrap-anywhere">{readState.message}</p><p className="mt-2">可以重新加载，或返回列表选择其他文件。</p></AlertDescription></Alert> : <>
      {saveError && <Alert variant="destructive"><AlertTitle>保存未确认</AlertTitle><AlertDescription><p className="wrap-anywhere">{saveError}</p><p className="mt-2">草稿已保留。相同请求可按原操作再次保存；版本冲突时可重新加载最新正文与绑定。</p><p className="mt-2 break-all font-mono text-xs">操作 ID：{saveRequestRef.current?.operationId}</p></AlertDescription></Alert>}
      <Card><CardContent><PromptForm key={`${promptID ?? "new"}:${reloadVersion}`} prompt={prompt} toolOptionList={toolOptionList} busy={busy} onDirty={onDirty} onSave={(name, promptType, content, enabled, bindingPatchList) => void save(name, promptType, content, enabled, bindingPatchList)} onClose={onBack} /></CardContent></Card>
    </>}
  </div>;
}
