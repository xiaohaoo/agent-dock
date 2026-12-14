import { forwardRef, useCallback, useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState } from "react";
import { api, errorMessage } from "../api";
import type { ReactNode } from "react";
import type { OperationStatusResponse, Session, SessionMessageWindow, SessionRestoreCommand } from "../api";
import { formatUTC } from "../lib/time";
import { downloadBlob } from "../lib/download";
import { buildSessionStepList, sessionStepHasFailure, sessionStepHasPendingToolCall, type SessionMessage } from "../lib/session-steps";
import { Button } from "./ui/button";
import { Badge } from "./ui/badge";
import { Input } from "./ui/input";
import { Textarea } from "./ui/textarea";
import { Progress } from "./ui/progress";
import { Dialog } from "./ui/dialog";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { SessionOutline } from "./session-outline";

const messageTypeMap: Record<string, string> = { text: "文本", thinking: "思考", tool_call: "工具调用", tool_result: "工具结果", image: "图片引用", error: "错误", system: "系统事件" };

type SessionCopyTarget = { kind: "session" } | { kind: "turn"; anchorMessageID: string } | { kind: "event"; messageID: string };
type SessionExportTask = { operationID: string; sessionID: string; isPending: boolean; status?: OperationStatusResponse; failure?: string };
type SessionCopyFallback = { title: string; description: string; content: string };

function metadataRecord(value: unknown): Record<string, unknown> | undefined {
  return typeof value === "object" && value !== null && !Array.isArray(value) ? value as Record<string, unknown> : undefined;
}

function stringField(record: Record<string, unknown> | undefined, keyList: string[]): string | undefined {
  if (!record) return undefined;
  for (const key of keyList) {
    if (typeof record[key] === "string" && record[key]) return record[key] as string;
  }
  return undefined;
}

function sanitizeInlineImageData(value: string | undefined): string | undefined {
  if (!value) return undefined;
  const match = /^data:(image\/(?:png|jpe?g|gif|webp));base64,([A-Za-z0-9+/]*={0,2})$/i.exec(value);
  if (!match || match[2].length > 1_400_000) return undefined;
  return `data:${match[1].toLowerCase()};base64,${match[2]}`;
}

function inlineImageSource(message: SessionMessage): string | undefined {
  if (message.messageType !== "image") return undefined;
  const record = metadataRecord(message.metadataJson);
  const directImageURL = typeof record?.image_url === "string"
    ? sanitizeInlineImageData(record.image_url)
    : typeof record?.imageUrl === "string"
      ? sanitizeInlineImageData(record.imageUrl)
      : undefined;
  if (directImageURL) return directImageURL;
  const source = metadataRecord(record?.source);
  const imageURL = metadataRecord(record?.image_url) ?? metadataRecord(record?.imageUrl);
  for (const candidate of [source, imageURL, record]) {
    const directDataURL = sanitizeInlineImageData(stringField(candidate, ["url", "dataUrl", "data_url"]));
    if (directDataURL) return directDataURL;
    const mediaType = stringField(candidate, ["media_type", "mediaType", "mime_type", "mimeType"]);
    const encoded = stringField(candidate, ["data", "base64"]);
    if (mediaType && encoded && /^image\/(?:png|jpe?g|gif|webp)$/i.test(mediaType) && /^[A-Za-z0-9+/]*={0,2}$/.test(encoded) && encoded.length <= 1_400_000) return `data:${mediaType.toLowerCase()};base64,${encoded}`;
  }
  return undefined;
}

function SessionImage({ message }: { message: SessionMessage }) {
  const source = inlineImageSource(message);
  const [imageState, setImageState] = useState({ source, hasFailed: false });
  // 在提交新源前重置，避免缓存图片的 error 事件先于 effect 到达后被清除。
  if (imageState.source !== source) setImageState({ source, hasFailed: false });
  if (!source) return <p className="text-xs text-muted-foreground">仅保留图片引用；远程 URL、本地路径或超出大小/MIME 白名单的内容不会加载。</p>;
  if (imageState.source === source && imageState.hasFailed) return <p role="status" className="text-xs text-muted-foreground">图片无法解码，已保留原始事件元数据。</p>;
  return <img src={source} alt="会话事件中的图片" loading="lazy" decoding="async" className="max-h-[28rem] max-w-full rounded-lg border object-contain" onError={() => setImageState({ source, hasFailed: true })} />;
}

function structuredSummary(message: SessionMessage): string | undefined {
  const record = metadataRecord(message.metadataJson);
  if (message.messageType === "tool_call") {
    const name = stringField(record, ["name", "tool_name", "toolName", "function"]);
    return name ? `工具：${name}` : "已保留工具调用元数据";
  }
  if (message.messageType === "tool_result") {
    const status = stringField(record, ["status", "result_status", "resultStatus"]);
    return status ? `结果状态：${status}` : "已保留工具结果元数据";
  }
  if (message.messageType === "error") {
    const errorCode = stringField(record, ["code", "error_code", "errorCode"]);
    return errorCode ? `错误码：${errorCode}` : "已保留失败事件元数据";
  }
  if (message.messageType === "image") {
    const mediaType = stringField(record, ["media_type", "mediaType", "mime_type", "mimeType"]);
    return mediaType ? `图片引用 · ${mediaType}` : "图片引用";
  }
  return undefined;
}

type VirtualMessageListHandle = { scrollToMessage: (messageID: string) => void };

type VirtualMessageListProps = {
  messageList: SessionMessage[];
  renderMessage: (message: SessionMessage) => ReactNode;
  resetKey: string;
};

