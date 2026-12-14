import { useEffect, useRef, useState } from "react";
import { ArrowLeft, RefreshCw } from "lucide-react";
import { api, errorMessage, type Mcp, type McpConfig, type McpWriteRequest, type ToolId } from "../api";
import { McpForm } from "./mcp-form";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent } from "./ui/card";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

type McpReadState = { status: "loading" } | { status: "failed"; message: string } | { status: "loaded"; mcp: Mcp };
const mcpIDPattern = /^[\da-f]{8}-[\da-f]{4}-[\da-f]{4}-[\da-f]{4}-[\da-f]{12}$/i;

export function McpEditorPage({ mcpID, connected, busy, toolOptionList, onBusyChange, onDirty, onLeave, onBack, onSaved }: {
  mcpID?: string;
  connected: boolean;
  busy: boolean;
  toolOptionList: Array<{ toolId: ToolId; label: string }>;
  onBusyChange: (value: boolean) => void;
  onDirty: (value: boolean) => void;
  onLeave: (action: () => void) => void;
  onBack: () => void;
  onSaved: (mcp: Mcp) => void;
}) {
  const [readState, setReadState] = useState<McpReadState>({ status: "loading" });
  const [reloadVersion, setReloadVersion] = useState(0);
  const [saveError, setSaveError] = useState("");
  const saveRequestRef = useRef<McpWriteRequest | undefined>(undefined);
  const savingRef = useRef(false);
  const mountedRef = useRef(false);
  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  useEffect(() => {
    let current = true;
    setReadState({ status: "loading" });
    if (!connected || !mcpID) return () => { current = false; };
    if (!mcpIDPattern.test(mcpID) || mcpID.replace(/[0-]/g, "") === "") {
      setReadState({ status: "failed", message: "MCP ID 无效，请从列表选择服务。" });
      return () => { current = false; };
    }
    void (async () => {
      try {
        const mcp = await api.mcp(mcpID);
        if (mcp.mcpId.toLowerCase() !== mcpID.toLowerCase()) throw new Error("返回的 MCP 与当前地址不一致，请重新加载。");
        if (current) setReadState({ status: "loaded", mcp });
      } catch (error) { if (current) setReadState({ status: "failed", message: errorMessage(error) }); }
    })();
    return () => { current = false; };
  }, [connected, mcpID, reloadVersion]);
  const reload = () => onLeave(() => {
    saveRequestRef.current = undefined;
    setSaveError("");
    setReloadVersion(value => value + 1);
  });
  const save = async (config: McpConfig, name: string, description: string, bindingPatchList: McpWriteRequest["bindingPatchList"]) => {
    if (!connected || busy || savingRef.current || (mcpID && readState.status !== "loaded")) return;
    const mcp = mcpID && readState.status === "loaded" ? readState.mcp : undefined;
    let request: McpWriteRequest = { operationId: saveRequestRef.current?.operationId ?? crypto.randomUUID(), mcpId: mcp?.mcpId, expectedRevision: mcp?.revision ?? 0, name, description: description || null, config, bindingPatchList, confirm: true };
    // 响应丢失后，原请求重用收据；配置或绑定版本改变才生成新操作 ID。
    if (saveRequestRef.current && JSON.stringify(request) !== JSON.stringify(saveRequestRef.current)) request = { ...request, operationId: crypto.randomUUID() };
    saveRequestRef.current = request;
    savingRef.current = true; onBusyChange(true); setSaveError("");
    try {
      const saved = await api.saveMcp(request);
      if (!mcpIDPattern.test(saved.mcpId) || saved.mcpId.replace(/[0-]/g, "") === "" || (mcp && saved.mcpId.toLowerCase() !== mcp.mcpId.toLowerCase())) throw new Error("保存结果的 MCP 归属无效，请按原操作重试。");
      if (mountedRef.current) onSaved(saved);
    } catch (error) { if (mountedRef.current) setSaveError(errorMessage(error)); }
    finally { savingRef.current = false; if (mountedRef.current) onBusyChange(false); }
  };
  const mcp = mcpID && readState.status === "loaded" ? readState.mcp : undefined;
  return <div className="space-y-5">
    <div className="flex flex-wrap items-start justify-between gap-4">
      <div><h2 className="text-2xl font-semibold">{mcpID ? "编辑 MCP" : "新增 MCP"}</h2><p className="mt-2 max-w-2xl text-sm leading-6 text-muted-foreground">保存服务配置、凭据槽位声明和工具绑定；原生文件通过工具同步页面发布。</p></div>
      <div className="flex flex-wrap items-center gap-2">{mcp && <Badge variant="outline">版本 {mcp.revision}</Badge>}<Button variant="outline" className="min-h-11" disabled={busy} onClick={onBack}><ArrowLeft size={16} aria-hidden="true" />返回 MCP</Button>{mcpID && <Button variant="outline" className="min-h-11" disabled={!connected || busy || readState.status === "loading"} onClick={reload}><RefreshCw size={16} aria-hidden="true" />重新加载</Button>}</div>
    </div>
    {!connected ? <p role="status" className="text-sm text-muted-foreground">连接本地数据库后编辑 MCP。</p> : mcpID && readState.status === "loading" ? <p role="status" className="text-sm text-muted-foreground">正在加载 MCP…</p> : mcpID && readState.status === "failed" ? <Alert variant="destructive"><AlertTitle>MCP 读取失败</AlertTitle><AlertDescription><p className="wrap-anywhere">{readState.message}</p><p className="mt-2">可以重新加载，或返回列表选择其他服务。</p></AlertDescription></Alert> : <>
      {saveError && <Alert variant="destructive"><AlertTitle>保存未确认</AlertTitle><AlertDescription><p className="wrap-anywhere">{saveError}</p><p className="mt-2">草稿已保留。相同请求可按原操作再次保存；版本冲突时可重新加载最新配置。</p><p className="mt-2 break-all font-mono text-xs">操作 ID：{saveRequestRef.current?.operationId}</p></AlertDescription></Alert>}
      <Card><CardContent><McpForm key={`${mcpID ?? "new"}:${reloadVersion}`} mcp={mcp} toolOptionList={toolOptionList} busy={busy} onDirty={onDirty} onSave={(config, name, description, bindingPatchList) => void save(config, name, description, bindingPatchList)} onClose={onBack} /></CardContent></Card>
    </>}
  </div>;
}
