import { useId } from "react";
import type { ProjectConflictOption, ProjectConflictResolution, ProjectConflictTarget } from "../api";
import { Card, CardContent } from "./ui/card";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";

const kindLabelMap: Record<string, string> = { provider: "Provider", provider_binding: "Provider 模型绑定", mcp: "MCP", prompt: "Prompt", skill: "Skill", mcp_binding: "MCP 绑定", prompt_binding: "Prompt 绑定", skill_binding: "Skill 绑定", resource: "旧资源引用", ambiguous: "类型不明确的旧引用" };
const stateLabelMap = { missing: "对象已不存在", revision_mismatch: "版本或模式已变化", ambiguous: "资源类型不明确", version_unknown: "历史版本未知" };

export function ProjectConflictChoices({ optionList, resolutionList, disabled, onChange }: {
  optionList: ProjectConflictOption[];
  resolutionList: ProjectConflictResolution[];
  disabled: boolean;
  onChange: (resolutionList: ProjectConflictResolution[]) => void;
}) {
  const prefix = useId();
  const choiceMap = new Map(resolutionList.map((resolution) => [JSON.stringify(resolution.target), resolution.choice]));
  const isParentKept = (target: ProjectConflictTarget) => {
    if (target.kind === "tool_binding") return false;
    if (optionList.some((option) => option.target.kind === "tool_binding" && option.target.toolId === target.toolId && choiceMap.get(JSON.stringify(option.target)) === "keep_local")) return true;
    return target.resourceKind.endsWith("_binding") && optionList.some((option) => option.target.kind === "resource"
      && option.target.toolId === target.toolId && option.target.resourceId === target.resourceId
      && option.target.resourceKind === target.resourceKind.replace(/_binding$/, "")
      && choiceMap.get(JSON.stringify(option.target)) === "keep_local");
  };
  return <section className="mt-4 space-y-3" aria-label="项目冲突处理方式">
    <h3 className="font-medium">逐项处理冲突</h3>
    <p className="text-sm text-muted-foreground">保留工具会跳过该工具；保留资源会保留它的全部当前绑定。保留父项时，依赖项一并保留。使用当前版本后仍采用快照中的绑定设置，资源正文保持当前内容。</p>
    {optionList.map((option, index) => {
      const target = option.target;
      const key = JSON.stringify(target);
      const label = target.kind === "tool_binding" ? "工具绑定" : kindLabelMap[target.resourceKind] ?? target.resourceKind;
      const parentKept = isParentKept(target);
      const keepLabel = target.kind === "tool_binding" ? "保留整个工具，跳过应用" : target.resourceKind === "provider" ? "保留当前 Provider 选择" : target.resourceKind.endsWith("_binding") ? "保留此目标的当前绑定" : "保留此资源的当前全部绑定";
      return <Card key={key} size="sm"><CardContent className="min-w-0 space-y-2 p-4">
        <h4 className="text-sm font-medium">{label} · {target.toolId}</h4>
        {target.kind === "resource" && <><p className="break-all font-mono text-xs text-muted-foreground">{target.resourceId}</p>{target.targetPath && <p className="break-all text-sm">{target.targetPath}</p>}</>}
        <p className="text-sm">{stateLabelMap[option.state]} · 快照版本 {option.sourceBindingExists === false ? "不存在" : option.state === "version_unknown" ? "未知" : option.sourceRevision} → 当前 {option.currentRevision ?? "不存在或不明确"}</p>
        <label htmlFor={`${prefix}-${index}`} className="block text-sm">处理方式</label>
        <Select value={choiceMap.get(key) ?? ""} disabled={disabled || parentKept} onValueChange={(value) => {
          if (value !== "keep_local" && value !== "use_current") return;
          const updatedMap = new Map(choiceMap);
          updatedMap.set(key, value);
          if (value === "keep_local") {
            for (const child of optionList) {
              if (child.target.toolId !== target.toolId) continue;
              if (target.kind === "tool_binding" || (target.kind === "resource" && child.target.kind === "resource"
                && child.target.resourceId === target.resourceId && child.target.resourceKind === `${target.resourceKind}_binding`)) {
                updatedMap.set(JSON.stringify(child.target), "keep_local");
              }
            }
          }
          onChange(optionList.flatMap((item) => {
            const choice = updatedMap.get(JSON.stringify(item.target));
            return choice ? [{ target: item.target, choice }] : [];
          }));
        }}><SelectTrigger id={`${prefix}-${index}`} aria-label={`处理方式：${label} · ${target.toolId}${target.kind === "resource" ? ` · ${target.resourceId}${target.targetPath ? ` · ${target.targetPath}` : ""}` : ""}`} aria-describedby={`${prefix}-${index}-help`} className="min-h-11 h-auto w-full min-w-0 border-foreground/50 text-left [&_[data-slot=select-value]]:whitespace-normal"><SelectValue placeholder="请选择处理方式" /></SelectTrigger><SelectContent><SelectItem value="keep_local">{keepLabel}</SelectItem><SelectItem value="use_current" disabled={!option.canUseCurrent}>使用当前版本，应用快照设置</SelectItem></SelectContent></Select>
        <p id={`${prefix}-${index}-help`} className="text-sm text-muted-foreground">{parentKept ? "父项已保留，此项随之保留。" : !option.canUseCurrent ? "此目标缺失、不明确或没有绑定快照；只能保留本地配置，或重新采集后再应用。" : "应用前会重新核对当前版本；不会恢复旧版正文。"}</p>
      </CardContent></Card>;
    })}
  </section>;
}
