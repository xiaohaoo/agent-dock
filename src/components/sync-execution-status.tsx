import type { SyncExecutionView } from "../api";
import { formatUTC } from "../lib/time";
import { Badge } from "./ui/badge";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";

const remoteStageLabelMap = {
  prepared: "等待发布", uploading_archive: "传输归档或核对传输结果", archive_uploaded: "归档已核验，等待索引发布",
  publishing_index: "发布索引或核对发布结果", index_published: "索引已发布，核验完整归档",
  completed: "发布与读回核验完成", cancelled: "远端发布已停止", conflict: "远端版本冲突", failed: "远端发布失败",
};

export function SyncExecutionStatus({ view }: { view: SyncExecutionView }) {
  const completed = view.status.status === "completed" && Boolean(view.local.receipt) && view.remote?.stage === "completed";
  const stopped = ["cancelled", "failed", "rolled_back"].includes(view.status.status);
  return <Card>
    <CardHeader><div className="flex flex-wrap items-center justify-between gap-3"><CardTitle>{completed ? "双向同步已完成" : stopped ? "双向同步已结束，请核对两端结果" : view.local.receipt ? "本机已应用，远端待确认" : "双向同步待完成"}</CardTitle><Badge variant="outline">{view.remoteSource.protocol === "s3" ? "S3" : "WebDAV"}</Badge></div><CardDescription>分别显示本机提交和远端发布收据，中断后继续原任务。</CardDescription></CardHeader>
    <CardContent className="space-y-4 text-sm">
      <dl className="grid gap-4 sm:grid-cols-2">
        <div className="space-y-1 rounded-lg border p-4"><dt className="font-medium">本机配置与 Skills</dt><dd>{view.local.receipt ? `${view.local.receipt.objectCount} 项已联合提交 · ${formatUTC(view.local.receipt.committedAt)}` : view.local.status.status === "rolled_back" || view.local.status.status === "cancelled" ? "原配置已保留或恢复" : "尚未提交，请继续原任务"}</dd></div>
        <div className="space-y-1 rounded-lg border p-4"><dt className="font-medium">远端快照</dt><dd>{view.remote ? remoteStageLabelMap[view.remote.stage] : "尚未开始发布"}</dd>{view.remote?.errorCode && <dd className="break-all">原因：{view.remote.errorCode}</dd>}</div>
      </dl>
      {view.abandonRequested && !stopped && <p role="status">已登记放弃方向，继续恢复将核对并结束原任务。</p>}
      {!completed && view.local.receipt && <p className="leading-6">本机已经提交的结果会保留。恢复远端发布使用原冻结归档，不包含之后的本机修改。</p>}
      {view.status.errorCode && <p role="status" className="break-all">任务原因：{view.status.errorCode}</p>}
      <details className="min-w-0 rounded-lg border px-4"><summary className="min-h-11 cursor-pointer py-3 font-medium">来源与同步身份</summary><dl className="space-y-3 pb-4">
        <div><dt className="text-muted-foreground">原快照</dt><dd className="break-all font-mono text-xs">{view.remoteSource.snapshotId}</dd></div>
        <div><dt className="text-muted-foreground">同步操作</dt><dd className="break-all font-mono text-xs">{view.operationId}</dd></div>
        <div><dt className="text-muted-foreground">最终合并内容 SHA-256</dt><dd className="break-all font-mono text-xs">{view.expectedContentSha256}</dd></div>
        <div><dt className="text-muted-foreground">完整归档</dt><dd>{view.archiveRemoved ? "本地副本已清理，历史归档身份保留" : view.archiveFrozen ? "已封存" : "尚未完成封存，本机应用被阻止"}</dd></div>
      </dl></details>
    </CardContent>
  </Card>;
}
