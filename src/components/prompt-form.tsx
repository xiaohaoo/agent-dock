import { useEffect, useMemo, useState } from "react";
import { Check } from "lucide-react";
import type { Prompt, PromptWriteRequest, ToolId } from "../api";
import { Button } from "./ui/button";
import { Checkbox } from "./ui/checkbox";
import { Input } from "./ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Textarea } from "./ui/textarea";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

export function PromptForm({ prompt, toolOptionList, busy, onDirty, onSave, onClose }: { prompt?: Prompt; toolOptionList: Array<{ toolId: ToolId; label: string }>; busy: boolean; onDirty: (dirty: boolean) => void; onSave: (name: string, type: string, content: string, enabled: boolean, bindingPatchList: PromptWriteRequest["bindingPatchList"]) => void; onClose: () => void }) {
  const initial = useMemo(() => ({ name: prompt?.name ?? "", promptType: prompt?.promptType ?? "custom", content: prompt?.content ?? "", enabled: prompt?.enabled ?? true }), [prompt]);
  const initialBindingList = useMemo(() => prompt?.bindingList.map((binding) => ({ ...binding })) ?? [], [prompt]);
  const [draft, setDraft] = useState(initial);
  const [bindingList, setBindingList] = useState(initialBindingList);
  const [validation, setValidation] = useState("");
  const isDirty = JSON.stringify(initial) !== JSON.stringify(draft) || JSON.stringify(initialBindingList) !== JSON.stringify(bindingList);
  useEffect(() => { onDirty(isDirty); return () => onDirty(false); }, [isDirty, onDirty]);
  const addBinding = () => setBindingList((items) => [...items, { toolId: "claude_code" as ToolId, targetPath: "CLAUDE.md", enabled: true, sortOrder: items.length, revision: 0 }]);
  const updateBinding = (index: number, patch: Partial<(typeof bindingList)[number]>) => setBindingList((items) => items.map((item, itemIndex) => itemIndex === index ? { ...item, ...patch } : item));
  const submit = () => {
    if (!draft.name.trim() || !draft.content.trim()) { setValidation("名称和正文必填。"); return; }
    if (new TextEncoder().encode(draft.content).length > 1024 * 1024 || draft.content.includes("\0")) { setValidation("正文不能包含空字符，且 UTF-8 大小不能超过 1 MiB。"); return; }
    const duplicateSet = new Set<string>();
    for (const binding of bindingList) {
      const targetPath = binding.targetPath.trim();
      const key = `${binding.toolId}\u001f${targetPath}`;
      if (!targetPath || targetPath.includes("..") || targetPath.includes("\\") || targetPath.startsWith("/") || duplicateSet.has(key)) {
        setValidation("工具绑定目标必须是唯一的受控相对路径。"); return;
      }
      duplicateSet.add(key);
    }
    const bindingPatchList = bindingList.filter((binding, index) => {
      const initialBinding = initialBindingList[index];
      return !initialBinding || JSON.stringify(initialBinding) !== JSON.stringify(binding);
    }).map((binding) => ({ toolId: binding.toolId, targetPath: binding.targetPath.trim(), enabled: binding.enabled, sortOrder: binding.sortOrder, expectedRevision: binding.revision }));
    onSave(draft.name.trim(), draft.promptType, draft.content, draft.enabled, bindingPatchList);
  };
  return <form onSubmit={(event) => { event.preventDefault(); submit(); }}><fieldset disabled={busy} className="space-y-4"><label htmlFor="prompt-name" className="block text-sm">名称<Input id="prompt-name" autoFocus required maxLength={160} className="mt-1" value={draft.name} onChange={(event) => setDraft({ ...draft, name: event.target.value })} /></label><div className="text-sm"><label htmlFor="prompt-type">类型</label><Select value={draft.promptType} disabled={busy} onValueChange={(value) => { if (["custom", "system", "project", "user", "memory"].includes(value)) setDraft({ ...draft, promptType: value }); }}><SelectTrigger id="prompt-type" className="mt-1 min-h-11 w-full bg-card"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="custom">自定义</SelectItem><SelectItem value="system">系统</SelectItem><SelectItem value="project">项目</SelectItem><SelectItem value="user">用户</SelectItem><SelectItem value="memory">记忆</SelectItem></SelectContent></Select></div><div className="text-sm"><label htmlFor="prompt-content">正文</label><Textarea id="prompt-content" required rows={10} maxLength={1024 * 1024} className="mt-1 min-h-48 bg-card font-mono text-sm" value={draft.content} onChange={(event) => setDraft({ ...draft, content: event.target.value })} /></div><label htmlFor="prompt-enabled" className="flex min-h-11 items-center gap-2 text-sm"><Checkbox id="prompt-enabled" disabled={busy} checked={draft.enabled} onCheckedChange={(checked) => setDraft({ ...draft, enabled: checked === true })} />启用 Prompt</label></fieldset>
    <div className="mt-4 rounded-md border p-3"><div className="flex items-center justify-between gap-3"><div><h3 className="text-sm font-medium">工具绑定</h3><p className="mt-1 text-xs text-muted-foreground">保存工具绑定和受控相对路径；原生文件请通过工具同步页面发布。</p></div><Button type="button" variant="outline" disabled={busy || bindingList.length >= 20} onClick={addBinding}>添加绑定</Button></div>{bindingList.length ? <div className="mt-3 space-y-2">{bindingList.map((binding, index) => <div key={index} className="grid gap-2 rounded border p-3 md:grid-cols-[1fr_1fr_auto]"><label htmlFor={`prompt-binding-tool-${index}`} className="sr-only">第 {index + 1} 个绑定工具</label><Select value={binding.toolId} disabled={busy || Boolean(initialBindingList[index])} onValueChange={(value) => { const toolID = toolOptionList.find((item) => item.toolId === value)?.toolId; if (toolID) updateBinding(index, { toolId: toolID }); }}><SelectTrigger id={`prompt-binding-tool-${index}`} className="min-h-11 min-w-0 w-full bg-card"><SelectValue /></SelectTrigger><SelectContent>{toolOptionList.map((item) => <SelectItem key={item.toolId} value={item.toolId}>{item.label}</SelectItem>)}</SelectContent></Select><label htmlFor={`prompt-binding-target-path-${index}`} className="sr-only">第 {index + 1} 个绑定目标路径</label><Input id={`prompt-binding-target-path-${index}`} value={binding.targetPath} disabled={busy || Boolean(initialBindingList[index])} maxLength={200} placeholder="例如 CLAUDE.md" onChange={(event) => updateBinding(index, { targetPath: event.target.value })} /><label htmlFor={`prompt-binding-enabled-${index}`} className="flex min-h-11 items-center gap-2 text-sm"><Checkbox id={`prompt-binding-enabled-${index}`} disabled={busy} checked={binding.enabled} onCheckedChange={(checked) => updateBinding(index, { enabled: checked === true })} />启用</label></div>)}</div> : <p className="mt-3 text-xs text-muted-foreground">尚未绑定工具。</p>}</div>
    {validation && <Alert variant="destructive" className="mt-3"><AlertTitle>Prompt 表单校验失败</AlertTitle><AlertDescription className="break-words">{validation}</AlertDescription></Alert>}<div className="mt-5 flex justify-end gap-2"><Button type="button" variant="outline" disabled={busy} onClick={onClose}>取消</Button><Button type="submit" disabled={busy || (Boolean(prompt) && !isDirty)}><Check size={16} />{busy ? "保存中…" : "保存"}</Button></div></form>;
}