const VirtualMessageList = forwardRef<VirtualMessageListHandle, VirtualMessageListProps>(function VirtualMessageList({ messageList, renderMessage, resetKey }, ref) {
  const containerRef = useRef<HTMLDivElement>(null);
  const itemObserverMapRef = useRef(new Map<string, { node: HTMLDivElement; observer: ResizeObserver }>());
  const itemHeightMapRef = useRef(new Map<string, number>());
  const [layoutVersion, setLayoutVersion] = useState(0);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(640);
  const [navigationTargetID, setNavigationTargetID] = useState<string>();
  const firstMessageID = messageList[0]?.messageId;

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const resizeObserver = new ResizeObserver(() => setViewportHeight(container.clientHeight || 640));
    resizeObserver.observe(container);
    setViewportHeight(container.clientHeight || 640);
    return () => resizeObserver.disconnect();
  }, []);

  useEffect(() => {
    const messageIDSet = new Set(messageList.map((message) => message.messageId));
    for (const messageID of itemHeightMapRef.current.keys()) {
      if (!messageIDSet.has(messageID)) itemHeightMapRef.current.delete(messageID);
    }
  }, [messageList]);

  useEffect(() => {
    setNavigationTargetID(undefined);
    containerRef.current?.scrollTo({ top: 0 });
    setScrollTop(0);
  }, [firstMessageID, resetKey]);

  useEffect(() => () => {
    for (const entry of itemObserverMapRef.current.values()) entry.observer.disconnect();
    itemObserverMapRef.current.clear();
  }, []);

  const registerItem = useCallback((messageID: string, node: HTMLDivElement | null) => {
    const previous = itemObserverMapRef.current.get(messageID);
    if (!node) {
      previous?.observer.disconnect();
      itemObserverMapRef.current.delete(messageID);
      return;
    }
    if (previous?.node === node) return;
    previous?.observer.disconnect();
    const observer = new ResizeObserver(([entry]) => {
      const nextHeight = Math.max(96, Math.ceil(entry.contentRect.height));
      const previousHeight = itemHeightMapRef.current.get(messageID);
      if (previousHeight === undefined || Math.abs(previousHeight - nextHeight) > 1) {
        itemHeightMapRef.current.set(messageID, nextHeight);
        setLayoutVersion((version) => version + 1);
      }
    });
    observer.observe(node);
    itemObserverMapRef.current.set(messageID, { node, observer });
  }, []);

  const itemLayout = useMemo(() => {
    let top = 0;
    return messageList.map((message) => {
      const height = itemHeightMapRef.current.get(message.messageId) ?? 220;
      const item = { message, top, height };
      top += height + 12;
      return item;
    });
  }, [layoutVersion, messageList]);
  const totalHeight = itemLayout.length ? itemLayout[itemLayout.length - 1].top + itemLayout[itemLayout.length - 1].height : 0;
  const overscan = Math.max(viewportHeight, 420);
  const firstIndex = Math.max(0, itemLayout.findIndex((item) => item.top + item.height >= scrollTop - overscan));
  const lastVisibleIndex = itemLayout.findIndex((item) => item.top > scrollTop + viewportHeight + overscan);
  const lastIndex = lastVisibleIndex === -1 ? itemLayout.length : lastVisibleIndex;

  useImperativeHandle(ref, () => ({
    scrollToMessage(messageID: string) {
      setNavigationTargetID(messageID);
    },
  }), []);

  useLayoutEffect(() => {
    if (!navigationTargetID) return;
    const item = itemLayout.find((candidate) => candidate.message.messageId === navigationTargetID);
    const container = containerRef.current;
    if (!item || !container) { setNavigationTargetID(undefined); return; }
    container.scrollTo({ top: item.top, behavior: "auto" });
    setScrollTop(container.scrollTop);
    let frame = 0;
    let stableFrameCount = 0;
    // ResizeObserver 的高度更新可能晚于下一帧；连续稳定后才结束定位。
    const settleNavigation = () => {
      const target = document.getElementById(`session-event-${navigationTargetID}`);
      if (!target || !container.contains(target)) {
        frame = window.requestAnimationFrame(settleNavigation);
        return;
      }
      const offset = target.getBoundingClientRect().top - container.getBoundingClientRect().top - container.clientTop;
      const maximumScrollTop = container.scrollHeight - container.clientHeight;
      const desiredScrollTop = Math.max(0, Math.min(maximumScrollTop, container.scrollTop + offset));
      if (Math.abs(desiredScrollTop - container.scrollTop) > 1) {
        container.scrollTo({ top: desiredScrollTop, behavior: "auto" });
        setScrollTop(container.scrollTop);
        stableFrameCount = 0;
      } else stableFrameCount += 1;
      if (stableFrameCount < 3) {
        frame = window.requestAnimationFrame(settleNavigation);
        return;
      }
      container.scrollIntoView({ block: "nearest", behavior: "auto" });
      target.focus({ preventScroll: true });
      setNavigationTargetID(undefined);
    };
    frame = window.requestAnimationFrame(settleNavigation);
    return () => window.cancelAnimationFrame(frame);
  }, [itemLayout, navigationTargetID]);

  return <div ref={containerRef} className="max-h-[min(60vh,44rem)] overflow-y-auto rounded-lg border bg-muted/20 [overflow-anchor:none]" onScroll={(event) => setScrollTop(event.currentTarget.scrollTop)} onWheel={() => setNavigationTargetID(undefined)} onPointerDown={() => setNavigationTargetID(undefined)} onKeyDown={() => setNavigationTargetID(undefined)} role="list" aria-label="虚拟会话事件列表"><div className="relative w-full" style={{ height: totalHeight }}>
    {itemLayout.slice(firstIndex, lastIndex).map(({ message, top }) => <div key={message.messageId} ref={(node) => registerItem(message.messageId, node)} role="listitem" className="absolute inset-x-0 top-0 px-1.5" style={{ transform: `translateY(${top}px)` }}>{renderMessage(message)}</div>)}
  </div></div>;
});

