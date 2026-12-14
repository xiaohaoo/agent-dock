import { useEffect, useMemo, useState } from "react";
import { Check } from "lucide-react";
import type { Skill, ToolId } from "../api";
import { Button } from "./ui/button";
import { Checkbox } from "./ui/checkbox";
import { Input } from "./ui/input";
import { Label } from "./ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

export function SkillBindingForm({ skill, binding, toolOptionList, busy, onDirty, onSave, onClose }: {
  skill: Skill;
  binding?: Skill["bindingList"][number];
  toolOptionList: Array<{ toolId: ToolId; label: string }>;
  busy: boolean;
  onDirty: (value: boolean) => void;
  onSave: (toolID: ToolId, targetPath: string, enabled: boolean) => void;
  onClose: () => void;
}) {
  const initial = useMemo(() => ({ toolId: binding?.toolId ?? "claude_code" as ToolId, targetPath: binding?.targetPath ?? `skills/agent-dock-${skill.skillId}`, enabled: binding?.enabled ?? true }), [binding, skill.skillId]);
  const [draft, setDraft] = useState(initial);
  const [validation, setValidation] = useState("");
  const isDirty = JSON.stringify(initial) !== JSON.stringify(draft);
  useEffect(() => { onDirty(isDirty); return () => onDirty(false); }, [isDirty, onDirty]);
  const submit = () => {
    if (busy) return;
    const targetPath = binding?.targetPath ?? draft.targetPath.trim();
    if (!targetPath || new TextEncoder().encode(targetPath).length > 200 || targetPath.includes("..") || targetPath.includes("\\") || targetPath.startsWith("/") || /[\x00-\x1f\x7f-\x9f]/u.test(targetPath)) {
      setValidation("目标路径必须是受控相对路径，UTF-8 长度最多 200 字节，不能包含控制字符。"); return;
    }
    if (!binding && skill.bindingList.some(item => item.toolId === draft.toolId && item.targetPath === targetPath)) {
      setValidation("该工具目标已绑定此 Skill，请返回列表编辑已有绑定。"); return;
    }
    setValidation("");
    onSave(draft.toolId, targetPath, draft.enabled);
  };
  return <form onSubmit={event => { event.preventDefault(); submit(); }}>
    <fieldset disabled={busy} className="space-y-5">
      <legend className="sr-only">Skill 工具绑定</legend>
      <div className="space-y-2"><Label htmlFor="skill-binding-tool">工具</Label><Select value={draft.toolId} disabled={busy || Boolean(binding)} onValueChange={value => { const toolID = toolOptionList.find(item => item.toolId === value)?.toolId; if (toolID) setDraft({ ...draft, toolId: toolID }); }}><SelectTrigger id="skill-binding-tool" className="min-h-11 w-full bg-card"><SelectValue /></SelectTrigger><SelectContent>{toolOptionList.map(item => <SelectItem key={item.toolId} value={item.toolId}>{item.label}</SelectItem>)}</SelectContent></Select></div>
      <div className="space-y-2"><Label htmlFor="skill-binding-target-path">目标路径</Label><Input id="skill-binding-target-path" value={draft.targetPath} disabled={busy || Boolean(binding)} maxLength={200} aria-describedby={validation ? "skill-binding-target-path-help skill-binding-validation" : "skill-binding-target-path-help"} aria-invalid={Boolean(validation)} onChange={event => setDraft({ ...draft, targetPath: event.target.value })} /><p id="skill-binding-target-path-help" className="text-xs leading-6 text-muted-foreground">受控相对路径；原生发布支持范围以工具同步页的审查结果为准。已有绑定的工具和路径固定。</p></div>
      <Label htmlFor="skill-binding-enabled" className="flex min-h-11 items-center gap-2"><Checkbox id="skill-binding-enabled" disabled={busy} checked={draft.enabled} onCheckedChange={checked => setDraft({ ...draft, enabled: checked === true })} />启用绑定</Label>
    </fieldset>
    <p className="mt-4 text-sm leading-6 text-muted-foreground">保存后到 Skills 工具同步页面审查并发布；禁用也需要同步才能移除工具中的文件。</p>
    {validation && <Alert id="skill-binding-validation" variant="destructive" className="mt-3" role="alert"><AlertTitle>Skill 绑定无法保存</AlertTitle><AlertDescription className="break-words">{validation}</AlertDescription></Alert>}
    <div className="mt-5 flex justify-end gap-2"><Button type="button" variant="outline" disabled={busy} onClick={onClose}>取消</Button><Button type="submit" disabled={busy || (Boolean(binding) && !isDirty)}><Check size={16} aria-hidden="true" />{busy ? "保存中…" : "保存"}</Button></div>
  </form>;
}
