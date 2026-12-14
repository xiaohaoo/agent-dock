import { useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import type { Provider, RoutingModelAlias, ToolId } from "../api";
import { api, errorMessage } from "../api";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";
import { Input } from "./ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";

type AliasDraft = { alias: string; providerID: string; modelID: string };
const emptyDraft: AliasDraft = { alias: "", providerID: "", modelID: "" };

export function RoutingAliasEditor({
  toolId,
  providerList,
  busy,
  onBusyChange,
  onDirty,
  onNotice,
}: {
  toolId: ToolId;
  providerList: Provider[];
  busy: boolean;
  onBusyChange: (busy: boolean) => void;
  onDirty: (isDirty: boolean) => void;
  onNotice: (notice: string) => void;
}) {
  const [aliasList, setAliasList] = useState<RoutingModelAlias[]>([]);
  const [alias, setAlias] = useState("");
  const [providerID, setProviderID] = useState("");
  const [modelID, setModelID] = useState("");
  const [editingAlias, setEditingAlias] = useState<string>();
  const [aliasLoadState, setAliasLoadState] = useState<"loading" | "ready" | "error">("loading");
  const [isSuggesting, setIsSuggesting] = useState(false);
  const [initialDraft, setInitialDraft] = useState<AliasDraft>(emptyDraft);
  const [confirmation, setConfirmation] = useState<{ kind: "delete"; item: RoutingModelAlias } | { kind: "discard"; action: () => void }>();
  const requestIDRef = useRef(0);
  const suggestingRef = useRef(false);
  const aggregationProviderList = useMemo(() => providerList.filter((provider) => provider.enabled && provider.verificationState === "verified"), [providerList]);
  const selectedProvider = aggregationProviderList.find((provider) => provider.providerId === providerID);
  const canEditAliases = aliasLoadState === "ready";
  const isDirty = alias !== initialDraft.alias || providerID !== initialDraft.providerID || modelID !== initialDraft.modelID;

  useEffect(() => {
    onDirty(isDirty);
    return () => onDirty(false);
  }, [isDirty, onDirty]);

  const load = async () => {
    const requestID = requestIDRef.current + 1;
    requestIDRef.current = requestID;
    setAliasLoadState("loading");
    try {
      const nextList = await api.routingModelAliases(toolId);
      if (requestID !== requestIDRef.current) return;
      setAliasList(nextList);
      setAliasLoadState("ready");
    }
    catch (error) {
      if (requestID === requestIDRef.current) { setAliasLoadState("error"); onNotice(errorMessage(error)); }
    }
  };
  useEffect(() => {
    void load();
    return () => { requestIDRef.current += 1; };
  }, [toolId]);

  const reset = () => { setAlias(""); setProviderID(""); setModelID(""); setInitialDraft(emptyDraft); setEditingAlias(undefined); };
  const changeDraft = (action: () => void) => {
    if (isDirty) setConfirmation({ kind: "discard", action });
    else action();
  };
  const save = async (event: FormEvent) => {
    event.preventDefault();
    if (busy || !canEditAliases || suggestingRef.current) return;
    const existing = editingAlias ? aliasList.find((item) => item.alias === editingAlias) : undefined;
    if (!alias.trim() || !providerID || !modelID) { onNotice("别名、Provider 和目标模型均必填。"); return; }
    const requestID = requestIDRef.current + 1;
    requestIDRef.current = requestID;
    onBusyChange(true);
    try {
      const saved = await api.saveRoutingModelAlias({ operationId: crypto.randomUUID(), toolId, alias: alias.trim(), providerId: providerID, modelId: modelID, expectedRevision: existing?.revision ?? 0, confirm: true });
      if (requestID !== requestIDRef.current) return;
      setAliasList((items) => existing ? items.map((item) => item.alias === existing.alias ? saved : item) : [...items, saved].sort((left, right) => left.alias.localeCompare(right.alias)));
      reset(); onDirty(false); onNotice("模型别名已保存；路由请求会将别名转换为目标模型。");
    } catch (error) { if (requestID === requestIDRef.current) onNotice(errorMessage(error)); }
    finally { if (requestID === requestIDRef.current) onBusyChange(false); }
  };
  const suggest = async () => {
    if (busy || !canEditAliases || suggestingRef.current || editingAlias || !selectedProvider || !modelID) return;
    suggestingRef.current = true; setIsSuggesting(true); onBusyChange(true);
    const requestID = ++requestIDRef.current;
    try {
      const saved = await api.suggestRoutingModelAlias({ toolId, providerId: selectedProvider.providerId, expectedProviderRevision: selectedProvider.revision, modelId: modelID });
      if (requestID !== requestIDRef.current) return;
      if (saved.toolId !== toolId || saved.providerId !== providerID || saved.modelId !== modelID || typeof saved.alias !== "string" || !saved.alias.length || [...saved.alias].length > 200 || /[\u0000-\u001f\u007f-\u009f]/.test(saved.alias) || typeof saved.isExisting !== "boolean") throw new Error("别名候选归属或格式无效，请重新加载。");
      if (saved.isExisting) onNotice(`该目标已有别名 ${saved.alias}，请在列表中编辑；原映射保持不变。`);
      else { setAlias(saved.alias); onNotice("候选已填入草稿，请确认后添加；保存时会重新检查命名空间冲突。"); }
    } catch (error) { if (requestID === requestIDRef.current) onNotice(errorMessage(error)); }
    finally {
      suggestingRef.current = false;
      if (requestID === requestIDRef.current) { setIsSuggesting(false); onBusyChange(false); }
    }
  };
  const remove = async (item: RoutingModelAlias) => {
    const requestID = requestIDRef.current + 1;
    requestIDRef.current = requestID;
    onBusyChange(true);
    try {
      await api.deleteRoutingModelAlias({ operationId: crypto.randomUUID(), toolId, alias: item.alias, expectedRevision: item.revision, confirm: true });
      if (requestID !== requestIDRef.current) return;
      setAliasList((items) => items.filter((candidate) => candidate.alias !== item.alias));
      if (editingAlias === item.alias) reset();
      onNotice("模型别名已删除。");
    } catch (error) { if (requestID === requestIDRef.current) onNotice(errorMessage(error)); }
    finally { if (requestID === requestIDRef.current) onBusyChange(false); }
  };
  return <Card className="mt-5">
    <CardHeader><CardTitle>模型聚合别名</CardTitle><CardDescription>将工具请求中的稳定别名映射到聚合 Provider 的实际模型。只有已核实且启用的 Provider 才会显示；原生工具配置仍受契约门禁保护。</CardDescription></CardHeader><CardContent>
    <form className="grid gap-3 md:grid-cols-4" onSubmit={save}>
      <label htmlFor="routing-alias-name" className="sr-only">模型别名</label><Input id="routing-alias-name" aria-label="模型别名" maxLength={200} placeholder="例如 ad-provider-model" value={alias} disabled={busy || isSuggesting} onChange={(event) => setAlias(event.target.value)} />
      <label htmlFor="routing-alias-provider" className="sr-only">聚合 Provider</label><Select value={providerID || "__provider__"} disabled={busy} onValueChange={(value) => { setProviderID(value === "__provider__" ? "" : value); setModelID(""); }}><SelectTrigger id="routing-alias-provider" aria-label="聚合 Provider" className="min-h-11"><SelectValue placeholder="选择 Provider" /></SelectTrigger><SelectContent><SelectItem value="__provider__">选择 Provider</SelectItem>{aggregationProviderList.map((provider) => <SelectItem key={provider.providerId} value={provider.providerId}>{provider.name}</SelectItem>)}</SelectContent></Select>
      <label htmlFor="routing-alias-model" className="sr-only">实际模型</label><Select value={modelID || "__model__"} disabled={busy || !selectedProvider} onValueChange={(value) => setModelID(value === "__model__" ? "" : value)}><SelectTrigger id="routing-alias-model" aria-label="实际模型" className="min-h-11"><SelectValue placeholder="选择实际模型" /></SelectTrigger><SelectContent><SelectItem value="__model__">选择实际模型</SelectItem>{selectedProvider?.models.map((model) => <SelectItem key={model} value={model}>{model}</SelectItem>)}</SelectContent></Select>
      <div className="flex gap-2"><Button type="submit" disabled={busy || !canEditAliases}>{editingAlias ? "更新" : "添加"}</Button>{(editingAlias || isDirty) && <Button type="button" variant="outline" disabled={busy} onClick={() => changeDraft(reset)}>取消</Button>}</div>
    </form>
    <div className="mt-3 flex flex-wrap items-center gap-3"><Button type="button" variant="outline" disabled={busy || !canEditAliases || isSuggesting || Boolean(editingAlias) || !selectedProvider || !modelID} onClick={() => void suggest()}>{isSuggesting ? "正在生成…" : "生成别名候选"}</Button><p className="text-xs leading-5 text-muted-foreground">先选择已启用的非默认聚合成员和模型。生成仅填写新建草稿，已保存别名保持原名；默认 Provider 使用原始模型 ID。</p></div>
    <p role="status" className="mt-2 text-xs text-muted-foreground">{isDirty ? "有未保存的模型别名修改。" : ""}</p>
    <div className="mt-4 divide-y rounded-md border">{aliasList.map((item) => <div key={item.alias} className="flex flex-wrap items-center justify-between gap-3 px-3 py-3 text-sm"><div><span className="font-mono font-medium">{item.alias}</span><span className="mx-2 text-muted-foreground">→</span><span>{providerList.find((provider) => provider.providerId === item.providerId)?.name ?? item.providerId}</span><span className="ml-2 font-mono text-xs text-muted-foreground">{item.modelId}</span></div><div className="flex gap-2"><Button variant="ghost" disabled={busy} onClick={() => changeDraft(() => { setEditingAlias(item.alias); setAlias(item.alias); setProviderID(item.providerId); setModelID(item.modelId); setInitialDraft({ alias: item.alias, providerID: item.providerId, modelID: item.modelId }); })}>编辑</Button><Button variant="ghost" className="text-destructive" disabled={busy} onClick={() => setConfirmation({ kind: "delete", item })}>删除</Button></div></div>)}{!aliasList.length && <div className="space-y-3 px-3 py-6 text-center text-sm text-muted-foreground"><p role="status">{aliasLoadState === "loading" ? "正在读取模型别名…" : aliasLoadState === "error" ? "模型别名读取失败，请重试。" : "尚未配置模型别名。"}</p>{aliasLoadState === "error" && <Button type="button" variant="outline" disabled={busy} onClick={() => void load()}>重新读取</Button>}</div>}</div>
    {confirmation && <Dialog title={confirmation.kind === "delete" ? "删除模型别名？" : "丢弃未保存修改？"} onClose={() => setConfirmation(undefined)} closeDisabled={busy}>
      {confirmation.kind === "delete" ? <p className="text-sm leading-6 text-muted-foreground">确认删除 <span className="font-mono text-foreground">{confirmation.item.alias}</span> 到 <span className="font-mono text-foreground">{confirmation.item.modelId}</span> 的映射？删除后使用该别名的请求将不再命中此目标模型。{isDirty && editingAlias === confirmation.item.alias && "当前别名未保存的修改也会被丢弃。"}</p> : <p className="text-sm leading-6 text-muted-foreground">当前模型别名修改尚未保存，继续会丢弃草稿。</p>}
      <div className="mt-6 flex justify-end gap-2"><Button variant="outline" disabled={busy} onClick={() => setConfirmation(undefined)}>取消</Button><Button variant="destructive" disabled={busy} onClick={() => { setConfirmation(undefined); if (confirmation.kind === "delete") void remove(confirmation.item); else confirmation.action(); }}>{confirmation.kind === "delete" ? "确认删除" : "丢弃修改"}</Button></div>
    </Dialog>}
  </CardContent></Card>;
}
