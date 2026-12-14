import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Input } from "./ui/input";
import type { DeepLinkPreview, RuntimeStatusView } from "../api";
import { Plus } from "lucide-react";

type OverviewPageProps = {
  connected: boolean;
  busy: boolean;
  providerCount: number;
  hasMoreProviders: boolean;
  detectedToolCount: number;
  runtime?: RuntimeStatusView;
  deepLinkURL: string;
  deepLinkPreview?: DeepLinkPreview;
  onCreateProvider: () => void;
  onDeepLinkURLChange: (value: string) => void;
  onPreviewDeepLink: () => void;
  onImportDeepLink: () => void;
  onClearDeepLinkPreview: () => void;
};

export function OverviewPage({
  connected,
  busy,
  providerCount,
  hasMoreProviders,
  detectedToolCount,
  runtime,
  deepLinkURL,
  deepLinkPreview,
  onCreateProvider,
  onDeepLinkURLChange,
  onPreviewDeepLink,
  onImportDeepLink,
  onClearDeepLinkPreview,
}: OverviewPageProps) {
  const statList = [
    { label: "已加载 Provider", value: connected ? String(providerCount) : "未知", detail: hasMoreProviders ? "还有数据未加载" : "本地数据库记录" },
    { label: "工具配置发现", value: connected ? String(detectedToolCount) : "未知", detail: "仅统计实际存在的已声明路径" },
    { label: "本地路由", value: runtime?.listening ? "正在监听" : runtime ? "未运行" : "未知", detail: runtime ? `${runtime.address}:${runtime.port}` : "等待桌面程序状态" },
  ];

  return <>
    <h2 className="text-2xl font-semibold">管理本地 AI 工具连接</h2>
    <p className="mt-2 max-w-3xl text-sm leading-6 text-muted-foreground">状态来自桌面程序实际查询。未实现的能力不会显示为已启用。</p>
    <section className="mt-7" aria-labelledby="workspace-status-heading">
      <h2 id="workspace-status-heading" className="sr-only">工作区状态</h2>
      <div className="grid grid-cols-1 gap-4 md:grid-cols-3">
      {statList.map((item) => <Card key={item.label} className="shadow-sm"><CardHeader className="pb-0"><CardDescription>{item.label}</CardDescription><CardTitle className="mt-2 text-2xl tracking-tight">{item.value}</CardTitle></CardHeader><CardContent className="pt-2"><p className="text-xs text-muted-foreground">{item.detail}</p></CardContent></Card>)}
      </div>
    </section>
    <div className="mt-7 grid gap-6 xl:grid-cols-[1fr_1.15fr]">
      <Card className="shadow-sm"><CardHeader><CardTitle className="text-base">开始配置</CardTitle><CardDescription>添加连接与模型，保存凭据后，在工具配置中核对直连差异。只有已核实的工具版本允许发布原生配置。</CardDescription></CardHeader><CardContent><Button disabled={!connected || busy} onClick={onCreateProvider}><Plus size={16} />添加 Provider</Button></CardContent></Card>
      <Card className="shadow-sm"><CardHeader><div className="flex items-start justify-between gap-4"><div><CardTitle className="text-base">深度链接导入</CardTitle><CardDescription className="mt-2">先预览受影响对象，再由你确认写入。载荷不会执行其中的命令、路径或凭据。</CardDescription></div><Badge variant="secondary">预览门禁</Badge></div></CardHeader><CardContent>
        <label htmlFor="deep-link-url" className="mt-5 block text-sm font-medium">Agent Dock 链接<Input id="deep-link-url" className="mt-2 font-mono text-xs" value={deepLinkURL} onChange={(event) => onDeepLinkURLChange(event.target.value)} placeholder="agent-dock://import/provider/..." aria-describedby="deep-link-help" aria-label="Agent Dock 深度链接" /></label>
        <p id="deep-link-help" className="mt-2 text-xs leading-5 text-muted-foreground">仅支持 Agent Dock 生成的链接；预览阶段不会写入本地配置。</p>
        <div className="mt-4 flex flex-wrap gap-2"><Button variant="outline" disabled={!connected || busy || !deepLinkURL.trim()} onClick={onPreviewDeepLink}>预览载荷</Button>{deepLinkPreview?.action === "import" && <Button disabled={busy} onClick={onImportDeepLink}>确认导入 {deepLinkPreview.affectedCount} 项</Button>}</div>
        {deepLinkPreview && <div className="mt-4 rounded-lg border bg-muted/40 p-4 text-xs" role="status" aria-live="polite"><div className="flex items-center justify-between gap-3"><strong>{deepLinkPreview.action === "import" ? `将导入 ${deepLinkPreview.kind}` : "打开资源"}</strong><Button type="button" variant="ghost" className="min-h-8 px-2" aria-label="清除深度链接预览" onClick={onClearDeepLinkPreview}>清除</Button></div><dl className="mt-3 grid gap-2 sm:grid-cols-2"><div><dt className="text-muted-foreground">受影响对象</dt><dd className="mt-1 font-medium">{deepLinkPreview.affectedCount}</dd></div><div><dt className="text-muted-foreground">Nonce</dt><dd className="mt-1 truncate font-mono">{deepLinkPreview.nonce || "不适用"}</dd></div></dl><p className="mt-3 text-muted-foreground">确认前不会写入 Provider、MCP 或 Prompt 数据。</p></div>}
      </CardContent></Card>
    </div>
  </>;
}
