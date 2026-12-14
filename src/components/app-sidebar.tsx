import { NavLink } from "react-router-dom";
import { Button } from "./ui/button";
import { pagePathMap, sidebarNavigation, sidebarPageKey, type PageKey } from "../routes";

type AppSidebarProps = {
  page: PageKey;
  connected: boolean;
  pendingProjectApplyCount: number;
  onNavigate: (page: PageKey) => void;
};

export function AppSidebar({ page, connected, pendingProjectApplyCount, onNavigate }: AppSidebarProps) {
  const activePage = sidebarPageKey(page);
  return <aside className="flex h-auto w-full shrink-0 flex-col border-b bg-card/95 p-2 shadow-[0_4px_18px_-18px_rgba(15,23,42,0.45)] backdrop-blur sm:sticky sm:top-0 sm:z-30 sm:h-screen sm:w-60 sm:border-b-0 sm:border-r sm:p-4 sm:shadow-[4px_0_18px_-18px_rgba(15,23,42,0.45)]">
    <div className="mb-3 flex items-center justify-center gap-3 px-1 pt-1 sm:mb-7 sm:justify-start sm:px-2 sm:pt-2"><div className="flex size-9 shrink-0 items-center justify-center rounded-xl bg-primary font-bold text-primary-foreground shadow-sm">A</div><div className="min-w-0"><strong className="block truncate tracking-tight">Agent Dock</strong><span className="hidden text-xs text-muted-foreground sm:block">本地 AI 工作区</span></div></div>
    <nav aria-label="主导航" className="flex gap-1 overflow-x-auto p-1 sm:block sm:min-h-0 sm:flex-1 sm:space-y-1 sm:overflow-y-auto sm:p-0">{sidebarNavigation.map(({ label: groupLabel, itemList }, groupIndex) => <div key={groupLabel} className="contents sm:block"><p className={`mb-1 hidden px-3 text-[10px] font-semibold uppercase tracking-[0.16em] text-muted-foreground sm:block ${groupIndex === 0 ? "mt-0" : "mt-5"}`}>{groupLabel}</p>{itemList.map(({ key, label, icon: Icon }) => { const isActive = activePage === key; return <div key={key} className="shrink-0"><Button asChild variant="ghost" className={`relative flex min-h-11 w-[4.5rem] flex-col items-center justify-center gap-0 rounded-lg px-1 py-1 text-[10px] leading-4 transition-colors duration-150 sm:w-full sm:flex-row sm:justify-start sm:gap-3 sm:px-3 sm:py-2 sm:text-sm sm:leading-normal ${isActive ? "bg-primary/10 font-semibold text-primary shadow-sm before:absolute before:inset-x-2 before:bottom-0 before:h-0.5 before:rounded-full before:bg-primary sm:before:inset-y-2 sm:before:bottom-auto sm:before:left-0 sm:before:h-auto sm:before:w-0.5" : "text-muted-foreground hover:bg-muted hover:text-foreground"}`}><NavLink end to={pagePathMap[key]} aria-label={key === "projects" && pendingProjectApplyCount ? `${label}，${pendingProjectApplyCount} 个待处理操作` : label} title={label} aria-current={isActive ? "page" : undefined} onClick={(event) => { if (isActive && page === key) return; event.preventDefault(); onNavigate(key); }} className="flex min-h-11 w-full items-center justify-center gap-0 sm:justify-start sm:gap-3"><Icon size={17} aria-hidden="true" /><span className="min-w-0 sm:flex-1 sm:text-left">{label}</span>{key === "projects" && pendingProjectApplyCount > 0 && <span className="absolute right-1 top-0 rounded-full bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-amber-800 dark:text-amber-100 sm:static" aria-label={`${pendingProjectApplyCount} 个待处理操作`}>{pendingProjectApplyCount}</span>}</NavLink></Button></div>; })}</div>)}</nav>
    <div className="mt-6 hidden border-t pt-4 text-xs text-muted-foreground sm:block"><p className="mb-2 px-3 font-medium text-foreground">持续建设</p><p className="px-3 leading-7">工具投影 · 资源同步<br />生产契约 · 云同步与 CLI</p></div>
    <div className="mt-auto px-1 text-xs text-muted-foreground sm:px-2"><div className="mb-2 flex items-center justify-center gap-2 sm:justify-start" role="status" aria-live="polite" aria-label={connected ? "已连接本地数据库" : "未连接本地数据库"}><span aria-hidden="true" className={`size-2 shrink-0 rounded-full ${connected ? "bg-emerald-500" : "bg-amber-500"}`} /><span className="hidden sm:inline">{connected ? "已连接本地数据库" : "未连接本地数据库"}</span></div><p className="hidden sm:block">Agent Dock 0.1.0</p></div>
  </aside>;
}
