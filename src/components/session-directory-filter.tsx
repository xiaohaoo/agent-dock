import { useCallback, useEffect, useRef, useState } from "react";
import { api, errorMessage, type SessionDirectory } from "../api";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";

export function SessionDirectoryFilter({ connected, disabled, value, onValueChange }: {
  connected: boolean;
  disabled: boolean;
  value?: string | null;
  onValueChange: (directoryID: string | null) => void;
}) {
  const [directoryList, setDirectoryList] = useState<SessionDirectory[]>([]);
  const [directoryQuery, setDirectoryQuery] = useState("");
  const [appliedQuery, setAppliedQuery] = useState("");
  const [nextCursor, setNextCursor] = useState<string | null>();
  const [selectedDirectory, setSelectedDirectory] = useState<SessionDirectory>();
  const [isLoading, setIsLoading] = useState(false);
  const [hasLoaded, setHasLoaded] = useState(false);
  const [error, setError] = useState("");
  const requestIDRef = useRef(0);

  const load = useCallback(async (query: string, cursor?: string | null) => {
    const requestID = ++requestIDRef.current;
    setIsLoading(true);
    setError("");
    try {
      const page = await api.sessionDirectories({ directoryQuery: query || null, cursor: cursor ?? null });
      if (requestID !== requestIDRef.current) return;
      setDirectoryList((currentList) => {
        if (!cursor) return page.items;
        const directoryMap = new Map(currentList.map((item) => [item.directoryId, item]));
        for (const item of page.items) directoryMap.set(item.directoryId, item);
        return [...directoryMap.values()];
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
    // 换连接或卸载后，旧请求不得覆盖新查询结果。
    return () => { requestIDRef.current += 1; };
  }, [connected, load]);

  const selectedName = directoryList.find((item) => item.directoryId === value)?.directory
    ?? (selectedDirectory && selectedDirectory.directoryId === value ? selectedDirectory.directory : value);

  return <div className="min-w-0 space-y-2" aria-busy={isLoading}>
    <label htmlFor="session-filter-directory" className="text-xs text-muted-foreground">目录</label>
    <Select value={value ?? "__all__"} disabled={disabled || isLoading} onValueChange={(directoryID) => {
      setSelectedDirectory(directoryList.find((item) => item.directoryId === directoryID));
      onValueChange(directoryID === "__all__" ? null : directoryID);
    }}>
      <SelectTrigger id="session-filter-directory" className="min-h-11 w-full min-w-0 *:data-[slot=select-value]:min-w-0" title={selectedName ?? undefined} aria-describedby="session-directory-help"><SelectValue placeholder="全部目录" /></SelectTrigger>
      <SelectContent>
        <SelectItem value="__all__">全部目录</SelectItem>
        {value && !directoryList.some((item) => item.directoryId === value) && <SelectItem value={value}>{selectedName || "已选目录"}（已选）</SelectItem>}
        {directoryList.map((item) => <SelectItem key={item.directoryId} value={item.directoryId}>{item.directory}（{item.sessionCount} 个会话）</SelectItem>)}
      </SelectContent>
    </Select>
    <div className="flex gap-2">
      <Input aria-label="查找已索引目录" aria-describedby="session-directory-help" placeholder="输入目录片段" value={directoryQuery} maxLength={200} disabled={disabled} onChange={(event) => setDirectoryQuery(event.target.value)} onKeyDown={(event) => {
        if (event.key === "Enter" && !event.nativeEvent.isComposing) { event.preventDefault(); if (!disabled) void load(directoryQuery); }
      }} />
      <Button type="button" variant="outline" disabled={disabled} onClick={() => void load(directoryQuery)}>{error ? "重试查找" : "查找目录"}</Button>
    </div>
    <p id="session-directory-help" className="text-xs leading-5 text-muted-foreground">从全部已索引会话查找目录；选择后点击“查询已索引会话”。</p>
    <div className="flex flex-wrap items-center gap-2">
      <p className="text-xs text-muted-foreground" role="status">{isLoading ? "正在读取目录…" : hasLoaded ? `${appliedQuery ? `“${appliedQuery}”匹配` : "已加载"} ${directoryList.length} 个目录${nextCursor ? "，还有更多" : ""}` : "目录候选尚未加载"}</p>
      {nextCursor && <Button type="button" variant="ghost" disabled={disabled || isLoading} onClick={() => void load(appliedQuery, nextCursor)}>加载更多目录</Button>}
    </div>
    {error && <Alert variant="destructive"><AlertTitle>目录读取失败</AlertTitle><AlertDescription>{error} 已有候选保留上次结果，请重试查找。</AlertDescription></Alert>}
  </div>;
}
