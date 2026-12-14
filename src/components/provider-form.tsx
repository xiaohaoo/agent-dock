import { useEffect, useMemo, useState } from "react";
import { Check } from "lucide-react";
import type { Provider, ProviderPatch } from "../api";
import { Button } from "./ui/button";
import { Checkbox } from "./ui/checkbox";
import { Input } from "./ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Textarea } from "./ui/textarea";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

export const protocolLabelMap = { anthropic_messages: "Anthropic Messages", openai_chat: "OpenAI Chat Completions", openai_responses: "OpenAI Responses", gemini_native: "Gemini Native" };
const blankPatch: ProviderPatch = { name: "", nameZh: "", category: "custom", protocol: "openai_chat", baseUrl: "", authType: "api_key", models: [], enabled: true };

export function ProviderForm({ provider, busy, onDirty, onSave, onClose }: { provider?: Provider; busy: boolean; onDirty: (dirty: boolean) => void; onSave: (patch: ProviderPatch) => void; onClose: () => void }) {
  const initial = useMemo<ProviderPatch>(() => provider ? { name: provider.name, nameZh: provider.nameZh ?? "", category: provider.category, protocol: provider.protocol, baseUrl: provider.baseUrl, authType: provider.authType, models: provider.models, enabled: provider.enabled } : blankPatch, [provider]);
  const [draft, setDraft] = useState(initial);
  const [modelText, setModelText] = useState(initial.models.join("\n"));
  const [validation, setValidation] = useState("");
  const isDirty = JSON.stringify(initial) !== JSON.stringify(draft) || modelText !== initial.models.join("\n");
  const diffList = useMemo(() => {
    const modelList = modelText.split(/[\n,]/).map((value) => value.trim()).filter(Boolean);
    const fieldList: Array<{ label: string; before: string; after: string }> = [
      { label: "名称", before: initial.name, after: draft.name },
      { label: "中文名称", before: initial.nameZh ?? "", after: draft.nameZh ?? "" },
      { label: "Base URL", before: initial.baseUrl, after: draft.baseUrl },
      { label: "协议", before: protocolLabelMap[initial.protocol], after: protocolLabelMap[draft.protocol] },
      { label: "分类", before: initial.category, after: draft.category },
      { label: "认证方式", before: initial.authType, after: draft.authType },
      { label: "模型 ID", before: initial.models.join("\n"), after: modelList.join("\n") },
      { label: "启用状态", before: initial.enabled ? "启用" : "禁用", after: draft.enabled ? "启用" : "禁用" },
    ];
    return fieldList.filter((field) => field.before !== field.after);
  }, [draft, initial, modelText]);
  useEffect(() => { onDirty(isDirty); return () => onDirty(false); }, [isDirty, onDirty]);
  const update = <K extends keyof ProviderPatch>(key: K, value: ProviderPatch[K]) => setDraft((old) => ({ ...old, [key]: value }));
  const selectClass = "mt-1 min-h-11 w-full rounded-md border bg-card px-3 py-2 text-sm";
  return <form aria-describedby={validation ? "provider-form-error" : undefined} onSubmit={(event) => {
    event.preventDefault();
    const modelList = modelText.split(/[\n,]/).map((value) => value.trim()).filter(Boolean);
    if (!draft.name.trim() || !modelList.length) { setValidation("名称和至少一个模型必填。"); return; }
    onSave({ ...draft, models: modelList });
  }}><fieldset disabled={busy} className="grid grid-cols-1 gap-4 sm:grid-cols-2">
    <label htmlFor="provider-name" className="text-sm">名称<Input id="provider-name" autoFocus required maxLength={120} className="mt-1 min-h-11" value={draft.name} onChange={(event) => update("name", event.target.value)} /></label>
    <label htmlFor="provider-name-zh" className="text-sm">中文名称<Input id="provider-name-zh" maxLength={120} className="mt-1 min-h-11" value={draft.nameZh ?? ""} onChange={(event) => update("nameZh", event.target.value)} /></label>
    <div className="col-span-full text-sm"><label htmlFor="provider-base-url">Base URL</label><Input id="provider-base-url" required type="url" maxLength={2048} className="mt-1 min-h-11" value={draft.baseUrl} onChange={(event) => update("baseUrl", event.target.value)} placeholder="https://api.example.com/v1" aria-describedby="provider-base-url-help" /><p id="provider-base-url-help" className="mt-1 text-xs text-muted-foreground">不包含凭据、查询参数或片段。</p></div>
    <label htmlFor="provider-protocol" className="text-sm">协议<Select value={draft.protocol} onValueChange={(value) => { if (value === "anthropic_messages" || value === "openai_chat" || value === "openai_responses" || value === "gemini_native") update("protocol", value); }}><SelectTrigger id="provider-protocol" className={selectClass}><SelectValue /></SelectTrigger><SelectContent>{Object.entries(protocolLabelMap).map(([value, label]) => <SelectItem value={value} key={value}>{label}</SelectItem>)}</SelectContent></Select></label>
    <label htmlFor="provider-category" className="text-sm">分类<Select value={draft.category} onValueChange={(value) => { if (value === "official" || value === "custom" || value === "local" || value === "preset") update("category", value); }}><SelectTrigger id="provider-category" className={selectClass}><SelectValue /></SelectTrigger><SelectContent><SelectItem value="custom">自定义</SelectItem><SelectItem value="official">官方</SelectItem><SelectItem value="local">本地</SelectItem><SelectItem value="preset">预设</SelectItem></SelectContent></Select></label>
    <label htmlFor="provider-auth-type" className="col-span-full text-sm">认证方式<Select value={draft.authType} onValueChange={(value) => { if (value === "api_key" || value === "oauth" || value === "custom_header" || value === "none") update("authType", value); }}><SelectTrigger id="provider-auth-type" className={selectClass}><SelectValue /></SelectTrigger><SelectContent><SelectItem value="api_key">API Key</SelectItem><SelectItem value="oauth">OAuth</SelectItem><SelectItem value="custom_header">自定义 Header</SelectItem><SelectItem value="none">无需认证</SelectItem></SelectContent></Select></label>
    <div className="col-span-full text-sm"><label htmlFor="provider-models">模型 ID</label><Textarea id="provider-models" value={modelText} onChange={(event) => setModelText(event.target.value)} rows={3} className="mt-1 min-h-24 bg-card font-mono text-sm" placeholder="每行一个模型，或用英文逗号分隔" aria-describedby="provider-models-help" /><p id="provider-models-help" className="mt-1 text-xs text-muted-foreground">至少填写一个模型；每行一个模型，或用英文逗号分隔。</p></div>
    <label htmlFor="provider-enabled" className="col-span-full flex min-h-11 items-center gap-2 text-sm"><Checkbox id="provider-enabled" checked={draft.enabled} onCheckedChange={(checked) => update("enabled", checked === true)} />启用连接</label>
  </fieldset>
  {provider && <div className="mt-4 break-all rounded-md bg-muted p-3 text-xs text-foreground">ID: {provider.providerId}<br />revision: {provider.revision} · 路由资格: {provider.routeEligibility}<br />验证状态: {provider.verificationState}</div>}
  {provider && isDirty && <section className="mt-4 rounded-md border border-amber-500/50 bg-amber-500/10 p-3 text-xs" aria-labelledby="provider-diff-heading"><h3 id="provider-diff-heading" className="font-medium">未保存配置差异</h3><div className="mt-2 space-y-2">{diffList.map((field) => <div key={field.label} className="grid gap-1 md:grid-cols-[7rem_1fr_1fr]"><span className="font-medium">{field.label}</span><span className="break-all text-foreground">原值：{field.before || "（空）"}</span><span className="break-all">新值：{field.after || "（空）"}</span></div>)}{!diffList.length && <p className="text-muted-foreground">暂无字段差异。</p>}</div></section>}
  <p className="mt-4 text-xs leading-6 text-muted-foreground">此表单保存连接信息；创建后可在列表中管理系统密钥链凭据。保存不会改写任何工具配置文件。</p>
  {validation && <Alert id="provider-form-error" variant="destructive" className="mt-3"><AlertTitle>Provider 表单校验失败</AlertTitle><AlertDescription className="break-words">{validation}</AlertDescription></Alert>}
  <div className="mt-5 flex justify-end gap-2"><Button type="button" className="min-h-11" variant="outline" disabled={busy} onClick={onClose}>取消</Button><Button type="submit" className="min-h-11" disabled={busy || (Boolean(provider) && !isDirty)}><Check size={16} />{busy ? "保存中…" : "保存"}</Button></div>
  </form>;
}
