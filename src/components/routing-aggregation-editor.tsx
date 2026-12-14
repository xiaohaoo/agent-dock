import { useEffect, useMemo, useRef, useState } from "react";
import type { Provider, RoutingAggregationView, RoutingQueueMember, ToolId } from "../api";
import { api, errorMessage } from "../api";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Checkbox } from "./ui/checkbox";
import { Dialog } from "./ui/dialog";
import { Input } from "./ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";

type AggregationMemberDraft = RoutingQueueMember;
type AggregationRequest = {
  operationId: string;
  toolId: ToolId;
  expectedRevision: number;
  expectedBindingRevision: number | null;
  memberList: Array<{ providerId: string; expectedProviderRevision: number; enabled: boolean }>;
  defaultProviderId: string | null;
  confirm: boolean;
};

const toolLabelMap: Record<"claude_code" | "codex", string> = { claude_code: "Claude Code", codex: "Codex" };

function canEnable(provider: Provider) {
  return provider.enabled && provider.verificationState === "verified" && provider.routeEligibility === "allowed";
}

export function RoutingAggregationEditor({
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
  onDirty: (dirty: boolean) => void;
  onNotice: (message: string) => void;
}) {
  const [saved, setSaved] = useState<RoutingAggregationView>();
  const [memberList, setMemberList] = useState<AggregationMemberDraft[]>([]);
  const [defaultProviderId, setDefaultProviderId] = useState("");
  const [query, setQuery] = useState("");
  const [isLoading, setIsLoading] = useState(true);
  const [isSearching, setIsSearching] = useState(false);
  const [failure, setFailure] = useState("");
  const [confirmation, setConfirmation] = useState<{ title: string; action: () => void }>();
  const [providerSearchList, setProviderSearchList] = useState<Provider[]>(providerList);
  const requestIdRef = useRef(0);
  const pendingRequestRef = useRef<AggregationRequest | undefined>(undefined);

  const baseline = useMemo(() => JSON.stringify({ memberList: saved?.memberList.map((item) => [item.provider.providerId, item.enabled]) ?? [], defaultProviderId: saved?.defaultProviderId ?? "" }), [saved]);
  const draftSignature = JSON.stringify({ memberList: memberList.map((item) => [item.provider.providerId, item.enabled]), defaultProviderId });
  const isDirty = Boolean(saved) && draftSignature !== baseline;

  useEffect(() => {
    onDirty(isDirty);
    return () => onDirty(false);
  }, [isDirty, onDirty]);

  useEffect(() => {
    setProviderSearchList(providerList);
  }, [providerList]);

  const load = async () => {
    const requestId = requestIdRef.current + 1;
    requestIdRef.current = requestId;
    setIsLoading(true);
    try {
      const view = await api.routingAggregation(toolId as "claude_code" | "codex");
      if (requestId !== requestIdRef.current) return;
      setSaved(view);
      setMemberList(view.memberList);
      setDefaultProviderId(view.defaultProviderId ?? "");
      pendingRequestRef.current = undefined;
      setFailure("");
    } catch (error) {
      if (requestId === requestIdRef.current) setFailure(errorMessage(error));
    } finally {
      if (requestId === requestIdRef.current) setIsLoading(false);
    }
  };

  useEffect(() => {
    void load();
    return () => { requestIdRef.current += 1; };
  }, [toolId]);

  const changeDraft = (action: () => void) => {
    if (isDirty) setConfirmation({ title: "丢弃未保存的聚合成员修改？", action });
    else action();
  };

  const updateMembers = (nextList: AggregationMemberDraft[]) => {
    pendingRequestRef.current = undefined;
    setMemberList(nextList);
    if (defaultProviderId && !nextList.some((item) => item.provider.providerId === defaultProviderId && item.enabled)) setDefaultProviderId("");
  };

  const buildRequest = (): AggregationRequest => ({
    operationId: pendingRequestRef.current?.operationId ?? crypto.randomUUID(),
    toolId,
    expectedRevision: saved?.config.revision ?? 0,
    expectedBindingRevision: saved?.bindingRevision ?? null,
    memberList: memberList.map((item) => ({ providerId: item.provider.providerId, expectedProviderRevision: item.provider.revision, enabled: item.enabled })),
    defaultProviderId: defaultProviderId || null,
    confirm: true,
  });

  const submit = async () => {
    if (!saved || !defaultProviderId || !memberList.some((item) => item.enabled)) {
      onNotice("请至少启用一个已核实成员，并选择默认 Provider。");
      return;
    }
    const request = pendingRequestRef.current ?? buildRequest();
    pendingRequestRef.current = request;
    const requestId = requestIdRef.current + 1;
    requestIdRef.current = requestId;
    onBusyChange(true);
    setFailure("");
    try {
      const view = await api.saveRoutingAggregation(request);
      if (requestId !== requestIdRef.current) return;
      setSaved(view);
      setMemberList(view.memberList);
      setDefaultProviderId(view.defaultProviderId ?? "");
      pendingRequestRef.current = undefined;
      onDirty(false);
      onNotice("聚合成员和默认 Provider 已保存；原生工具投影仍按版本契约处理。");
    } catch (error) {
      if (requestId === requestIdRef.current) setFailure(errorMessage(error));
    } finally {
      if (requestId === requestIdRef.current) onBusyChange(false);
    }
  };

  const searchProviders = async () => {
    setIsSearching(true);
    try {
      const page = await api.providers(query);
      setProviderSearchList(page.items);
    } catch (error) {
      setFailure(errorMessage(error));
    } finally {
      setIsSearching(false);
    }
  };

  const availableProviderList = providerSearchList.filter((provider) => !memberList.some((member) => member.provider.providerId === provider.providerId));
  const isAggregationTool = toolId === "claude_code" || toolId === "codex";
  const modelMap = new Map<string, string[]>();
  memberList.filter((item) => item.enabled && canEnable(item.provider)).forEach((item) => {
    item.provider.models.forEach((modelId) => {
      const providerNameList = modelMap.get(modelId) ?? [];
      if (!providerNameList.includes(item.provider.name)) providerNameList.push(item.provider.name);
      modelMap.set(modelId, providerNameList);
    });
  });
  const modelPreviewList = Array.from(modelMap.entries()).sort(([left], [right]) => left.localeCompare(right));

  return <Card className="mt-5 border-primary/20">
    <CardHeader>
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div><CardTitle>模型聚合成员</CardTitle><CardDescription className="mt-1">管理 {toolLabelMap[toolId as "claude_code" | "codex"] ?? toolId} 的内部聚合成员。原始模型只属于默认 Provider，别名映射在同一工作区维护。</CardDescription></div>
        <Badge variant={saved?.mode === "aggregation" ? "default" : "secondary"}>{saved?.mode === "aggregation" ? "聚合已启用" : "内部模式未启用"}</Badge>
      </div>
    </CardHeader>
    <CardContent className="space-y-5">
      {!isAggregationTool && <Alert variant="destructive"><AlertTitle>当前工具不支持聚合成员管理</AlertTitle><AlertDescription>请返回路由页选择 Claude Code 或 Codex。</AlertDescription></Alert>}
      {failure && <Alert variant="destructive"><AlertTitle>聚合成员读取或保存失败</AlertTitle><AlertDescription className="break-words">{failure}</AlertDescription></Alert>}
      {isLoading ? <p role="status" className="text-sm text-muted-foreground">正在读取聚合成员…</p> : <>
        <section aria-labelledby="aggregation-default-heading" className="rounded-lg border bg-muted/20 p-4">
          <div className="flex flex-wrap items-center justify-between gap-2"><div><h3 id="aggregation-default-heading" className="text-sm font-medium">默认 Provider</h3><p className="mt-1 text-xs text-muted-foreground">无别名的原始模型请求只会发送到这里；默认项失效时请求会明确失败。</p></div><Badge variant="outline">配置版本 {saved?.config.revision ?? 0}</Badge></div>
          <Select value={defaultProviderId || "__none__"} disabled={busy || !memberList.some((item) => item.enabled)} onValueChange={(value) => setDefaultProviderId(value === "__none__" ? "" : value)}>
            <SelectTrigger aria-label="聚合默认 Provider" className="mt-3 min-h-11"><SelectValue placeholder="选择默认 Provider" /></SelectTrigger>
            <SelectContent><SelectItem value="__none__">未选择</SelectItem>{memberList.filter((item) => item.enabled && canEnable(item.provider)).map((item) => <SelectItem key={item.provider.providerId} value={item.provider.providerId}>{item.provider.name}</SelectItem>)}</SelectContent>
          </Select>
        </section>
        <section aria-labelledby="aggregation-model-heading" className="rounded-lg border p-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div><h3 id="aggregation-model-heading" className="text-sm font-medium">内部模型目录预览</h3><p className="mt-1 text-xs text-muted-foreground">合并已启用成员的模型 ID，原始模型仍归默认 Provider；此列表仅代表 Agent Dock 内部数据，不表示原生工具已接管。</p></div>
            <Badge variant="outline">{modelPreviewList.length} 个模型</Badge>
          </div>
          {modelPreviewList.length ? <div className="mt-3 max-h-64 overflow-auto rounded-md border" role="list" aria-label="内部模型目录">
            {modelPreviewList.map(([modelId, providerNameList]) => <div key={modelId} role="listitem" className="flex flex-wrap items-center justify-between gap-2 border-b px-3 py-2 text-sm last:border-b-0"><span className="min-w-0 break-all font-mono text-xs">{modelId}</span><span className="flex items-center gap-2 text-xs text-muted-foreground"><span>{providerNameList.join("、")}</span>{providerNameList.length > 1 && <Badge variant="secondary">多成员</Badge>}</span></div>)}
          </div> : <p className="mt-3 rounded-md border border-dashed px-3 py-5 text-center text-xs text-muted-foreground">暂无可展示的已启用模型。请先启用通过资格核实的成员。</p>}
        </section>
        <section aria-labelledby="aggregation-member-heading">
          <div className="flex items-center justify-between gap-2"><div><h3 id="aggregation-member-heading" className="text-sm font-medium">成员列表</h3><p className="mt-1 text-xs text-muted-foreground">只有启用、已核实且通过路由资格检查的 Provider 才能启用。</p></div><span className="text-xs text-muted-foreground">{memberList.length}/200</span></div>
          <div className="mt-3 divide-y rounded-lg border">{memberList.map((item) => <div key={item.provider.providerId} className="flex flex-wrap items-center gap-3 px-3 py-3">
            <Checkbox id={`aggregation-member-${item.provider.providerId}`} checked={item.enabled} disabled={busy || (!item.enabled && !canEnable(item.provider))} onCheckedChange={(checked) => updateMembers(memberList.map((entry) => entry.provider.providerId === item.provider.providerId ? { ...entry, enabled: checked === true } : entry))} />
            <label htmlFor={`aggregation-member-${item.provider.providerId}`} className="min-w-0 flex-1 cursor-pointer text-sm"><span className="break-all font-medium">{item.provider.name}</span><span className="mt-1 block break-all text-xs text-muted-foreground">{item.provider.protocol} · {item.provider.models.join(", ") || "暂无模型"} · {canEnable(item.provider) ? "可启用" : "资格待核实"}</span></label>
            {defaultProviderId === item.provider.providerId && item.enabled && <Badge variant="outline">默认</Badge>}
            <Button variant="ghost" disabled={busy} onClick={() => setConfirmation({ title: `移除 ${item.provider.name}？`, action: () => updateMembers(memberList.filter((entry) => entry.provider.providerId !== item.provider.providerId)) })}>移除</Button>
          </div>)}{!memberList.length && <p className="px-3 py-8 text-center text-sm text-muted-foreground">尚未添加聚合成员。</p>}</div>
        </section>
        <section aria-labelledby="aggregation-add-heading" className="rounded-lg border p-4">
          <h3 id="aggregation-add-heading" className="text-sm font-medium">添加 Provider</h3>
          <div className="mt-3 flex flex-wrap gap-2"><Input aria-label="搜索 Provider" className="min-w-56 flex-1" placeholder="搜索名称、模型或地址" value={query} disabled={busy} onChange={(event) => setQuery(event.target.value)} /><Button variant="outline" disabled={busy || isSearching} onClick={() => void searchProviders()}>{isSearching ? "搜索中…" : "搜索"}</Button></div>
          <div className="mt-3 divide-y rounded-md border">{availableProviderList.map((provider) => <div key={provider.providerId} className="flex items-center justify-between gap-3 px-3 py-2 text-sm"><span className="min-w-0 break-all">{provider.name}<span className="ml-2 text-xs text-muted-foreground">{canEnable(provider) ? "已核实" : "待核实"}</span></span><Button variant="outline" disabled={busy || memberList.length >= 200} onClick={() => updateMembers([...memberList, { provider, enabled: false, revision: provider.revision }])}>添加</Button></div>)}{!availableProviderList.length && <p className="px-3 py-5 text-center text-xs text-muted-foreground">没有可添加的 Provider。</p>}</div>
        </section>
        <div className="flex flex-wrap items-center justify-between gap-3 border-t pt-4"><p role="status" className="text-xs text-muted-foreground">{isDirty ? "有未保存修改。保存前不会改变内部路由。" : "成员修改会通过 CAS 和幂等收据提交。"}</p><div className="flex gap-2"><Button variant="outline" disabled={busy || !isDirty} onClick={() => changeDraft(() => { if (saved) { setMemberList(saved.memberList); setDefaultProviderId(saved.defaultProviderId ?? ""); } })}>放弃修改</Button><Button disabled={busy || !isDirty} onClick={() => void submit()}>保存聚合配置</Button></div></div>
      </>}
    </CardContent>
    {confirmation && <Dialog title={confirmation.title} onClose={() => setConfirmation(undefined)} closeDisabled={busy}><p className="text-sm leading-6 text-muted-foreground">如果该 Provider 仍被别名引用，保存会被拒绝并保留当前数据库状态；请先删除对应别名。</p><div className="mt-6 flex justify-end gap-2"><Button variant="outline" onClick={() => setConfirmation(undefined)}>取消</Button><Button variant="destructive" onClick={() => { const action = confirmation.action; setConfirmation(undefined); action(); }}>确认</Button></div></Dialog>}
  </Card>;
}