export function SessionViewer({ sessionID, onClose, onNotice, onDelete, deleteDisabled = false }: { sessionID: string; onClose: () => void; onNotice: (message: string) => void; onDelete: () => void; deleteDisabled?: boolean }) {
  const [session, setSession] = useState<Session>();
  const [failure, setFailure] = useState("");
  const [loadAttempt, setLoadAttempt] = useState(0);
  const [isLoadingSession, setIsLoadingSession] = useState(false);
  const [isLoadingMoreMessages, setIsLoadingMoreMessages] = useState(false);
  const [searchedMessageList, setSearchedMessageList] = useState<SessionMessage[] | undefined>();
  const [searchedMessageCursor, setSearchedMessageCursor] = useState<string | null>(null);
  const [searchedMessageHasMore, setSearchedMessageHasMore] = useState(false);
  const [isSearchingMessages, setIsSearchingMessages] = useState(false);
  const [messageSearchFailure, setMessageSearchFailure] = useState("");
  const [messageSearchAttempt, setMessageSearchAttempt] = useState(0);
  const [messageLoadFailure, setMessageLoadFailure] = useState("");
  const [query, setQuery] = useState("");
  const [selectedType, setSelectedType] = useState("all");
  const [pageIndex, setPageIndex] = useState(0);
  const [isCopying, setIsCopying] = useState(false);
  const [copyFallback, setCopyFallback] = useState<SessionCopyFallback>();
  const [exportTask, setExportTask] = useState<SessionExportTask>();
  const [isCancellingExport, setIsCancellingExport] = useState(false);
  const exportCancelBusyRef = useRef(false);
  const exportStatusRequestRef = useRef(0);
  const [isExpanded, setIsExpanded] = useState(false);
  const [messageExpansionMap, setMessageExpansionMap] = useState(new Map<string, boolean>());
  const [restoreCommand, setRestoreCommand] = useState<SessionRestoreCommand>();
  const [restoreNotice, setRestoreNotice] = useState("");
  const [isLoadingRestore, setIsLoadingRestore] = useState(false);
  const [pendingMessageID, setPendingMessageID] = useState<string>();
  const [messageWindow, setMessageWindow] = useState<SessionMessageWindow>();
  const [isNavigating, setIsNavigating] = useState(false);
  const [navigationFailure, setNavigationFailure] = useState("");
  const navigationRequestRef = useRef(0);
  const navigationTargetRef = useRef<string | undefined>(undefined);
  const originalPageIndexRef = useRef(0);
  const messageSearchRequestRef = useRef(0);
  const messageLoadRequestRef = useRef(0);
  const messageLoadBusyRef = useRef(false);
  const restoreRequestRef = useRef(0);
  const restoreBusyRef = useRef(false);
  const virtualMessageListRef = useRef<VirtualMessageListHandle>(null);
  const copyRequestRef = useRef(0);
  const copyBusyRef = useRef(false);
  const clearMessageWindow = useCallback(() => {
    navigationRequestRef.current += 1;
    setMessageWindow(undefined);
    setIsNavigating(false);
    setNavigationFailure("");
    navigationTargetRef.current = undefined;
    setPendingMessageID(undefined);
  }, []);
  useEffect(() => {
    clearMessageWindow();
    return () => { navigationRequestRef.current += 1; };
  }, [clearMessageWindow, sessionID, loadAttempt, query, selectedType]);
  useEffect(() => {
    copyBusyRef.current = false;
    setIsCopying(false);
    setCopyFallback(undefined);
    setExportTask(undefined);
    setIsCancellingExport(false);
    exportCancelBusyRef.current = false;
    setRestoreCommand(undefined);
    setRestoreNotice("");
    setIsLoadingRestore(false);
    restoreBusyRef.current = false;
    setPendingMessageID(undefined);
    setIsExpanded(false);
    setMessageExpansionMap(new Map());
    setPageIndex(0);
    return () => {
      copyRequestRef.current += 1;
      exportStatusRequestRef.current += 1;
      restoreRequestRef.current += 1;
    };
  }, [sessionID]);
  const refreshExportStatus = useCallback(async (operationID: string, ownerSessionID: string) => {
    const requestID = ++exportStatusRequestRef.current;
    try {
      const status = await api.operationStatus(operationID);
      if (requestID !== exportStatusRequestRef.current) return;
      if (status.operationId !== operationID || status.ownerKind !== "session" || status.ownerId !== ownerSessionID || status.operationKind !== "sync") throw new Error("导出状态与当前操作不符，请重新核对。");
      setExportTask(current => {
        if (current?.operationID !== operationID || current.sessionID !== ownerSessionID) return current;
        if (current.status && ((current.status.cancelRequested && !status.cancelRequested) || (["completed", "cancelled", "failed"].includes(current.status.status) && status.status !== current.status.status) || status.progressCurrent < current.status.progressCurrent)) return current;
        return { ...current, status, failure: undefined };
      });
    } catch (error) {
      if (requestID !== exportStatusRequestRef.current) return;
      setExportTask(current => current?.operationID === operationID && current.sessionID === ownerSessionID ? { ...current, failure: errorMessage(error) } : current);
    }
  }, []);
  useEffect(() => {
    if (!exportTask?.isPending || exportTask.sessionID !== sessionID) return;
    let disposed = false;
    let timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      await refreshExportStatus(exportTask.operationID, exportTask.sessionID);
      if (!disposed) timer = setTimeout(() => void poll(), 750);
    };
    void poll();
    return () => { disposed = true; clearTimeout(timer); };
  }, [exportTask?.operationID, exportTask?.isPending, refreshExportStatus, sessionID]);
  useEffect(() => {
    let isDisposed = false;
    setSession(undefined);
    setFailure("");
    setIsLoadingSession(true);
    void (async () => {
      try { const saved = await api.session(sessionID); if (!isDisposed) setSession(saved); }
      catch (error) { if (!isDisposed) setFailure(errorMessage(error)); }
      finally { if (!isDisposed) setIsLoadingSession(false); }
    })();
    return () => { isDisposed = true; };
  }, [sessionID, loadAttempt]);
  useEffect(() => {
    const search = query.trim();
    const messageType = selectedType === "all" ? null : selectedType;
    const requestID = ++messageSearchRequestRef.current;
    messageLoadRequestRef.current += 1;
    messageLoadBusyRef.current = false;
    setIsLoadingMoreMessages(false);
    setMessageSearchFailure("");
    setMessageLoadFailure("");
    setSearchedMessageList(search || messageType ? [] : undefined);
    setSearchedMessageCursor(null);
    setSearchedMessageHasMore(false);
    setIsSearchingMessages(Boolean(search || messageType));
    let timer: ReturnType<typeof setTimeout> | undefined;
    if (search || messageType) timer = setTimeout(() => {
      void (async () => {
        try {
          const page = await api.sessionMessages({ sessionId: sessionID, cursor: null, limit: 200, messageQuery: search || null, messageType });
          if (requestID !== messageSearchRequestRef.current) return;
          setSearchedMessageList(page.items);
          setSearchedMessageCursor(page.nextCursor ?? null);
          setSearchedMessageHasMore(page.hasMore);
        } catch (error) {
          if (requestID === messageSearchRequestRef.current) {
            setMessageSearchFailure(errorMessage(error));
            onNotice(errorMessage(error));
          }
        } finally {
          if (requestID === messageSearchRequestRef.current) setIsSearchingMessages(false);
        }
      })();
    }, 250);
    return () => {
      clearTimeout(timer);
      // 已发出的 IPC 不会被强制打断；清理代次使旧页、错误和 finally 均失效。
      messageSearchRequestRef.current += 1;
      messageLoadRequestRef.current += 1;
      messageLoadBusyRef.current = false;
    };
  }, [loadAttempt, messageSearchAttempt, onNotice, query, selectedType, sessionID]);
  const hasRemoteMessageFilter = Boolean(query.trim()) || selectedType !== "all";
  const messageList = useMemo(() => {
    return messageWindow?.messageList ?? (hasRemoteMessageFilter ? searchedMessageList ?? [] : session?.messageList ?? []);
  }, [hasRemoteMessageFilter, messageWindow, searchedMessageList, session]);
  const messageTypeList = useMemo(() => [...new Set([...Object.keys(messageTypeMap), ...(session?.messageList.map((message) => message.messageType) ?? [])])].sort(), [session]);
  const visibleMessageList = useMemo(() => messageList.slice(pageIndex * 50, (pageIndex + 1) * 50), [messageList, pageIndex]);
  const explicitStepList = useMemo(() => buildSessionStepList(messageList).filter((step) => step.isExplicit), [messageList]);
  const pageCount = Math.max(1, Math.ceil(messageList.length / 50));
  useEffect(() => {
    setPageIndex((currentPage) => Math.min(currentPage, pageCount - 1));
  }, [pageCount]);
  useEffect(() => {
    if (!pendingMessageID || !visibleMessageList.some((message) => message.messageId === pendingMessageID)) return;
    virtualMessageListRef.current?.scrollToMessage(pendingMessageID);
    setPendingMessageID(undefined);
  }, [pendingMessageID, visibleMessageList]);

  const copyContent = async (target: SessionCopyTarget = { kind: "session" }) => {
    if (copyBusyRef.current) return;
    copyBusyRef.current = true;
    const requestID = ++copyRequestRef.current;
    setIsCopying(true);
    try {
      const artifact = target.kind === "event"
        ? await api.sessionCopyEvent(sessionID, target.messageID)
        : await api.sessionCopyMarkdown(sessionID, target.kind === "turn" ? target.anchorMessageID : undefined);
      if (requestID !== copyRequestRef.current) return;
      try {
        if (typeof navigator.clipboard?.writeText !== "function") throw new Error("clipboard_unavailable");
        await navigator.clipboard.writeText(artifact.content);
        if (requestID === copyRequestRef.current) {
          setCopyFallback(undefined);
          onNotice(target.kind === "event" ? "事件内容已复制。" : target.kind === "turn" ? "完整已索引轮次 Markdown 已复制，包含该轮起止之间的全部事件。" : "完整已索引会话 Markdown 已复制，不受当前分页或筛选影响。");
        }
      } catch {
        if (requestID !== copyRequestRef.current) return;
        const title = target.kind === "event" ? "事件内容已生成" : target.kind === "turn" ? "完整轮次内容已生成" : "完整会话内容已生成";
        const description = target.kind === "event" ? "当前环境无法写入剪贴板，请手动选择下方内容复制。" : target.kind === "turn" ? "当前环境无法写入剪贴板，请手动选择下方完整轮次内容复制。" : "当前环境无法写入剪贴板，请手动选择下方完整会话内容复制。";
        setCopyFallback({ title, description, content: artifact.content });
        onNotice("剪贴板不可用，已保留可手动复制的内容。");
      }
    } catch (error) { if (requestID === copyRequestRef.current) onNotice(errorMessage(error)); }
    finally { if (requestID === copyRequestRef.current) { copyBusyRef.current = false; setIsCopying(false); } }
  };
  const loadMoreMessages = async () => {
    if (messageLoadBusyRef.current) return;
    const search = query.trim();
    if (hasRemoteMessageFilter && (!searchedMessageHasMore || !searchedMessageCursor)) return;
    if (!hasRemoteMessageFilter && (!session?.hasMoreMessages || !session.messageNextCursor)) return;
    messageLoadBusyRef.current = true;
    const requestID = ++messageLoadRequestRef.current;
    setIsLoadingMoreMessages(true);
    setMessageLoadFailure("");
    try {
      const page = await api.sessionMessages({ sessionId: sessionID, cursor: hasRemoteMessageFilter ? searchedMessageCursor : session?.messageNextCursor, limit: 200, messageQuery: search || null, messageType: selectedType === "all" ? null : selectedType });
      if (requestID !== messageLoadRequestRef.current) return;
      if (hasRemoteMessageFilter) {
        setSearchedMessageList((current) => [...(current ?? []), ...page.items]);
        setSearchedMessageCursor(page.nextCursor ?? null);
        setSearchedMessageHasMore(page.hasMore);
      } else {
        setSession((current) => current ? {
          ...current,
          messageList: [...current.messageList, ...page.items],
          hasMoreMessages: page.hasMore,
          messageNextCursor: page.nextCursor,
        } : current);
      }
    } catch (error) {
      if (requestID === messageLoadRequestRef.current) {
        setMessageLoadFailure(errorMessage(error));
        onNotice(errorMessage(error));
      }
    } finally {
      if (requestID === messageLoadRequestRef.current) { messageLoadBusyRef.current = false; setIsLoadingMoreMessages(false); }
    }
  };
  const downloadMarkdown = async () => {
    if (copyBusyRef.current) return;
    copyBusyRef.current = true;
    const requestID = ++copyRequestRef.current;
    const operationID = crypto.randomUUID();
    exportCancelBusyRef.current = false;
    setIsCancellingExport(false);
    setExportTask({ operationID, sessionID, isPending: true });
    setIsCopying(true);
    try {
      const result = await api.sessionExportMarkdownTask(operationID, sessionID);
      if (requestID !== copyRequestRef.current) return;
      if (result.operationId !== operationID) throw new Error("导出结果与当前操作不符，未生成下载。");
      const artifact = result.artifact;
      downloadBlob(new Blob([artifact.content], { type: "text/markdown;charset=utf-8" }), artifact.fileName);
      onNotice("Markdown 文件已生成。");
    } catch (error) { if (requestID === copyRequestRef.current) onNotice(errorMessage(error)); }
    finally { if (requestID === copyRequestRef.current) {
      copyBusyRef.current = false; setIsCopying(false);
      setExportTask(current => current?.operationID === operationID ? { ...current, isPending: false } : current);
      void refreshExportStatus(operationID, sessionID);
    } }
  };
  const cancelExport = async () => {
    if (!exportTask || exportCancelBusyRef.current || !exportTask.status?.cancellable || exportTask.status.cancelRequested) return;
    exportCancelBusyRef.current = true;
    const requestID = copyRequestRef.current;
    setIsCancellingExport(true);
    try {
      const status = await api.cancelOperation(exportTask.operationID);
      if (requestID !== copyRequestRef.current) return;
      if (status.operationId !== exportTask.operationID || status.ownerKind !== "session" || status.ownerId !== sessionID || status.operationKind !== "sync") throw new Error("取消回执与当前导出不符，请核对原操作。");
      exportStatusRequestRef.current += 1;
      setExportTask(current => current?.operationID === exportTask.operationID ? { ...current, status, failure: undefined } : current);
    } catch (error) {
      if (requestID === copyRequestRef.current) setExportTask(current => current?.operationID === exportTask.operationID ? { ...current, failure: errorMessage(error) } : current);
    } finally {
      if (requestID === copyRequestRef.current) { exportCancelBusyRef.current = false; setIsCancellingExport(false); }
    }
  };
  const loadRestoreCommand = async () => {
    if (restoreBusyRef.current || !session) return;
    restoreBusyRef.current = true;
    const requestID = ++restoreRequestRef.current;
    setIsLoadingRestore(true);
    setRestoreCommand(undefined);
    setRestoreNotice("");
    try {
      const command = await api.sessionRestoreCommand(sessionID);
      if (requestID !== restoreRequestRef.current) return;
      if (command.sessionId !== sessionID || command.toolId !== session.toolId) throw new Error("恢复命令与当前会话或工具不符，未复制。");
      setRestoreCommand(command);
      try {
        if (typeof navigator.clipboard?.writeText !== "function") throw new Error("clipboard_unavailable");
        await navigator.clipboard.writeText(command.commandLine);
        if (requestID === restoreRequestRef.current) onNotice("恢复命令已复制，请在对应工具的终端中确认后执行。");
      } catch {
        if (requestID === restoreRequestRef.current) setRestoreNotice("恢复命令已生成，但当前环境无法写入剪贴板。请手动选择并复制下方命令；执行前仍需在对应工具终端中确认。");
      }
    } catch (error) { if (requestID === restoreRequestRef.current) onNotice(errorMessage(error)); }
    finally { if (requestID === restoreRequestRef.current) { restoreBusyRef.current = false; setIsLoadingRestore(false); } }
  };
  const jumpToEvent = (messageID: string) => {
    const messageIndex = messageList.findIndex((message) => message.messageId === messageID);
    if (messageIndex < 0) return;
    setMessageExpansionMap((current) => new Map(current).set(messageID, true));
    setPageIndex(Math.floor(messageIndex / 50));
    setPendingMessageID(messageID);
  };

  const navigateToEvent = async (messageID: string) => {
    const requestID = ++navigationRequestRef.current;
    navigationTargetRef.current = messageID;
    setIsNavigating(true);
    setNavigationFailure("");
    try {
      const saved = await api.sessionMessageWindow(sessionID, messageID);
      if (requestID !== navigationRequestRef.current) return;
      if (saved.sessionId !== sessionID || saved.anchorMessageId !== messageID || !saved.messageList.some(item => item.messageId === messageID)) throw new Error("事件定位结果与当前会话或锚点不符，请重新读取大纲。");
      if (!messageWindow) originalPageIndexRef.current = pageIndex;
      setMessageWindow(saved);
      setMessageExpansionMap(current => new Map(current).set(messageID, true));
      setPageIndex(0);
      setPendingMessageID(messageID);
    } catch (error) {
      if (requestID === navigationRequestRef.current) setNavigationFailure(errorMessage(error));
    } finally {
      if (requestID === navigationRequestRef.current) setIsNavigating(false);
    }
  };

  const renderMessageCard = (message: SessionMessage) => <Card id={`session-event-${message.messageId}`} tabIndex={-1} size="sm" className={`scroll-mt-4 focus:outline-none focus:ring-2 focus:ring-ring focus:ring-offset-2 ${message.messageType === "error" ? "ring-1 ring-destructive" : ""}`}>
    <details open={messageExpansionMap.get(message.messageId) ?? isExpanded}>
      <summary className="cursor-pointer px-4 pt-3 text-sm font-medium focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2" onClick={(event) => {
        event.preventDefault();
        setMessageExpansionMap((current) => new Map(current).set(message.messageId, !(current.get(message.messageId) ?? isExpanded)));
      }}>#{message.sequence} · {messageTypeMap[message.messageType] ?? message.messageType}<span className="ml-2 text-xs font-normal text-muted-foreground">{message.content?.slice(0, 60) || "结构化事件"}</span></summary>
