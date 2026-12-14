import { useEffect, useState } from "react";
import type { SessionQuery, ToolDetection } from "../api";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { SessionDirectoryFilter } from "./session-directory-filter";
import { SessionProjectFilter } from "./session-project-filter";

export function SessionFilters({ toolList, connected, busy, query, onSearch }: { toolList: ToolDetection[]; connected: boolean; busy: boolean; query?: Partial<SessionQuery>; onSearch: (query: Partial<SessionQuery>) => void }) {
  const [draft, setDraft] = useState<Partial<SessionQuery>>({});
  const [fromDate, setFromDate] = useState("");
  const [toDate, setToDate] = useState("");
  const [validation, setValidation] = useState("");
  useEffect(() => {
    if (!query) return;
    setDraft(query);
    setFromDate(query.fromUtc == null ? "" : new Date(query.fromUtc).toISOString().slice(0, 10));
    setToDate(query.toUtc == null ? "" : new Date(query.toUtc).toISOString().slice(0, 10));
    setValidation("");
  }, [query]);
  const reset = () => {
    setDraft({});
    setFromDate("");
    setToDate("");
    setValidation("");
    onSearch({});
  };
  return <Card className="mb-5"><CardHeader><CardTitle>会话筛选</CardTitle><CardDescription>按项目、工具、时间和已索引内容检索本地会话。</CardDescription></CardHeader><CardContent><form onSubmit={(event) => {
    event.preventDefault();
    const fromUtc = fromDate ? Date.parse(`${fromDate}T00:00:00Z`) : null;
    const toUtc = toDate ? Date.parse(`${toDate}T23:59:59.999Z`) : null;
    if ((fromUtc !== null && !Number.isFinite(fromUtc)) || (toUtc !== null && !Number.isFinite(toUtc))) {
      setValidation("请输入有效的 UTC 日期。");
      return;
    }
    if (fromUtc !== null && toUtc !== null && fromUtc > toUtc) {
      setValidation("开始日期不能晚于结束日期。");
      return;
    }
    setValidation("");
    onSearch({ ...draft, fromUtc, toUtc });
  }}>
    <fieldset disabled={busy} className="grid min-w-0 grid-cols-1 gap-3 md:grid-cols-3">
      <legend className="sr-only">会话筛选条件</legend>
    <label htmlFor="session-filter-title" className="text-xs text-muted-foreground">标题<Input id="session-filter-title" className="mt-1" value={draft.titleQuery ?? ""} maxLength={200} disabled={busy} onChange={(event) => setDraft({ ...draft, titleQuery: event.target.value || null })} /></label>
    <label htmlFor="session-filter-message" className="text-xs text-muted-foreground">消息正文<Input id="session-filter-message" className="mt-1" value={draft.messageQuery ?? ""} maxLength={200} disabled={busy} onChange={(event) => setDraft({ ...draft, messageQuery: event.target.value || null })} /></label>
    <label htmlFor="session-filter-tool" className="text-xs text-muted-foreground">工具<Select value={draft.tool ?? "__all__"} disabled={busy} onValueChange={(value) => setDraft({ ...draft, tool: value === "__all__" ? null : toolList.find((tool) => tool.toolId === value)?.toolId ?? null })}><SelectTrigger id="session-filter-tool" className="mt-1 min-h-11 w-full"><SelectValue placeholder="全部工具" /></SelectTrigger><SelectContent><SelectItem value="__all__">全部工具</SelectItem>{toolList.map((tool) => <SelectItem key={tool.toolId} value={tool.toolId}>{tool.toolId}</SelectItem>)}</SelectContent></Select></label>
    <SessionProjectFilter connected={connected} disabled={busy} value={draft.projectId} onValueChange={(projectId) => setDraft({ ...draft, projectId })} />
    <SessionDirectoryFilter connected={connected} disabled={busy} value={draft.directoryId} onValueChange={(directoryId) => setDraft({ ...draft, directoryId })} />
    <label htmlFor="session-filter-source-id" className="text-xs text-muted-foreground">原始会话 ID<Input id="session-filter-source-id" className="mt-1" value={draft.sourceSessionIdQuery ?? ""} maxLength={200} disabled={busy} onChange={(event) => setDraft({ ...draft, sourceSessionIdQuery: event.target.value || null })} /></label>
    <label htmlFor="session-filter-session-id" className="text-xs text-muted-foreground">内部会话 UUID<Input id="session-filter-session-id" className="mt-1" value={draft.sessionId ?? ""} maxLength={36} disabled={busy} onChange={(event) => setDraft({ ...draft, sessionId: event.target.value || null })} /></label>
    <label className="text-xs text-muted-foreground" htmlFor="session-filter-from-date">开始日期（UTC）<Input id="session-filter-from-date" type="date" className="mt-1" value={fromDate} max={toDate || undefined} disabled={busy} aria-invalid={Boolean(validation)} aria-describedby={validation ? "session-filter-date-error" : undefined} onChange={(event) => { setFromDate(event.target.value); setValidation(""); }} /></label>
    <label className="text-xs text-muted-foreground" htmlFor="session-filter-to-date">结束日期（UTC）<Input id="session-filter-to-date" type="date" className="mt-1" value={toDate} min={fromDate || undefined} disabled={busy} aria-invalid={Boolean(validation)} aria-describedby={validation ? "session-filter-date-error" : undefined} onChange={(event) => { setToDate(event.target.value); setValidation(""); }} /></label>
    <div className="flex flex-wrap items-end gap-2"><Button type="submit" variant="outline" disabled={busy}>查询已索引会话</Button><Button type="button" variant="ghost" disabled={busy} onClick={reset}>清除筛选</Button></div>
    </fieldset>
    {validation && <Alert id="session-filter-date-error" variant="destructive" className="mt-3" role="alert"><AlertTitle>日期筛选无效</AlertTitle><AlertDescription>{validation}</AlertDescription></Alert>}
  </form></CardContent></Card>;
}
