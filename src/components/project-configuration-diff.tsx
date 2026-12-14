import type { ProjectConfigurationDiff, ProjectProviderConfiguration, ProjectResourceConfiguration, ProjectToolConfiguration } from "../api";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

const modeLabelMap = { direct: "直连", routing: "路由", aggregation: "模型聚合" };
const resourceLabelMap = { mcp: "MCP", prompt: "Prompt", skill: "Skill" };

export function ProjectConfigurationDiffView({ diff, isPreview, isResolved = false }: { diff?: ProjectConfigurationDiff | null; isPreview: boolean; isResolved?: boolean }) {
  if (!diff || !/^[a-f0-9]{64}$/.test(diff.currentStateHash)) return <Alert className="mt-4"><AlertTitle>未记录配置差异</AlertTitle><AlertDescription>此回执没有有效的配置差异。请关闭后重新预检，查看当前配置。</AlertDescription></Alert>;
  const targetLabel = isPreview ? isResolved ? "处理后目标" : "快照目标" : "本次提交目标";
  return <section className="mt-5 space-y-3" aria-label="项目配置差异">
    <h3 className="font-medium">{isPreview ? "应用前配置差异" : "提交时配置差异"}</h3>
    <p className="text-sm text-muted-foreground">{isPreview ? "比较当前内部绑定与快照目标。有版本冲突时须先处理冲突。" : "以下保留本次操作提交前的配置与实际提交目标。"}资源正文与原生工具文件不在此差异范围内。</p>
    {diff.toolList.length === 0 && <p className="rounded-lg border p-4 text-sm">本次没有应用工具绑定。</p>}
    {diff.toolList.map((tool) => <article key={tool.toolId} className="min-w-0 rounded-lg border p-4">
      <h4 className="font-medium">{tool.toolId}</h4>
      <div className="mt-3 grid min-w-0 gap-3 sm:grid-cols-2">
        <ConfigurationColumn label={isPreview ? "当前配置" : "提交前配置"}><ToolConfiguration configuration={tool.current} /></ConfigurationColumn>
        <ConfigurationColumn label={targetLabel}><ToolConfiguration configuration={tool.desired} /></ConfigurationColumn>
      </div>
      {tool.providerBindingChange ? <div className="mt-3 space-y-2">
        <p className="break-all text-sm font-medium">模型绑定 · {tool.providerBindingChange.providerId}</p>
        <div className="grid min-w-0 gap-3 sm:grid-cols-2">
          <ConfigurationColumn label={isPreview ? "当前模型配置" : "提交前模型配置"}><ProjectProviderConfigurationView configuration={tool.providerBindingChange.current} /></ConfigurationColumn>
          <ConfigurationColumn label={targetLabel}><ProjectProviderConfigurationView configuration={tool.providerBindingChange.desired} /></ConfigurationColumn>
        </div>
      </div> : <p className="mt-3 text-sm">本次不修改模型绑定；旧快照未记录模型，或冲突处理中保留了当前绑定。</p>}
      <p className="mt-4 text-sm">资源绑定差异：{tool.resourceChangeList.length} 项</p>
      {tool.resourceChangeList.length === 0 && <p className="mt-1 text-sm text-muted-foreground">资源启停和 Prompt 顺序没有变化。</p>}
      <ul className="mt-2 space-y-3">{tool.resourceChangeList.map((resource) => <li key={JSON.stringify([resource.resourceKind, resource.resourceId, resource.targetPath])} className="min-w-0 rounded-md bg-muted/40 p-3">
        <p className="text-sm font-medium">{resourceLabelMap[resource.resourceKind]}{!resource.isInSnapshot && " · 快照未包含，禁用绑定"}</p>
        <p className="mt-1 break-all font-mono text-xs text-muted-foreground">{resource.resourceId}</p>
        {resource.targetPath && <p className="mt-1 break-all text-sm">{resource.targetPath}</p>}
        <div className="mt-3 grid min-w-0 gap-3 sm:grid-cols-2">
          <ConfigurationColumn label={isPreview ? "当前配置" : "提交前配置"}><ResourceConfiguration configuration={resource.current} /></ConfigurationColumn>
          <ConfigurationColumn label={targetLabel}><ResourceConfiguration configuration={resource.desired} /></ConfigurationColumn>
        </div>
      </li>)}</ul>
    </article>)}
  </section>;
}

export function ProjectProviderConfigurationView({ configuration }: { configuration: ProjectProviderConfiguration | null }) {
  if (!configuration) return <p className="text-sm">无 Provider 模型绑定</p>;
  const mappingList = Object.entries(configuration.modelMapping);
  return <div className="space-y-2 text-sm text-foreground">
    <p>{configuration.enabled ? "绑定启用" : "绑定禁用"} · 顺序 {configuration.sortOrder}</p>
    <p className="break-all">默认模型：{configuration.modelMapping.default ?? "未设置"}</p>
    <details><summary className="cursor-pointer rounded py-2">全部模型映射（{mappingList.length} 项）</summary><dl className="max-h-64 space-y-2 overflow-auto">{mappingList.map(([alias, model]) => <div key={alias} className="break-all"><dt className="font-medium">{alias}</dt><dd className="font-mono text-xs">{model}</dd></div>)}</dl></details>
  </div>;
}

function ConfigurationColumn({ label, children }: { label: string; children: React.ReactNode }) {
  return <div className="min-w-0 rounded-md border bg-background p-3"><p className="mb-2 text-xs font-medium text-muted-foreground">{label}</p>{children}</div>;
}

function ToolConfiguration({ configuration }: { configuration: ProjectToolConfiguration | null }) {
  if (!configuration) return <p className="text-sm">工具绑定不存在，需先处理冲突。</p>;
  return <div className="space-y-1 text-sm"><p>模式：{modeLabelMap[configuration.mode]}</p><p className="break-all">Provider：<span className="font-mono text-xs">{configuration.providerId ?? "未配置"}</span></p></div>;
}

function ResourceConfiguration({ configuration }: { configuration: ProjectResourceConfiguration | null }) {
  if (!configuration) return <p className="text-sm">绑定不存在，需先处理冲突。</p>;
  return <p className="text-sm">{configuration.enabled ? "启用" : "禁用"}{configuration.sortOrder !== null && ` · 顺序 ${configuration.sortOrder}`}</p>;
}
