import { useCallback, useEffect, useRef, useState } from "react";
import { api, errorMessage, type Project } from "../api";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";

export function SessionProjectFilter({ connected, disabled, value, onValueChange }: {
  connected: boolean;
  disabled: boolean;
  value?: string | null;
  onValueChange: (projectID: string | null) => void;
}) {
  const [projectList, setProjectList] = useState<Project[]>([]);
  const [projectQuery, setProjectQuery] = useState("");
  const [appliedQuery, setAppliedQuery] = useState("");
  const [nextCursor, setNextCursor] = useState<string | null>();
  const [selectedProject, setSelectedProject] = useState<Project>();
  const [isLoading, setIsLoading] = useState(false);
  const [hasLoaded, setHasLoaded] = useState(false);
  const [error, setError] = useState("");
  const requestIDRef = useRef(0);
  const isDisabled = disabled || !connected;

  const load = useCallback(async (query: string, cursor?: string | null) => {
    const requestID = ++requestIDRef.current;
    setIsLoading(true);
    setError("");
    try {
      const page = await api.projects(query, cursor);
      if (requestID !== requestIDRef.current) return;
      setProjectList((currentList) => {
        if (!cursor) return page.items;
        const projectMap = new Map(currentList.map((item) => [item.projectId, item]));
        for (const item of page.items) projectMap.set(item.projectId, item);
        return [...projectMap.values()];
      });
      setAppliedQuery(query);
      setNextCursor(page.nextCursor);
      setHasLoaded(true);
    } catch (caught) {
      if (requestID === requestIDRef.current) setError(errorMessage(caught));
    } finally {
      if (requestID === requestIDRef.current) setIsLoading(false);
    }
  }, []);

  useEffect(() => {
    if (connected) void load("");
    else setIsLoading(false);
    // 断开、重新连接或卸载后，旧请求不得覆盖当前候选。
    return () => { requestIDRef.current += 1; };
  }, [connected, load]);

  useEffect(() => {
    const project = projectList.find((item) => item.projectId === value);
    if (project) setSelectedProject(project);
  }, [projectList, value]);

  const selected = projectList.find((item) => item.projectId === value)
    ?? (selectedProject?.projectId === value ? selectedProject : undefined);
  const selectedLabel = selected ? `${selected.name} · ${selected.directoryId} · ${selected.projectId}` : value;

  return <div className="min-w-0 space-y-2" aria-busy={isLoading}>
    <label htmlFor="session-filter-project" className="text-xs text-muted-foreground">项目</label>
    <Select value={value ?? "__all__"} disabled={isDisabled || isLoading} onValueChange={(projectID) => {
      setSelectedProject(projectList.find((item) => item.projectId === projectID));
      onValueChange(projectID === "__all__" ? null : projectID);
    }}>
      <SelectTrigger id="session-filter-project" className="min-h-11 w-full min-w-0 *:data-[slot=select-value]:min-w-0" title={selectedLabel ?? undefined} aria-describedby="session-project-help"><SelectValue placeholder="全部项目" /></SelectTrigger>
      <SelectContent>
        <SelectItem value="__all__">全部项目</SelectItem>
        {value && !projectList.some((item) => item.projectId === value) && <SelectItem value={value}>{selectedLabel || "已选项目"}（已选）</SelectItem>}
        {projectList.map((item) => <SelectItem key={item.projectId} value={item.projectId}>{item.name} · {item.directoryId} · {item.projectId}</SelectItem>)}
      </SelectContent>
    </Select>
    <div className="flex gap-2">
      <Input aria-label="查找已保存项目" aria-describedby="session-project-help" placeholder="输入项目名称或目录片段" value={projectQuery} maxLength={200} disabled={isDisabled} onChange={(event) => setProjectQuery(event.target.value)} onKeyDown={(event) => {
        if (event.key === "Enter" && !event.nativeEvent.isComposing) { event.preventDefault(); if (!isDisabled) void load(projectQuery); }
      }} />
      <Button type="button" variant="outline" disabled={isDisabled} onClick={() => void load(projectQuery)}>{error ? "重试查找项目" : "查找项目"}</Button>
    </div>
    <p id="session-project-help" className="text-xs leading-5 text-muted-foreground">从全部已保存项目查找；选择后点击“查询已索引会话”。</p>
    <div className="flex flex-wrap items-center gap-2">
      <p className="text-xs text-muted-foreground" role="status">{isLoading ? "正在读取项目…" : hasLoaded ? `${appliedQuery ? `“${appliedQuery}”匹配` : "已加载"} ${projectList.length} 个项目${nextCursor ? "，还有更多" : ""}` : "项目候选尚未加载"}</p>
      {nextCursor && <Button type="button" variant="ghost" disabled={isDisabled || isLoading} onClick={() => void load(appliedQuery, nextCursor)}>加载更多项目</Button>}
    </div>
    {error && <Alert variant="destructive"><AlertTitle>项目读取失败</AlertTitle><AlertDescription>{error} 已有候选保留上次结果，请重试查找。</AlertDescription></Alert>}
  </div>;
}
