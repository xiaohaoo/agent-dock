import { useEffect, useRef, useState } from "react";
import { useNavigate, useSearchParams } from "react-router-dom";
import { ArrowLeft, FileCheck2, GitBranch } from "lucide-react";
import { api, errorMessage } from "../api";
import type { OperationStatusResponse, SkillInstallResult } from "../api";
import { skillGithubInstallPath } from "../routes";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Input } from "./ui/input";
import { Progress } from "./ui/progress";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import type { SkillGithubDirectoriesView } from "../api";

const uuidV4 = /^[\da-f]{8}-[\da-f]{4}-4[\da-f]{3}-[89ab][\da-f]{3}-[\da-f]{12}$/i;
const terminalStatusList = ["completed", "failed", "cancelled", "not_published", "rolled_back", "recovery_required"];

function validRepositoryPath(value: string): boolean {
  return !value || (value.length <= 512 && !value.startsWith("/") && !value.endsWith("/") && !value.includes("\\") && !value.includes(":") && !value.split("/").some((part) => !part || part === "." || part === "..") && [...value].every((char) => char.charCodeAt(0) >= 32));
}

function validGithubURL(value: string): boolean {
  try {
    const url = new URL(value);
    const partList = url.pathname.split("/").filter(Boolean);
    return url.protocol === "https:" && url.hostname === "github.com" && !url.username && !url.password && !url.search && !url.hash && partList.length === 2 && partList.every((part) => part !== "." && part !== ".." && !/[\u0000-\u001f\u007f]/.test(part));
  } catch {
    return false;
  }
}

