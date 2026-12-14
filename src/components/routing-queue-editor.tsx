import { useEffect, useRef, useState } from "react";
import { ArrowDown, ArrowUp } from "lucide-react";
import { api, errorMessage } from "../api";
import type { Provider, RoutingConfig, RoutingQueueMember, RoutingQueueView, RoutingQueueWriteRequest, ToolBinding } from "../api";
import { Button } from "./ui/button";
import { Checkbox } from "./ui/checkbox";
import { Dialog } from "./ui/dialog";
import { Input } from "./ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

interface RoutingQueueEditorProps {
  config: RoutingConfig;
  busy: boolean;
  onBusyChange: (isBusy: boolean) => void;
  onDirty: (isDirty: boolean) => void;
  onSaved: (config: RoutingConfig) => void;
  onNotice: (message: string) => void;
}

function canEnable(provider: Provider) {
  return provider.enabled && provider.routeEligibility === "allowed" && provider.verificationState === "verified";
}

export function RoutingQueueEditor({ config, busy, onBusyChange, onDirty, onSaved, onNotice }: RoutingQueueEditorProps) {
  const [saved, setSaved] = useState<RoutingQueueView>();
  const [binding, setBinding] = useState<ToolBinding>();
  const [memberList, setMemberList] = useState<RoutingQueueMember[]>([]);
  const [providerList, setProviderList] = useState<Provider[]>([]);
  const [query, setQuery] = useState("");
  const [nextCursor, setNextCursor] = useState<string | null>();
  const [isLoading, setIsLoading] = useState(true);
  const [isSearching, setIsSearching] = useState(false);
  const [failure, setFailure] = useState("");
  const [confirmation, setConfirmation] = useState<{ title: string; action: () => void }>();
  const pendingRequestRef = useRef<RoutingQueueWriteRequest | undefined>(undefined);
  const searchGenerationRef = useRef(0);
  const requestIDRef = useRef(0);
  const isDirty = saved !== undefined && JSON.stringify(saved.memberList) !== JSON.stringify(memberList);
  useEffect(() => { onDirty(isDirty); }, [isDirty, onDirty]);
  useEffect(() => () => onDirty(false), [onDirty]);

  const loadQueue = async () => {
    const requestID = requestIDRef.current + 1;
    requestIDRef.current = requestID;
    setIsLoading(true); setFailure("");
    try {
      const [view, nextBinding] = await Promise.all([api.routingQueue(config.toolId), api.toolBinding(config.toolId).catch(() => undefined)]);
      if (requestID !== requestIDRef.current) return;
      setSaved(view); setMemberList(view.memberList); pendingRequestRef.current = undefined;
      setBinding(nextBinding);
    } catch (error) {
      if (requestID === requestIDRef.current) setFailure(errorMessage(error));
    }
    finally {
      if (requestID === requestIDRef.current) setIsLoading(false);
    }
  };
  useEffect(() => {
    void loadQueue();
    return () => { requestIDRef.current += 1; };
  }, [config.toolId]);

  useEffect(() => {
    const generation = ++searchGenerationRef.current;
    setIsSearching(true); setNextCursor(undefined);
    const timer = window.setTimeout(() => {
      void (async () => {
        try {
          const page = await api.providers(query);
          if (generation === searchGenerationRef.current) { setProviderList(page.items); setNextCursor(page.nextCursor); }
        } catch (error) { if (generation === searchGenerationRef.current) setFailure(errorMessage(error)); }
        finally { if (generation === searchGenerationRef.current) setIsSearching(false); }
      })();
    }, 300);
    return () => { window.clearTimeout(timer); searchGenerationRef.current++; };
  }, [query]);

  const updateMembers = (nextList: RoutingQueueMember[]) => {
    pendingRequestRef.current = undefined; setMemberList(nextList);
  };
  const move = (index: number, offset: number) => {
    const nextList = [...memberList];
    [nextList[index], nextList[index + offset]] = [nextList[index + offset], nextList[index]];
    updateMembers(nextList);
  };
  const submit = async () => {
    if (!saved) return;
    const requestID = requestIDRef.current + 1;
    requestIDRef.current = requestID;
    onBusyChange(true); setFailure("");
    const request = pendingRequestRef.current ?? {
      operationId: crypto.randomUUID(), toolId: config.toolId, expectedRevision: saved.config.revision,
      memberList: memberList.map((member) => ({ providerId: member.provider.providerId, expectedProviderRevision: member.provider.revision, enabled: member.enabled })),
      confirm: true,
    };
    pendingRequestRef.current = request;
    try {
      const view = await api.saveRoutingQueue(request);
      if (requestID !== requestIDRef.current) return;
      setSaved(view); setMemberList(view.memberList); pendingRequestRef.current = undefined;
      onDirty(false); onSaved(view.config); onNotice("故障转移队列已保存，后续请求将使用新顺序。");
    } catch (error) {
      if (requestID === requestIDRef.current) setFailure(errorMessage(error));
    }
    finally {
      if (requestID === requestIDRef.current) onBusyChange(false);
    }
  };
  const switchProvider = async (providerId: string) => {
    if (!binding || !providerId || (binding.mode !== "routing" && binding.mode !== "aggregation")) return;
    const requestID = requestIDRef.current + 1;
    requestIDRef.current = requestID;
    onBusyChange(true); setFailure("");
    try {
      await api.routingSwitchProvider({ operationId: crypto.randomUUID(), toolId: config.toolId, expectedRevision: binding.revision, expectedFileHashes: [], intent: { kind: "set_provider", providerId }, confirm: true });
      const nextBinding = await api.toolBinding(config.toolId);
      if (requestID !== requestIDRef.current) return;
      setBinding(nextBinding);
      onNotice("当前路由 Provider 已切换。" );
    } catch (error) {
      if (requestID === requestIDRef.current) setFailure(errorMessage(error));
    }
    finally {
      if (requestID === requestIDRef.current) onBusyChange(false);
    }
  };
  const isDisabled = busy || isLoading;
  return <Card className="mt-5 max-w-3xl">
    <CardHeader><CardTitle>Provider 故障转移队列</CardTitle><CardDescription>按从上到下的顺序选择可用成员。新增成员默认禁用，路由资格核实通过后才能启用。聚合成员单独管理。</CardDescription></CardHeader><CardContent>
    {failure && <Alert variant="destructive" className="mt-3"><AlertTitle>故障转移队列操作失败</AlertTitle><AlertDescription className="break-words">{failure}</AlertDescription></Alert>}
    <div className="my-4 flex flex-wrap gap-2">
      <Button variant="outline" disabled={isDisabled || !saved} onClick={() => updateMembers(memberList.map((member) => ({ ...member, enabled: canEnable(member.provider) })))}>启用全部合格成员</Button>
      <Button variant="outline" disabled={isDisabled || !saved} onClick={() => updateMembers(memberList.map((member) => ({ ...member, enabled: false })))}>全部禁用</Button>
      <Button variant="outline" disabled={isDisabled} onClick={() => isDirty ? setConfirmation({ title: "重新加载会丢弃未保存的队列修改", action: () => { void loadQueue(); } }) : void loadQueue()}>重新加载</Button>
    </div>
    {binding && (binding.mode === "routing" || binding.mode === "aggregation") && <label htmlFor="routing-default-provider" className="mb-4 block text-sm">当前默认 Provider<Select value={binding.routeProviderId ?? "__none__"} disabled={isDisabled || isDirty} onValueChange={(value) => { if (value !== "__none__") void switchProvider(value); }}><SelectTrigger id="routing-default-provider" className="mt-2 min-h-11 w-full"><SelectValue placeholder="未选择" /></SelectTrigger><SelectContent><SelectItem value="__none__">未选择</SelectItem>{memberList.filter((member) => member.enabled && canEnable(member.provider)).map((member) => <SelectItem key={member.provider.providerId} value={member.provider.providerId}>{member.provider.name}</SelectItem>)}</SelectContent></Select><span className="mt-1 block text-xs text-muted-foreground">{isDirty ? "请先保存或重新加载队列草稿，再切换默认 Provider。" : "切换只更新 Agent Dock 内部路由状态，原生工具配置仍受版本契约门禁。"}</span></label>}
    {isLoading ? <p role="status" className="text-sm text-muted-foreground">正在读取队列…</p> : <ol className="space-y-2">{memberList.map((member, index) => <li key={member.provider.providerId} className="flex flex-wrap items-center gap-3 rounded-md border p-3">
      <span className="text-xs text-muted-foreground">{index + 1}</span>
      <label htmlFor={`routing-member-enabled-${member.provider.providerId}`} className="flex min-h-11 min-w-0 flex-1 items-center gap-2 text-sm"><Checkbox id={`routing-member-enabled-${member.provider.providerId}`} checked={member.enabled} disabled={isDisabled || (!member.enabled && !canEnable(member.provider))} onCheckedChange={(isChecked) => updateMembers(memberList.map((entry) => entry.provider.providerId === member.provider.providerId ? { ...entry, enabled: isChecked === true } : entry))} /><span className="break-all">{member.provider.name}<span className="mt-1 block text-xs text-muted-foreground">{member.provider.protocol} · {canEnable(member.provider) ? "路由资格已核实" : "路由资格未通过"} · {member.provider.models.join(", ")}</span></span></label>
      <Button variant="ghost" aria-label={"上移 " + member.provider.name} disabled={isDisabled || index === 0} onClick={() => move(index, -1)}><ArrowUp size={14} /></Button>
      <Button variant="ghost" aria-label={"下移 " + member.provider.name} disabled={isDisabled || index === memberList.length - 1} onClick={() => move(index, 1)}><ArrowDown size={14} /></Button>
      <Button variant="ghost" disabled={isDisabled} onClick={() => setConfirmation({ title: "从队列移除 " + member.provider.name + "？保存后生效", action: () => updateMembers(memberList.filter((entry) => entry.provider.providerId !== member.provider.providerId)) })}>移除</Button>
    </li>)}</ol>}
    {!isLoading && saved && !memberList.length && <p className="text-sm text-muted-foreground">队列为空，Routing 模式将没有可选成员。</p>}
    <div className="mt-5 border-t pt-4">
      <label htmlFor="routing-provider-search" className="text-sm">添加 Provider<Input id="routing-provider-search" className="mt-2" placeholder="搜索名称、模型或地址" maxLength={200} value={query} disabled={isDisabled} onChange={(event) => setQuery(event.target.value)} /></label>
      <div className="mt-2 max-h-52 space-y-1 overflow-y-auto">{providerList.filter((provider) => !memberList.some((member) => member.provider.providerId === provider.providerId)).map((provider) => <div key={provider.providerId} className="flex items-center justify-between gap-3 p-2 text-sm"><span className="break-all">{provider.name}<span className="ml-2 text-xs text-muted-foreground">{canEnable(provider) ? "可启用" : "待核实"}</span></span><Button variant="outline" disabled={isDisabled || isSearching || !saved || memberList.length >= 200} onClick={() => updateMembers([...memberList, { provider, enabled: false, revision: 0 }])}>添加</Button></div>)}</div>
      {isSearching && <p role="status" className="text-xs text-muted-foreground">正在查询 Provider…</p>}
      {nextCursor && <Button variant="ghost" disabled={isDisabled || isSearching} onClick={() => {
        const generation = searchGenerationRef.current; setIsSearching(true);
        void (async () => {
          try {
            const page = await api.providers(query, nextCursor);
            if (generation === searchGenerationRef.current) { setProviderList((oldList) => [...oldList, ...page.items.filter((provider) => !oldList.some((old) => old.providerId === provider.providerId))]); setNextCursor(page.nextCursor); }
          } catch (error) { if (generation === searchGenerationRef.current) setFailure(errorMessage(error)); }
          finally { if (generation === searchGenerationRef.current) setIsSearching(false); }
        })();
      }}>加载更多 Provider</Button>}
    </div>
    <Button className="mt-4" disabled={isDisabled || !isDirty} onClick={() => {
      const hasRemoval = saved?.memberList.some((member) => !memberList.some((entry) => entry.provider.providerId === member.provider.providerId));
      if (hasRemoval) setConfirmation({ title: "保存队列并移除已删除的成员？", action: () => { void submit(); } });
      else void submit();
    }}>保存队列</Button>
    {confirmation && <Dialog title={confirmation.title} onClose={() => setConfirmation(undefined)}><div className="flex justify-end gap-2"><Button variant="outline" onClick={() => setConfirmation(undefined)}>取消</Button><Button onClick={() => { const action = confirmation.action; setConfirmation(undefined); action(); }}>确认</Button></div></Dialog>}
  </CardContent></Card>;
}