<CardContent className="mt-3 space-y-3 px-4">{message.createdAt !== null && message.createdAt !== undefined && <p className="text-xs text-muted-foreground">{formatUTC(message.createdAt)}</p>}{structuredSummary(message) && <p className="rounded-md bg-muted/50 px-3 py-2 text-sm text-muted-foreground">{structuredSummary(message)}</p>}{message.content && <pre className="whitespace-pre-wrap break-words font-sans text-sm leading-6">{message.content}</pre>}{message.messageType === "image" && <SessionImage key={message.messageId} message={message} />}<details className="rounded bg-muted/50 p-3"><summary className="cursor-pointer text-xs text-muted-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2">原始事件元数据（已脱敏）</summary><pre className="mt-2 overflow-x-auto whitespace-pre-wrap break-all text-xs">{JSON.stringify(message.metadataJson, null, 2)}</pre></details><Button variant="ghost" disabled={isCopying} onClick={() => void copyContent({ kind: "event", messageID: message.messageId })}>复制此事件</Button></CardContent>
    </details>
  </Card>;

  const exportStatus = exportTask?.status;
  const exportStatusLabel = exportStatus?.cancelRequested && exportStatus.status !== "cancelled" ? "已请求取消，等待当前安全边界结束。"
    : exportStatus?.status === "cancelled" ? "导出已取消，未生成下载。"
      : exportStatus?.status === "completed" ? "内容生成与安全检查已完成；下载由当前请求接收。"
        : exportStatus?.status === "failed" ? `导出失败：${exportStatus.errorCode ?? "原因未知"}`
          : exportStatus?.progressTotal && exportStatus.progressCurrent === exportStatus.progressTotal - 1 ? "正在核对导出内容与当前凭据…"
            : exportStatus?.progressTotal ? "正在生成全部已索引事件的 Markdown…" : "正在准备导出并读取完整索引…";
  return <Dialog title={session?.title || "会话详情"} onClose={onClose}>
    {exportTask && exportTask.sessionID === sessionID && <Card size="sm"><CardHeader><CardTitle>Markdown 导出任务</CardTitle><CardDescription>进度包含索引读取、事件生成和最终安全检查；完成表示内容生成，不代表系统已保存文件。</CardDescription></CardHeader><CardContent className="space-y-3">
      <p role="status" aria-live="polite" className="text-sm">{exportStatusLabel}</p>
      <Progress aria-label="导出工作进度" value={exportStatus?.progressTotal ? exportStatus.progressCurrent / exportStatus.progressTotal * 100 : null} />
      <p className="text-xs text-muted-foreground">{exportStatus?.progressTotal ? `工作单元 ${exportStatus.progressCurrent} / ${exportStatus.progressTotal}；最后一个单元为安全检查，不表示字节扫描百分比。` : "后台登记后可查询状态并请求取消。"}取消会等待当前读取、编码或安全检查结束；离开页面不会停止后台任务。</p>
      {exportTask.failure && <Alert variant="destructive"><AlertTitle>导出进度暂不可核实</AlertTitle><AlertDescription>进度查询失败：{exportTask.failure}。可核对原状态；不会据此重新发起下载。</AlertDescription></Alert>}
      <div className="flex flex-wrap gap-2"><Button variant="outline" disabled={!exportTask.isPending || !exportStatus?.cancellable || exportStatus.cancelRequested || isCancellingExport} aria-busy={isCancellingExport} onClick={() => void cancelExport()}>{isCancellingExport ? "正在请求取消…" : "请求取消导出"}</Button><Button variant="ghost" onClick={() => void refreshExportStatus(exportTask.operationID, exportTask.sessionID)}>核对导出状态</Button></div>
      <p className="break-all text-xs text-muted-foreground">操作编号：{exportTask.operationID}</p>
    </CardContent></Card>}
    {failure && <Alert variant="destructive" className="flex flex-wrap items-center justify-between gap-3"><div><AlertTitle>会话读取失败</AlertTitle><AlertDescription>{failure}</AlertDescription></div><Button variant="outline" className="min-h-9 border-destructive/50 text-destructive" disabled={isLoadingSession} onClick={() => setLoadAttempt((attempt) => attempt + 1)}>重新读取</Button></Alert>}
    {!session && !failure && <p role="status" aria-live="polite" className="py-8 text-center text-sm text-muted-foreground">正在读取实际会话消息…</p>}
    {session && <>
      <p className="break-all text-xs text-muted-foreground">{session.toolId} · {session.sourceSessionId}<br />目录：{session.directory ?? "未知"} · {session.messageCount} 个事件</p>
      <div className="mt-4 flex flex-wrap gap-2"><Button variant="outline" disabled={isCopying} aria-busy={isCopying} onClick={() => void copyContent()}>{isCopying ? "复制中…" : "复制完整已索引会话"}</Button><Button variant="outline" disabled={isCopying} aria-busy={isCopying} onClick={() => void downloadMarkdown()}>{isCopying ? "生成中…" : "下载 Markdown"}</Button><Button variant="outline" disabled={isLoadingRestore} aria-busy={isLoadingRestore} onClick={() => void loadRestoreCommand()}>{isLoadingRestore ? "正在核实工具版本…" : "复制恢复命令"}</Button><Button variant="outline" onClick={() => { setIsExpanded(!isExpanded); setMessageExpansionMap(new Map()); }}>{isExpanded ? "全部折叠" : "全部展开"}</Button><Button variant="destructive" className="min-h-11" disabled={deleteDisabled} onClick={onDelete}>删除索引</Button></div>
      {copyFallback && <Card size="sm" className="mt-3 border-amber-500/50 bg-amber-500/5"><CardHeader><CardTitle>{copyFallback.title}</CardTitle><CardDescription>{copyFallback.description}</CardDescription></CardHeader><CardContent className="space-y-2"><Textarea readOnly value={copyFallback.content} aria-label={copyFallback.title} className="max-h-[min(50vh,28rem)] min-h-40 resize-y overflow-y-auto font-mono text-xs leading-5" /><Button variant="ghost" className="min-h-9" onClick={() => setCopyFallback(undefined)}>收起手动复制内容</Button></CardContent></Card>}
      {restoreCommand && <Card size="sm" className="mt-3 bg-muted/40"><CardHeader><CardTitle>恢复命令</CardTitle><CardDescription>{restoreCommand.toolId} · 已核实版本 {restoreCommand.toolVersion} · {restoreCommand.executableSource === "agent_dock" ? `Agent Dock 受管版本（修订 ${restoreCommand.managedRevision}）` : "PATH 安装"}</CardDescription></CardHeader><CardContent><p className="mb-2 text-xs text-muted-foreground">请在与 Agent Dock 相同的工具配置环境中运行。{restoreCommand.executableSource === "agent_dock" && "命令使用受管版本的绝对路径；切换版本或文件变化后，请重新生成。"}</p>{restoreNotice && <Alert variant="destructive" className="mb-3"><AlertTitle>恢复命令未自动复制</AlertTitle><AlertDescription>{restoreNotice}</AlertDescription></Alert>}<code className="block select-all break-all rounded-md border bg-background p-3 text-xs">{restoreCommand.commandLine}</code><Button className="mt-2 min-h-11" variant="ghost" disabled={isLoadingRestore} aria-busy={isLoadingRestore} onClick={() => void loadRestoreCommand()}>再次核实并复制</Button></CardContent></Card>}
      <Card size="sm" className="my-4"><CardContent className="grid gap-3 sm:grid-cols-[minmax(0,1fr)_12rem_auto]">
        <Input id="session-viewer-search" value={query} maxLength={200} onChange={(event) => { clearMessageWindow(); setQuery(event.target.value); setPageIndex(0); }} placeholder="会话内搜索文本或元数据" aria-label="会话内搜索" />
        <label htmlFor="session-viewer-type" className="text-xs text-muted-foreground">事件类型
          <Select value={selectedType} onValueChange={(value) => { clearMessageWindow(); setSelectedType(value); setPageIndex(0); }}><SelectTrigger id="session-viewer-type" className="mt-1 min-h-11 w-full" aria-label="按事件类型筛选"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="all">全部类型</SelectItem>{messageTypeList.map((type) => <SelectItem key={type} value={type}>{messageTypeMap[type] ?? type}</SelectItem>)}</SelectContent></Select>
        </label>
        <Button type="button" variant="ghost" className="min-h-11 justify-self-start" disabled={!query && selectedType === "all"} onClick={() => { clearMessageWindow(); setQuery(""); setSelectedType("all"); setPageIndex(0); }}>清除会话内筛选</Button>
      </CardContent></Card>
      <div role="status" aria-live="polite" className="mb-3 text-xs text-muted-foreground">{messageWindow ? `当前为事件定位窗口，共 ${messageWindow.messageList.length} 个上下文事件，不应用正文筛选。` : isSearchingMessages ? (query.trim() ? "正在搜索全部已索引事件…" : "正在筛选全部已索引事件…") : messageSearchFailure ? "会话内搜索失败，请重试。" : hasRemoteMessageFilter ? `已加载 ${messageList.length} 个匹配事件${searchedMessageHasMore ? "，仍有更多匹配结果" : "，已读取全部匹配结果"}` : `已加载 ${session.messageList.length} / ${session.messageCount} 个事件${session.hasMoreMessages ? "，仍有更多事件" : ""}`}{!messageWindow && selectedType !== "all" ? ` · ${messageTypeMap[selectedType] ?? selectedType}` : ""}</div>
      {!messageWindow && messageSearchFailure && <Alert variant="destructive" className="mb-4"><AlertTitle>会话内搜索失败</AlertTitle><AlertDescription><p className="break-words">{messageSearchFailure}</p><Button variant="outline" className="mt-2" onClick={() => setMessageSearchAttempt((attempt) => attempt + 1)}>重试会话内搜索</Button></AlertDescription></Alert>}
      <SessionOutline key={sessionID} sessionID={sessionID} disabled={isNavigating} messageTypeMap={messageTypeMap} onNavigate={(messageID) => void navigateToEvent(messageID)} />
      {isNavigating && <p role="status" aria-live="polite" className="mb-3 text-sm text-muted-foreground">正在定位事件并读取上下文…</p>}
      {navigationFailure && <Alert variant="destructive" className="mb-4"><AlertTitle>事件定位失败</AlertTitle><AlertDescription><p className="break-words">{navigationFailure} 当前已成功读取的正文保持不变。</p><Button type="button" variant="outline" disabled={isNavigating} onClick={() => { if (navigationTargetRef.current) void navigateToEvent(navigationTargetRef.current); }}>重试事件定位</Button></AlertDescription></Alert>}
      {messageWindow && <Card size="sm" className="mb-4"><CardHeader><CardTitle>事件定位窗口</CardTitle><CardDescription>事件 #{messageWindow.messageList[0]?.sequence}–{messageWindow.messageList[messageWindow.messageList.length - 1]?.sequence}；前后移动将读取新的上下文，原筛选结果保持。</CardDescription></CardHeader><CardContent className="flex flex-wrap gap-2"><Button type="button" variant="outline" disabled={isNavigating || !messageWindow.hasEarlier} onClick={() => void navigateToEvent(messageWindow.messageList[0].messageId)}>更早的事件</Button><Button type="button" variant="outline" disabled={isNavigating || !messageWindow.hasLater} onClick={() => void navigateToEvent(messageWindow.messageList[messageWindow.messageList.length - 1].messageId)}>更晚的事件</Button><Button type="button" variant="outline" onClick={() => { clearMessageWindow(); setPageIndex(originalPageIndexRef.current); }}>返回原筛选列表</Button></CardContent></Card>}
      <Card size="sm" className="mb-4"><CardHeader><CardTitle>显式步骤摘要</CardTitle><CardDescription>已加载事件包含 {explicitStepList.length} 个步骤，按原始事件序号排列。Codex 完整轮次复制由后端核实起止，不受当前分页或筛选影响。</CardDescription></CardHeader><CardContent>{explicitStepList.length ? <div className="space-y-2">{explicitStepList.map((step, index) => { const firstMessage = step.messageList[0]; const lastMessage = step.messageList[step.messageList.length - 1] ?? firstMessage; const hasError = sessionStepHasFailure(step); const isPending = sessionStepHasPendingToolCall(step); const toolMessage = step.messageList.find((message) => message.messageType === "tool_call"); return <details key={`${step.key}-${firstMessage.messageId}`} className="rounded-md border p-3"><summary className="flex cursor-pointer list-none items-center gap-2 text-xs focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2"><span>步骤 {index + 1} · 事件 {firstMessage.sequence}–{lastMessage.sequence}</span><Badge variant={hasError ? "destructive" : "secondary"}>{hasError ? "含失败事件" : isPending ? "等待工具结果" : `${step.messageList.length} 个事件`}</Badge></summary>{toolMessage && <p className="mt-2 text-xs text-muted-foreground">{structuredSummary(toolMessage)}</p>}{isPending && <p role="status" className="mt-2 text-xs text-muted-foreground">原始日志尚未提供该调用的结果；不将其标记为成功。</p>}{session.toolId === "codex" && step.key.startsWith("turn:") && <Button className="mt-3" variant="outline" disabled={isCopying} aria-busy={isCopying} onClick={() => void copyContent({ kind: "turn", anchorMessageID: firstMessage.messageId })}>复制完整轮次</Button>}<nav aria-label={`步骤 ${index + 1} 事件`} className="mt-3 flex flex-wrap gap-2">{step.messageList.map((message) => <Button key={message.messageId} type="button" variant="outline" size="sm" onClick={() => jumpToEvent(message.messageId)}>#{message.sequence} {messageTypeMap[message.messageType] ?? message.messageType}</Button>)}</nav></details>; })}</div> : <p className="text-xs text-muted-foreground">当前已加载事件没有显式轮次 ID 或可唯一匹配的工具调用 ID；为避免误判，事件仍按原始顺序逐条展示。</p>}</CardContent></Card>
      <VirtualMessageList ref={virtualMessageListRef} messageList={visibleMessageList} resetKey={JSON.stringify([sessionID, query.trim(), selectedType, pageIndex, messageWindow?.anchorMessageId])} renderMessage={renderMessageCard} />
      {!messageList.length && !isSearchingMessages && !messageSearchFailure && <p className="py-8 text-center text-sm text-muted-foreground">没有匹配事件。</p>}
      <div className="mt-5 flex items-center justify-between gap-3"><Button variant="outline" disabled={!pageIndex} onClick={() => setPageIndex(pageIndex - 1)}>上一页</Button><span className="text-xs text-muted-foreground">第 {pageIndex + 1} / {pageCount} 页，每页 50 个事件</span><Button variant="outline" disabled={pageIndex + 1 >= pageCount} onClick={() => setPageIndex(pageIndex + 1)}>下一页</Button></div>
      {!messageWindow && ((hasRemoteMessageFilter && searchedMessageHasMore) || (!hasRemoteMessageFilter && session.hasMoreMessages)) && <Button className="mt-3" variant="outline" disabled={isLoadingMoreMessages} aria-busy={isLoadingMoreMessages} onClick={() => void loadMoreMessages()}>{isLoadingMoreMessages ? "正在加载更多事件…" : hasRemoteMessageFilter ? query.trim() ? "加载更多搜索结果" : "加载更多筛选结果" : "加载更多事件"}</Button>}
      {!messageWindow && messageLoadFailure && <Alert variant="destructive" className="mt-3"><AlertTitle>更多事件读取失败</AlertTitle><AlertDescription><p className="break-words">{messageLoadFailure}</p><Button variant="outline" className="mt-2" disabled={isLoadingMoreMessages} onClick={() => void loadMoreMessages()}>重试读取更多事件</Button></AlertDescription></Alert>}
      <p className="mt-4 text-xs text-muted-foreground">按原始事件展示；工具轮次和步骤契约未核实时，不推断完整轮次或执行成功。</p>
    </>}
  </Dialog>;
}