export function SkillGithubInstaller({ connected, busy, onBusyChange, onDirty, onLeave, onClose, onInstalled }: {
  connected: boolean;
  busy: boolean;
  onBusyChange: (value: boolean) => void;
  onDirty: (value: boolean) => void;
  onLeave: (action: () => void) => void;
  onClose: () => void;
  onInstalled: (result: SkillInstallResult) => void;
}) {
  const [query, setQuery] = useSearchParams();
  const navigate = useNavigate();
  const repositoryID = query.get("repositoryId") ?? "";
  const repositoryURL = query.get("repositoryUrl") ?? "";
  const branch = query.get("branch") ?? "";
  const operationID = query.get("operationId") ?? "";
  const skillID = query.get("skillId") ?? "";
  const initialRepositoryPath = query.get("repositoryPath") ?? "";
  const initialTreeSHA = query.get("expectedTreeSha") ?? "";
  const repositoryPathListValid = query.getAll("repositoryPath").length <= 1;
  const hasOperation = query.has("operationId") || query.has("skillId");
  const isValidSelection = query.getAll("repositoryId").length === 1 && query.getAll("repositoryUrl").length === 1 && query.getAll("branch").length === 1 && uuidV4.test(repositoryID) && validGithubURL(repositoryURL) && branch.length > 0 && branch.length <= 200 && !branch.includes("..") && !/[\u0000-\u001f\u007f]/.test(branch) && repositoryPathListValid && validRepositoryPath(initialRepositoryPath) && query.getAll("expectedTreeSha").length <= 1 && (!query.has("expectedTreeSha") || /^[\da-f]{40}$/.test(initialTreeSHA)) && (!hasOperation || (query.getAll("operationId").length === 1 && query.getAll("skillId").length === 1 && uuidV4.test(operationID) && uuidV4.test(skillID)));
  const [repositoryPath, setRepositoryPath] = useState(initialRepositoryPath);
  const [operation, setOperation] = useState<OperationStatusResponse>();
  const [notice, setNotice] = useState("");
  const [statusError, setStatusError] = useState("");
  const [isCancelling, setIsCancelling] = useState(false);
  const [reloadVersion, setReloadVersion] = useState(0);
  const [submitting, setSubmitting] = useState(false);
  const [directories, setDirectories] = useState<SkillGithubDirectoriesView>();
  const [expectedTreeSHA, setExpectedTreeSHA] = useState(initialTreeSHA);
  const [directoryNotice, setDirectoryNotice] = useState("");
  const [isDiscovering, setIsDiscovering] = useState(false);
  const [isCancellingDiscovery, setIsCancellingDiscovery] = useState(false);
  const directoryOperationRef = useRef<string | undefined>(undefined);
  const mountedRef = useRef(false);
  const isCompleted = operation?.status === "completed";
  const isPublishing = operation?.phase === "publishing" || operation?.phase === "committing";

  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  useEffect(() => { if (!hasOperation) setRepositoryPath(initialRepositoryPath); }, [initialRepositoryPath, hasOperation]);
  useEffect(() => { onDirty(!hasOperation && (repositoryPath !== initialRepositoryPath || expectedTreeSHA !== initialTreeSHA)); return () => onDirty(false); }, [expectedTreeSHA, hasOperation, initialRepositoryPath, initialTreeSHA, onDirty, repositoryPath]);
  useEffect(() => { setExpectedTreeSHA(initialTreeSHA); }, [initialTreeSHA, repositoryURL, branch]);
  useEffect(() => {
    setDirectories(undefined); setDirectoryNotice(""); setIsDiscovering(false); setIsCancellingDiscovery(false);
    return () => {
      const activeID = directoryOperationRef.current;
      directoryOperationRef.current = undefined;
      if (activeID) void api.skillGithubDirectoriesCancel(activeID).catch(() => {});
    };
  }, [repositoryURL, branch, connected]);

  const discoverDirectories = async () => {
    if (!connected || busy || hasOperation || !isValidSelection || directoryOperationRef.current) return;
    const nextID = crypto.randomUUID();
    directoryOperationRef.current = nextID;
    setIsDiscovering(true); setIsCancellingDiscovery(false); setDirectoryNotice(""); setDirectories(undefined); setExpectedTreeSHA("");
    try {
      const view = await api.skillGithubDirectories({ operationId: nextID, repositoryUrl: repositoryURL, branch });
      if (directoryOperationRef.current !== nextID) return;
      if (view.operationId !== nextID || view.repositoryUrl !== repositoryURL || view.branch !== branch || !/^[\da-f]{40}$/.test(view.treeSha) || view.directoryList.length > 256 || new Set(view.directoryList).size !== view.directoryList.length || view.directoryList.some((path) => !validRepositoryPath(path))) throw new Error("目录检查结果归属或路径无效，请重新检查");
      setDirectories(view); setExpectedTreeSHA(view.treeSha);
      if (view.directoryList.length === 1) setRepositoryPath(view.directoryList[0]);
    } catch (error) {
      if (directoryOperationRef.current === nextID) setDirectoryNotice(errorMessage(error));
    } finally {
      if (directoryOperationRef.current === nextID) { directoryOperationRef.current = undefined; setIsDiscovering(false); setIsCancellingDiscovery(false); }
    }
  };

  const cancelDirectoryDiscovery = async () => {
    const activeID = directoryOperationRef.current;
    if (!activeID || isCancellingDiscovery) return;
    setIsCancellingDiscovery(true);
    try {
      const accepted = await api.skillGithubDirectoriesCancel(activeID);
      if (directoryOperationRef.current === activeID && !accepted) { setDirectoryNotice("取消尚未确认，请等待原检查结果或重试取消。"); setIsCancellingDiscovery(false); }
    } catch (error) { if (directoryOperationRef.current === activeID) { setDirectoryNotice(errorMessage(error)); setIsCancellingDiscovery(false); } }
  };

  async function readStatus(currentOperationID: string, currentSkillID: string) {
    const status = await api.operationStatus(currentOperationID);
    if (status.operationId.toLowerCase() !== currentOperationID.toLowerCase() || status.operationKind !== "skill_install" || status.ownerKind !== "skill" || status.ownerId?.toLowerCase() !== currentSkillID.toLowerCase()) throw new Error("安装状态归属不符，请保留原操作地址并重新查询。");
    return status;
  }

  useEffect(() => {
    if (!connected || !hasOperation || !isValidSelection) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    setOperation(undefined); setStatusError("");
    const poll = async () => {
      try {
        const status = await readStatus(operationID, skillID);
        if (!active) return;
        setOperation(status); setStatusError("");
        if (terminalStatusList.includes(status.status)) return;
      } catch (error) {
        if (active) { setOperation(undefined); setStatusError(`暂时无法读取后台状态：${errorMessage(error)}`); }
        return;
      }
      if (active) timer = setTimeout(() => void poll(), 500);
    };
    timer = setTimeout(() => void poll(), 200);
    return () => { active = false; if (timer) clearTimeout(timer); };
  }, [connected, hasOperation, isValidSelection, operationID, reloadVersion, skillID]);

  const submit = async () => {
    const normalizedPath = repositoryPath.trim();
    if (!connected || busy || submitting || hasOperation || !isValidSelection || directoryOperationRef.current) return;
    if (directories && !directories.directoryList.includes(normalizedPath)) { setNotice("请从已检查快照中选择有效的 Skill 目录。"); return; }
    if (!validRepositoryPath(normalizedPath)) { setNotice("目录必须是受控的相对路径；仓库根目录请留空。"); return; }
    setSubmitting(true); onBusyChange(true); setNotice(""); setStatusError(""); setOperation(undefined);
    const nextOperationID = crypto.randomUUID();
    const nextSkillID = crypto.randomUUID();
    try {
      const nextQuery = new URLSearchParams(query);
      nextQuery.set("operationId", nextOperationID); nextQuery.set("skillId", nextSkillID);
      if (normalizedPath) nextQuery.set("repositoryPath", normalizedPath); else nextQuery.delete("repositoryPath");
      if (expectedTreeSHA) nextQuery.set("expectedTreeSha", expectedTreeSHA); else nextQuery.delete("expectedTreeSha");
      setQuery(nextQuery, { replace: true, state: { navigationIntent: "record-operation" } });
      const installed = await api.installSkill({ operationId: nextOperationID, skillId: nextSkillID, source: "github_repository", repositoryId: repositoryID, repositoryUrl: repositoryURL, branch, repositoryPath: normalizedPath || null, ...(expectedTreeSHA ? { expectedTreeSha: expectedTreeSHA } : {}), confirm: true });
      if (installed.operationId.toLowerCase() !== nextOperationID.toLowerCase() || installed.skillId.toLowerCase() !== nextSkillID.toLowerCase() || installed.repositoryId?.toLowerCase() !== repositoryID.toLowerCase() || installed.source !== "github_repository" || installed.sourceUrl !== repositoryURL || installed.branch !== branch || installed.status !== "completed") throw new Error("安装结果归属或状态无效，请查询原操作。");
      if ((expectedTreeSHA && installed.installedVersion !== expectedTreeSHA) || ((expectedTreeSHA || normalizedPath) && installed.repositoryPath !== normalizedPath)) throw new Error("安装结果与已确认快照或目录不一致，请查询原操作。");
      if (mountedRef.current) { onDirty(false); onInstalled(installed); }
    } catch (error) {
      if (!mountedRef.current) return;
      setNotice(errorMessage(error));
      try { setOperation(await readStatus(nextOperationID, nextSkillID)); setReloadVersion((value) => value + 1); }
      catch (statusReadError) { setStatusError(`暂时无法读取后台状态：${errorMessage(statusReadError)}`); }
    } finally { if (mountedRef.current) { setSubmitting(false); onBusyChange(false); } }
  };

  const cancel = async () => {
    if (!operation || !operation.cancellable || operation.cancelRequested || isPublishing || terminalStatusList.includes(operation.status) || isCancelling) return;
    setIsCancelling(true); const ownsBusy = !submitting; if (ownsBusy) onBusyChange(true);
    try {
      const current = await readStatus(operationID, skillID);
      if (!mountedRef.current) return;
      if (!current.cancellable || current.cancelRequested || ["publishing", "committing"].includes(current.phase ?? "") || terminalStatusList.includes(current.status)) { setReloadVersion((value) => value + 1); return; }
      const status = await api.cancelOperation(operationID);
      if (status.operationId.toLowerCase() !== operationID.toLowerCase() || status.operationKind !== "skill_install" || status.ownerKind !== "skill" || status.ownerId?.toLowerCase() !== skillID.toLowerCase()) throw new Error("取消结果归属不符，请重新查询安装状态。");
      if (mountedRef.current) { setOperation(status); setReloadVersion((value) => value + 1); }
    } catch (error) { if (mountedRef.current) { setOperation(undefined); setStatusError(errorMessage(error)); } }
    finally { if (mountedRef.current) { setIsCancelling(false); if (ownsBusy) onBusyChange(false); } }
  };

  const retryPath = (() => { const retryQuery = new URLSearchParams(query); retryQuery.delete("operationId"); retryQuery.delete("skillId"); return `${skillGithubInstallPath}?${retryQuery}`; })();
  return <div className="max-w-3xl space-y-5"><div className="flex flex-wrap items-start justify-between gap-4"><div><h2 className="text-2xl font-semibold">从 GitHub 安装 Skill</h2><p className="mt-2 text-sm leading-6 text-muted-foreground">固定仓库、分支和对象快照后下载，发布前校验 SKILL.md、路径和内容哈希。</p></div><Button variant="outline" disabled={busy || isCancelling} onClick={onClose}><ArrowLeft size={16} aria-hidden="true" />返回 Skills</Button></div>
    {!connected ? <p role="status" className="text-sm text-muted-foreground">连接本地数据库后安装或查询 Skill。</p> : !isValidSelection ? <Card role="alert"><CardContent><p className="text-sm leading-6">安装地址无效，需要有效的 GitHub 仓库、分支和仓库 ID；操作地址还必须包含有效的操作 ID 与 Skill ID。请从 Skills 候选重新打开。</p></CardContent></Card> : <Card><CardHeader><CardTitle>{hasOperation ? "安装操作" : "确认 GitHub Skill"}</CardTitle><CardDescription>{hasOperation ? "刷新此地址会查询原操作，远端文件内容不会保存到浏览器。" : "下载前会固定 GitHub tree/blob 对象并核对声明大小。"}</CardDescription></CardHeader><CardContent><form onSubmit={(event) => { event.preventDefault(); void submit(); }}>
      {!hasOperation && <fieldset disabled={busy || isDiscovering} className="space-y-4"><legend className="sr-only">GitHub Skill 安装参数</legend><div className="rounded-xl border bg-muted/40 p-4"><div className="mb-3 flex items-center gap-2 text-sm font-medium"><GitBranch size={18} aria-hidden="true" />仓库来源</div><dl className="grid gap-3 text-sm sm:grid-cols-[7rem_1fr]"><dt className="text-muted-foreground">仓库</dt><dd className="break-all font-mono">{repositoryURL}</dd><dt className="text-muted-foreground">默认分支</dt><dd className="break-all font-mono">{branch}</dd><dt className="text-muted-foreground">仓库 ID</dt><dd className="break-all font-mono text-xs">{repositoryID}</dd></dl></div><label className="block text-sm font-medium" htmlFor="skill-github-repository-path">Skill 相对目录 <span className="font-normal text-muted-foreground">（可选）</span><Input id="skill-github-repository-path" className="mt-2 border-muted-foreground/70 font-mono placeholder:text-muted-foreground" value={repositoryPath} maxLength={512} placeholder="留空表示自动选择或仓库根目录" aria-describedby={notice ? "skill-github-path-help skill-github-notice" : "skill-github-path-help"} onChange={(event) => setRepositoryPath(event.target.value)} /><span id="skill-github-path-help" className="mt-2 block text-xs font-normal leading-5 text-muted-foreground">仓库包含多个 SKILL.md 时可检查目录后选择，也可填写已知相对目录。</span></label></fieldset>}
      {!hasOperation && <Card size="sm" className="mt-5" aria-labelledby="github-directories-title"><CardHeader><div className="flex flex-wrap items-start justify-between gap-3"><div className="min-w-0 flex-1 basis-48"><CardTitle id="github-directories-title">发现仓库中的 Skill</CardTitle><CardDescription className="mt-2">只读取目录树；选择后按固定树 SHA 安装。文件正文和依赖在安装时另行校验。</CardDescription></div><div className="flex flex-wrap gap-2"><Button type="button" variant="outline" disabled={busy || isDiscovering} aria-busy={isDiscovering} onClick={() => void discoverDirectories()}>{isDiscovering ? "正在检查目录…" : "检查 Skill 目录"}</Button>{isDiscovering && <Button type="button" variant="outline" disabled={isCancellingDiscovery} onClick={() => void cancelDirectoryDiscovery()}>{isCancellingDiscovery ? "正在取消…" : "取消目录检查"}</Button>}</div></div></CardHeader><CardContent className="space-y-3">
        {isDiscovering && <div role="status" className="space-y-2"><p className="text-sm text-muted-foreground">{isCancellingDiscovery ? "正在结束目录请求…" : "正在读取 GitHub 目录树，最长 30 秒。"}</p><Progress aria-label="GitHub 目录检查进度" /></div>}
        {directoryNotice && <Alert variant="destructive"><AlertTitle>目录检查未完成</AlertTitle><AlertDescription className="break-words">{directoryNotice}</AlertDescription></Alert>}
        {expectedTreeSHA && <p className="break-all text-xs leading-5 text-muted-foreground">安装快照：<span className="font-mono">{expectedTreeSHA}</span></p>}
        {directories && (directories.directoryList.length ? <div><p className="mb-2 text-sm">发现 {directories.directoryList.length} 个目录，请选择要安装的 Skill。</p><ul className="max-h-64 space-y-2 overflow-y-auto" aria-label="仓库 Skill 目录">{directories.directoryList.map((path) => <li key={path || "/"} className="flex min-w-0 flex-wrap items-center justify-between gap-2 rounded-md border p-3"><span className="min-w-0 flex-1 basis-40 break-all font-mono text-xs leading-5">{path || "仓库根目录"}</span><Button type="button" variant={repositoryPath === path ? "secondary" : "outline"} aria-pressed={repositoryPath === path} aria-label={`选择 Skill 目录 ${path || "仓库根目录"}`} disabled={busy || isDiscovering} onClick={() => setRepositoryPath(path)}>{repositoryPath === path ? "已选择" : "选择目录"}</Button></li>)}</ul></div> : <p role="status" className="text-sm text-muted-foreground">此快照未发现 SKILL.md，请检查仓库或分支后重试。</p>)}
      </CardContent></Card>}
      <div className="mt-5" aria-live="polite" aria-atomic="true">{(busy || operation && !terminalStatusList.includes(operation.status)) && <div className="rounded-lg border p-4 text-sm"><p>{isPublishing ? "正在发布并保存安装记录…" : operation?.cancelRequested ? "已请求取消，正在结束安全步骤…" : operation ? "正在固定 GitHub 对象并下载 Skill…" : "正在登记 GitHub 安装操作…"}</p>{!isPublishing && operation?.progressTotal != null && operation.progressTotal > 0 && <Progress className="mt-3" aria-label="GitHub 文件下载进度" value={Math.min(100, Math.max(0, operation.progressCurrent / operation.progressTotal * 100))} />}{isPublishing && <p className="mt-2 text-xs text-muted-foreground">发布阶段请等待完成。</p>}</div>}{isCompleted && <p className="flex items-center gap-2 rounded-lg border p-4 text-sm"><FileCheck2 size={18} aria-hidden="true" />安装完成，Skill 已添加到列表。</p>}</div>
      {statusError && <Alert variant="destructive" className="mt-3" role="alert"><AlertTitle>安装状态暂不可确认</AlertTitle><AlertDescription className="break-words">{statusError}</AlertDescription></Alert>}{notice && <Alert id="skill-github-notice" variant="destructive" className="mt-3" role="alert"><AlertTitle>GitHub Skill 安装未完成</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}{operationID && <div className="mt-3 space-y-2 break-all font-mono text-xs text-muted-foreground"><p>操作 ID：{operationID}</p><p>Skill ID：{skillID}</p></div>}
      {hasOperation && <div className="mt-3 space-y-3 rounded-lg border p-4 text-sm"><p>{operation?.status === "recovery_required" ? "安装尚未完成，请返回 Skills，在安装恢复列表核对实体并继续或放弃。" : isCompleted ? "后台已确认安装完成，可返回 Skills 查看。" : operation && ["failed", "cancelled", "not_published", "rolled_back"].includes(operation.status) ? "本次操作已结束。请检查结果，或重新开始新的 GitHub 安装。" : "安装结果待核实，请保留此操作地址。"}</p>{operation?.errorCode && <p className="break-words text-xs text-muted-foreground">错误：{operation.errorCode}</p>}<Button type="button" variant="outline" disabled={busy || isCancelling} onClick={() => setReloadVersion((value) => value + 1)}>重新查询状态</Button></div>}
      <div className="mt-6 flex flex-wrap justify-end gap-2">{!hasOperation && <Button type="button" variant="outline" disabled={busy} onClick={onClose}>取消</Button>}{operation?.cancellable && !isPublishing && !terminalStatusList.includes(operation.status) && <Button type="button" variant="outline" disabled={isCancelling || operation.cancelRequested} onClick={() => void cancel()}>{isCancelling || operation.cancelRequested ? "正在取消…" : "取消安装"}</Button>}{!busy && operation && ["failed", "cancelled", "not_published", "rolled_back"].includes(operation.status) && <Button type="button" variant="outline" disabled={isCancelling} onClick={() => onLeave(() => navigate(retryPath, { replace: true }))}>重新选择目录</Button>}{!hasOperation && <Button type="submit" disabled={busy || isDiscovering || Boolean(directories && !directories.directoryList.includes(repositoryPath.trim()))}>{busy ? "安装中…" : "确认安装"}</Button>}</div>
    </form></CardContent></Card>}</div>;
}
