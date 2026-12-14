import { useEffect, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { ArrowLeft, GitBranch } from "lucide-react";
import { api, errorMessage } from "../api";
import type { SkillSourceResolveView } from "../api";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Progress } from "./ui/progress";

export function SkillSourcePage({ connected, busy, onDirty, onBack, onContinue }: {
  connected: boolean;
  busy: boolean;
  onDirty: (value: boolean) => void;
  onBack: () => void;
  onContinue: (view: SkillSourceResolveView, repositoryPath: string) => void;
}) {
  const [query] = useSearchParams();
  const candidateID = query.get("candidateId") ?? "";
  const partList = candidateID.split("/");
  const isValid = query.getAll("candidateId").length === 1 && candidateID.length <= 300 && partList.length === 3 && partList.every((part, index) => part.length > 0 && part.length <= (index === 2 ? 120 : 100) && part !== "." && part !== ".." && /^[A-Za-z0-9_.-]+$/.test(part));
  const repositoryURL = `https://github.com/${partList.slice(0, 2).join("/")}`;
  const [review, setReview] = useState<SkillSourceResolveView>();
  const [selectedPath, setSelectedPath] = useState<string>();
  const [notice, setNotice] = useState("");
  const [isChecking, setIsChecking] = useState(false);
  const [isCancelling, setIsCancelling] = useState(false);
  const operationRef = useRef<string | undefined>(undefined);

  useEffect(() => {
    setReview(undefined); setSelectedPath(undefined); setNotice(""); setIsChecking(false); setIsCancelling(false);
    return () => {
      const operationID = operationRef.current;
      operationRef.current = undefined;
      if (operationID) void api.skillGithubDirectoriesCancel(operationID).catch(() => {});
    };
  }, [candidateID, connected]);
  useEffect(() => { onDirty(selectedPath !== undefined); return () => onDirty(false); }, [selectedPath, onDirty]);

  const checkSource = async () => {
    if (!connected || busy || !isValid || operationRef.current) return;
    const operationID = crypto.randomUUID();
    operationRef.current = operationID;
    setReview(undefined); setSelectedPath(undefined); setNotice(""); setIsChecking(true); setIsCancelling(false);
    try {
      const current = await api.skillSourceResolve({ operationId: operationID, candidateId: candidateID });
      if (operationRef.current !== operationID) return;
      if (current.operationId !== operationID || current.candidateId !== candidateID || current.repositoryUrl !== repositoryURL || !current.branch || current.branch.length > 200 || current.branch.includes("..") || /[\u0000-\u001f\u007f]/.test(current.branch) || !/^[\da-f]{40}$/.test(current.treeSha) || !Array.isArray(current.directoryList) || current.directoryList.length > 256 || new Set(current.directoryList).size !== current.directoryList.length || current.directoryList.some((path) => typeof path !== "string" || path.length > 512 || path.startsWith("/") || /[\\:\u0000-\u001f\u007f]/.test(path) || Boolean(path && path.split("/").some((part) => !part || part === "." || part === "..")))) throw new Error("来源审查结果的归属、快照或目录无效，请重新检查。");
      setReview(current);
    } catch (error) { if (operationRef.current === operationID) setNotice(errorMessage(error)); }
    finally { if (operationRef.current === operationID) { operationRef.current = undefined; setIsChecking(false); setIsCancelling(false); } }
  };

  const cancel = async () => {
    const operationID = operationRef.current;
    if (!operationID || isCancelling) return;
    setIsCancelling(true);
    try {
      const accepted = await api.skillGithubDirectoriesCancel(operationID);
      if (operationRef.current === operationID && !accepted) { setNotice("取消尚未确认，请等待原审查结果或重试取消。"); setIsCancelling(false); }
    } catch (error) { if (operationRef.current === operationID) { setNotice(errorMessage(error)); setIsCancelling(false); } }
  };

  return <div className="max-w-3xl space-y-5">
    <div className="flex flex-wrap items-start justify-between gap-4"><div><h2 className="text-2xl font-semibold">审查 Skill 安装来源</h2><p className="mt-2 text-sm leading-6 text-muted-foreground">先核对 GitHub 来源，再选择实际 Skill 目录和安装快照。</p></div><Button variant="outline" disabled={busy} onClick={onBack}><ArrowLeft size={16} aria-hidden="true" />返回 Skills</Button></div>
    {!connected ? <p role="status" className="text-sm text-muted-foreground">连接本地数据库后审查安装来源。</p> : !isValid ? <Alert variant="destructive" className="text-[color-mix(in_oklab,var(--destructive),var(--foreground)_25%)]"><AlertTitle>候选地址无效</AlertTitle><AlertDescription className="text-foreground">需要唯一有效的 owner/repo/skill 候选标识，请从 skills.sh 搜索结果重新进入。</AlertDescription></Alert> : <>
      <Card><CardHeader><CardTitle className="flex items-center gap-2"><GitBranch size={18} aria-hidden="true" />skills.sh 候选</CardTitle><CardDescription>目录索引提供来源线索，安装前会独立核实 GitHub 元数据和完整目录树。</CardDescription></CardHeader><CardContent className="space-y-4"><dl className="grid gap-2 text-sm sm:grid-cols-[7rem_1fr]"><dt className="text-muted-foreground">候选标识</dt><dd className="break-all font-mono">{candidateID}</dd><dt className="text-muted-foreground">待核对仓库</dt><dd className="break-all font-mono">{repositoryURL}</dd></dl><p className="text-sm leading-6 text-muted-foreground">候选名称不代表文件路径。请核对下方实际目录；此步骤只读取公开仓库，不安装或执行内容。</p><div className="flex flex-wrap gap-2"><Button disabled={busy || isChecking || Boolean(review)} aria-busy={isChecking} onClick={() => void checkSource()}>{isChecking ? "正在核对来源…" : "检查 GitHub 来源"}</Button>{isChecking && <Button variant="outline" disabled={isCancelling} onClick={() => void cancel()}>{isCancelling ? "正在取消…" : "取消来源审查"}</Button>}{review && <Button variant="outline" disabled={busy} onClick={() => { setReview(undefined); setSelectedPath(undefined); setNotice(""); }}>清除审查结果</Button>}</div></CardContent></Card>
      {isChecking && <div role="status" className="space-y-2 rounded-lg border p-4"><p className="text-sm text-muted-foreground">{isCancelling ? "正在结束来源审查…" : "正在核实仓库与默认分支，然后读取完整目录树；最长 30 秒。"}</p><Progress aria-label="Skill 来源审查进度" /></div>}
      {notice && <Alert variant="destructive" className="text-[color-mix(in_oklab,var(--destructive),var(--foreground)_25%)]"><AlertTitle>来源审查未完成</AlertTitle><AlertDescription className="break-words text-foreground">{notice}</AlertDescription></Alert>}
      {review && <Card><CardHeader><CardTitle>选择实际 Skill 目录</CardTitle><CardDescription>已核对 GitHub 来源；文件正文与完整清单将在安装时校验。</CardDescription></CardHeader><CardContent className="space-y-4"><dl className="grid gap-2 text-xs leading-5 sm:grid-cols-[7rem_1fr]"><dt className="text-muted-foreground">默认分支</dt><dd className="break-all font-mono">{review.branch}</dd><dt className="text-muted-foreground">固定树 SHA</dt><dd className="break-all font-mono">{review.treeSha}</dd></dl>{review.directoryList.length ? <><p className="text-sm">发现 {review.directoryList.length} 个目录，请核对并选择；不会按候选名称自动匹配。</p><ul aria-label="来源仓库 Skill 目录" className="max-h-80 space-y-2 overflow-y-auto">{review.directoryList.map((path) => <li key={path || "/"} className="flex min-w-0 flex-wrap items-center justify-between gap-2 rounded-md border p-3"><span className="min-w-0 flex-1 basis-40 break-all font-mono text-xs leading-5">{path || "仓库根目录"}</span><Button variant={selectedPath === path ? "secondary" : "outline"} disabled={busy} aria-pressed={selectedPath === path} aria-label={`选择来源目录 ${path || "仓库根目录"}`} onClick={() => setSelectedPath(path)}>{selectedPath === path ? "已选择" : "选择目录"}</Button></li>)}</ul></> : <p role="status" className="text-sm text-muted-foreground">此快照未发现可安装的 SKILL.md，请返回核对候选来源。</p>}<div className="flex justify-end"><Button disabled={busy || selectedPath === undefined || !review.directoryList.includes(selectedPath)} onClick={() => { if (selectedPath !== undefined && review.directoryList.includes(selectedPath)) onContinue(review, selectedPath); }}>前往安装确认</Button></div></CardContent></Card>}
    </>}
  </div>;
}
