import { useCallback, useEffect, useRef, useState } from "react";
import { api, errorMessage, type Page, type SessionOutlineEntry } from "../api";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";

export function SessionOutline({ sessionID, disabled, messageTypeMap, onNavigate }: {
  sessionID: string;
  disabled: boolean;
  messageTypeMap: Record<string, string>;
  onNavigate: (messageID: string) => void;
}) {
  const [page, setPage] = useState<Page<SessionOutlineEntry>>();
  const [cursorList, setCursorList] = useState<Array<string | null>>([null]);
  const [pageIndex, setPageIndex] = useState(0);
  const [isLoading, setIsLoading] = useState(false);
  const [failure, setFailure] = useState("");
  const requestRef = useRef(0);
  const retryRef = useRef<{ cursor: string | null; index: number }>({ cursor: null, index: 0 });
  const busyRef = useRef(false);
  const load = useCallback(async (cursor: string | null, index: number) => {
    if (busyRef.current) return;
    busyRef.current = true;
    const requestID = ++requestRef.current;
    retryRef.current = { cursor, index };
    setIsLoading(true);
    setFailure("");
    try {
      const saved = await api.sessionOutline({ sessionId: sessionID, cursor, limit: 50 });
      if (requestID !== requestRef.current) return;
      setPage(saved);
      setPageIndex(index);
      setCursorList(current => [...current.slice(0, index), cursor]);
    } catch (error) {
      if (requestID === requestRef.current) setFailure(errorMessage(error));
    } finally {
      if (requestID === requestRef.current) { busyRef.current = false; setIsLoading(false); }
    }
  }, [sessionID]);
  useEffect(() => {
    void load(null, 0);
    return () => { requestRef.current += 1; busyRef.current = false; };
  }, [load]);
  const isDisabled = disabled || isLoading;
  return <Card size="sm" className="mb-4" aria-busy={isLoading}>
    <CardHeader><CardTitle>事件大纲</CardTitle><CardDescription>覆盖整个已索引会话，每页 50 项；独立于正文分页与筛选。选择事件可定位并查看前后上下文。</CardDescription></CardHeader>
    <CardContent className="space-y-3">
      <div className="flex flex-wrap items-center gap-3"><Button type="button" variant="outline" disabled={isDisabled} onClick={() => void load(null, 0)}>重新读取大纲</Button><p role="status" aria-live="polite" className="text-xs text-muted-foreground">{isLoading ? "正在读取大纲…" : failure ? page ? "本次大纲读取失败，保留上次成功页。" : "尚未取得大纲，请重试读取。" : page ? `第 ${pageIndex + 1} 页 · ${page.items.length} 个事件${page.hasMore ? "，还有更多" : "，已到末页"}` : "大纲尚未加载"}</p></div>
      {failure && <Alert variant="destructive"><AlertTitle>大纲读取失败</AlertTitle><AlertDescription><p className="break-words">{failure}</p><Button type="button" variant="outline" disabled={isDisabled} onClick={() => void load(retryRef.current.cursor, retryRef.current.index)}>重试大纲读取</Button></AlertDescription></Alert>}
      {page && <nav aria-label="全会话事件大纲" className="grid max-h-72 gap-2 overflow-y-auto pr-1">{page.items.map(item => <Button key={item.messageId} type="button" variant="outline" className="h-auto min-h-11 justify-start whitespace-normal break-words text-left" disabled={isDisabled} onClick={() => onNavigate(item.messageId)}><span className="min-w-0"><span className="font-medium">#{item.sequence} {messageTypeMap[item.messageType] ?? item.messageType}</span>{item.summary && <span className="ml-2 text-muted-foreground">{item.summary}</span>}</span></Button>)}</nav>}
      {page && !page.items.length && !isLoading && !failure && <p className="text-sm text-muted-foreground">此页没有已索引事件，请重新读取大纲以获取当前索引。</p>}
      {page && <div className="flex flex-wrap gap-2"><Button type="button" variant="outline" disabled={isDisabled || pageIndex === 0} onClick={() => void load(cursorList[pageIndex - 1] ?? null, pageIndex - 1)}>上一页大纲</Button><Button type="button" variant="outline" disabled={isDisabled || !page.hasMore || !page.nextCursor} onClick={() => { if (page.nextCursor) void load(page.nextCursor, pageIndex + 1); }}>下一页大纲</Button></div>}
    </CardContent>
  </Card>;
}
