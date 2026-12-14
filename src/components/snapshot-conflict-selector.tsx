import type { SnapshotConflict, SnapshotResolution } from "../api";
import { Badge } from "./ui/badge";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Table, TableBody, TableCaption, TableCell, TableHead, TableHeader, TableRow } from "./ui/table";

export function SnapshotConflictSelector({ conflictList, resolutionList, disabled, onChange }: {
  conflictList: SnapshotConflict[];
  resolutionList: SnapshotResolution[];
  disabled: boolean;
  onChange: (resolutionList: SnapshotResolution[]) => void;
}) {
  const replacedCount = resolutionList.filter((item) => item.choice === "replace_local").length;
  return <div className="mt-3 space-y-3">
    <div className="flex flex-wrap items-center gap-2 text-xs"><Badge variant="outline">已选择 {resolutionList.length} / {conflictList.length}</Badge><Badge variant={replacedCount ? "destructive" : "secondary"}>替换 {replacedCount} 项</Badge></div>
    <p className="text-xs leading-5 text-muted-foreground">请为每个冲突选择处理方式。替换会覆盖该对象的配置及工具绑定，保留本机身份和兼容的凭据引用；不会写入工具原生文件。提交时会重新核对哈希，内容变化需重新预览。</p>
    <div className="max-h-96 overflow-auto rounded-md border" role="region" aria-label="配置快照冲突列表" tabIndex={0}>
      <Table className="min-w-[680px] text-left text-xs">
        <TableCaption className="sr-only">配置快照冲突及逐项处理选择</TableCaption>
        <TableHeader><TableRow><TableHead scope="col">资源</TableHead><TableHead scope="col">标识</TableHead><TableHead scope="col">导入 / 本地哈希</TableHead><TableHead scope="col">处理方式</TableHead></TableRow></TableHeader>
        <TableBody>{conflictList.map((item) => {
          const resolution = resolutionList.find((saved) => saved.resourceKind === item.resourceKind && saved.identity === item.identity);
          return <TableRow key={`${item.resourceKind}-${item.identity}`}>
            <TableHead scope="row" className="font-medium">{item.resourceKind}</TableHead>
            <TableCell className="max-w-56 break-all">{item.identity}</TableCell>
            <TableCell className="max-w-64 break-all font-mono text-[11px]"><span className="sr-only">导入：</span>{item.incomingHash}<br /><span className="sr-only">本地：</span>{item.existingHash}</TableCell>
            <TableCell><Select value={resolution?.choice ?? ""} disabled={disabled} onValueChange={(choice) => {
              if (choice !== "keep_local" && choice !== "replace_local") return;
              onChange([...resolutionList.filter((saved) => saved.resourceKind !== item.resourceKind || saved.identity !== item.identity), { ...item, choice }]);
            }}><SelectTrigger className="min-h-11 w-40" aria-label={`${item.resourceKind} ${item.identity} 的冲突处理`}><SelectValue placeholder="请选择处理方式" /></SelectTrigger><SelectContent><SelectItem value="keep_local">保留本地</SelectItem><SelectItem value="replace_local">使用导入内容替换</SelectItem></SelectContent></Select></TableCell>
          </TableRow>;
        })}</TableBody>
      </Table>
    </div>
  </div>;
}
