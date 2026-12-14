import { useEffect, useRef, useState } from "react";
import { useNavigate, useSearchParams } from "react-router-dom";
import { Archive, ArrowLeft, FileCheck2 } from "lucide-react";
import { api, errorMessage } from "../api";
import type { OperationStatusResponse, SkillInstallResult } from "../api";
import { skillZipInstallPath } from "../routes";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Input } from "./ui/input";
import { Progress } from "./ui/progress";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

const uuidV4 = /^[\da-f]{8}-[\da-f]{4}-4[\da-f]{3}-[89ab][\da-f]{3}-[\da-f]{12}$/i;
const terminalStatusList = ["completed", "failed", "cancelled", "not_published", "rolled_back", "recovery_required"];

export function SkillZipInstaller({ connected, busy, onBusyChange, onDirty, onLeave, onClose, onInstalled }: {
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
  const operationID = query.get("operationId") ?? "";
  const skillID = query.get("skillId") ?? "";
  const hasOperation = query.has("operationId") || query.has("skillId");
  const isValidSelection = !hasOperation || (query.getAll("operationId").length === 1 && query.getAll("skillId").length === 1 && uuidV4.test(operationID) && uuidV4.test(skillID));
  const [archiveFile, setArchiveFile] = useState<File>();
  const [rootPath, setRootPath] = useState("");
  const [operation, setOperation] = useState<OperationStatusResponse>();
  const [notice, setNotice] = useState("");
  const isCompleted = operation?.status === "completed";
  const [isCancelling, setIsCancelling] = useState(false);
  const [statusError, setStatusError] = useState("");
  const [reloadVersion, setReloadVersion] = useState(0);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const mountedRef = useRef(false);
  const submittingRef = useRef(false);
  const statusGenerationRef = useRef(0);
  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  useEffect(() => { if (connected && !hasOperation) fileInputRef.current?.focus(); }, [connected, hasOperation]);
  useEffect(() => { onDirty(!isCompleted && Boolean(archiveFile || rootPath)); return () => onDirty(false); }, [archiveFile, rootPath, isCompleted, onDirty]);
  async function readStatus(currentOperationID: string, currentSkillID: string) {
    const status = await api.operationStatus(currentOperationID);
    if (status.operationId.toLowerCase() !== currentOperationID.toLowerCase() || status.operationKind !== "skill_install" || status.ownerKind !== "skill" || status.ownerId?.toLowerCase() !== currentSkillID.toLowerCase()) throw new Error("安装状态归属不符，请保留原操作地址并重新查询。");
    return status;
  }
  useEffect(() => {
    if (!connected || !hasOperation || !isValidSelection) return;
    let isActive = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const generation = ++statusGenerationRef.current;
    setOperation(undefined); setStatusError("");
    const poll = async () => {
      try {
        const status = await readStatus(operationID, skillID);
        if (!isActive || generation !== statusGenerationRef.current) return;
        setOperation(status); setStatusError("");
        if (terminalStatusList.includes(status.status)) return;
      } catch (error) {
        if (isActive && generation === statusGenerationRef.current) { setOperation(undefined); setStatusError(`暂时无法读取后台状态：${errorMessage(error)}`); }
        // 查询失败后等待显式重读，不允许凭旧状态取消未知操作。
        return;
      }
      if (isActive) timer = setTimeout(() => void poll(), 500);
    };
    timer = setTimeout(() => void poll(), 200);
    return () => { isActive = false; clearTimeout(timer); };
  }, [connected, operationID, skillID, hasOperation, isValidSelection, reloadVersion]);

  const submit = async () => {
    if (!connected || !archiveFile || busy || submittingRef.current || hasOperation) return;
    const root = rootPath.trim();
    if (root && (new TextEncoder().encode(root).length > 512 || /[\u0000-\u001f\u007f-\u009f\\:<>"|?*]/.test(root) || root.split("/").some((part) => !part || part === "." || part === ".." || /[. ]$/.test(part)))) {
      setNotice("请输入使用 / 分隔的 UTF-8 相对目录，例如 skills/示例；自动选择请留空。");
      return;
    }
    submittingRef.current = true;
    onBusyChange(true); setNotice(""); setStatusError(""); setOperation(undefined); setIsCancelling(false);
    let submittedOperationID: string | undefined;
    let submittedSkillID: string | undefined;
    try {
      const byteArray = await archiveFile.arrayBuffer();
      const digest = await crypto.subtle.digest("SHA-256", byteArray);
      const archiveSha256 = Array.from(new Uint8Array(digest), (byte) => byte.toString(16).padStart(2, "0")).join("");
      const archiveBase64 = await new Promise<string>((resolve, reject) => {
        const reader = new FileReader();
        reader.onload = () => typeof reader.result === "string" ? resolve(reader.result.slice(reader.result.indexOf(",") + 1)) : reject(new Error("无法读取 ZIP 文件"));
        reader.onerror = () => reject(new Error("无法读取 ZIP 文件，请重新选择"));
        reader.readAsDataURL(new Blob([byteArray]));
      });
      const nextOperationID = crypto.randomUUID();
      submittedOperationID = nextOperationID;
      submittedSkillID = crypto.randomUUID();
      const nextQuery = new URLSearchParams(query);
      nextQuery.set("operationId", nextOperationID); nextQuery.set("skillId", submittedSkillID);
      setQuery(nextQuery, { replace: true, state: { navigationIntent: "record-operation" } });
      const installed = await api.installSkill({ operationId: nextOperationID, skillId: submittedSkillID, source: "zip_archive", archiveBase64, archiveSha256, rootPath: root || null, confirm: true });
      if (installed.operationId.toLowerCase() !== nextOperationID || installed.skillId.toLowerCase() !== submittedSkillID || installed.source !== "zip_archive" || installed.status !== "completed") throw new Error("安装结果归属或状态无效，请查询原操作。");
      if (mountedRef.current) { onDirty(false); onInstalled(installed); }
    } catch (error) {
      if (!mountedRef.current) return;
      setNotice(errorMessage(error));
      if (submittedOperationID && submittedSkillID) {
        const generation = ++statusGenerationRef.current;
        try { const status = await readStatus(submittedOperationID, submittedSkillID); if (mountedRef.current && generation === statusGenerationRef.current) { setOperation(status); setStatusError(""); setReloadVersion(value => value + 1); } }
        catch (statusReadError) { if (mountedRef.current && generation === statusGenerationRef.current) { setOperation(undefined); setStatusError(`暂时无法读取后台状态：${errorMessage(statusReadError)}`); } }
      }
    }
    finally { submittingRef.current = false; if (mountedRef.current) onBusyChange(false); }
  };
  const cancel = async () => {
    if (!operation || !operation.cancellable || operation.cancelRequested || ["publishing", "committing"].includes(operation.phase ?? "") || terminalStatusList.includes(operation.status) || isCancelling) return;
    setIsCancelling(true);
    const ownsBusy = !submittingRef.current;
    if (ownsBusy) onBusyChange(true);
    const generation = ++statusGenerationRef.current;
    try {
      const current = await readStatus(operationID, skillID);
      if (!current.cancellable || current.cancelRequested || ["publishing", "committing"].includes(current.phase ?? "") || terminalStatusList.includes(current.status)) { if (mountedRef.current) setReloadVersion(value => value + 1); return; }
      const status = await api.cancelOperation(operationID);
      if (status.operationId.toLowerCase() !== operationID.toLowerCase() || status.operationKind !== "skill_install" || status.ownerKind !== "skill" || status.ownerId?.toLowerCase() !== skillID.toLowerCase()) throw new Error("取消结果归属不符，请重新查询安装状态。");
      if (mountedRef.current && generation === statusGenerationRef.current) { setOperation(status); setReloadVersion(value => value + 1); }
    } catch (error) { if (mountedRef.current) { setOperation(undefined); setStatusError(errorMessage(error)); } }
    finally { if (mountedRef.current) { setIsCancelling(false); if (ownsBusy) onBusyChange(false); } }
  };
  const isPublishing = operation?.phase === "publishing" || operation?.phase === "committing";
  return <div className="max-w-3xl space-y-5"><div className="flex flex-wrap items-start justify-between gap-4"><div><h2 className="text-2xl font-semibold">从 ZIP 安装 Skill</h2><p className="mt-2 text-sm leading-6 text-muted-foreground">选择本地压缩包，校验后安装到固定 Skills 目录。</p></div><Button variant="outline" disabled={busy || isCancelling} onClick={onClose}><ArrowLeft size={16} aria-hidden="true" />返回 Skills</Button></div>
    {!connected ? <p role="status" className="text-sm text-muted-foreground">连接本地数据库后安装或查询 Skill。</p> : !isValidSelection ? <Card role="alert"><CardContent><p className="text-sm leading-6">安装地址无效，操作 ID 和 Skill ID 必须各有一个有效 UUID v4。请从 Skills 列表重新打开。</p></CardContent></Card> : <Card><CardHeader><CardTitle>{hasOperation ? "安装操作" : "选择压缩包"}</CardTitle><CardDescription>{hasOperation ? "刷新此地址会查询原操作，文件内容不会保存到浏览器。" : "安装会校验 SKILL.md、相对路径及内容哈希。"}</CardDescription></CardHeader><CardContent>
    <form onSubmit={(event) => { event.preventDefault(); void submit(); }}>
      {!hasOperation && <fieldset disabled={busy} className="space-y-5">
        <legend className="sr-only">ZIP 安装参数</legend>
        <div className="rounded-xl border bg-muted/40 p-4">
          <div className="mb-3 flex items-center gap-2 text-sm font-medium"><Archive size={18} aria-hidden="true" />选择本地压缩包</div>
          <label htmlFor="skill-zip-file" className="sr-only">ZIP 文件</label>
          <Input ref={fileInputRef} autoFocus id="skill-zip-file" type="file" accept=".zip,application/zip" aria-describedby={notice ? "skill-zip-limits skill-zip-notice" : "skill-zip-limits"} className="min-w-0 border-muted-foreground/70 bg-card file:mr-3 file:font-medium" onChange={(event) => {
            const file = event.target.files?.[0];
            setArchiveFile(undefined); setNotice("");
            if (!file) return;
            if (!file.name.toLowerCase().endsWith(".zip") || file.size === 0 || file.size > 16 * 1024 * 1024) {
              setNotice("请选择非空 ZIP 文件，大小不超过 16 MiB。");
              if (fileInputRef.current) fileInputRef.current.value = "";
              return;
            }
            setArchiveFile(file);
          }} />
          {archiveFile && <p className="mt-3 flex items-start gap-2 text-sm"><FileCheck2 size={16} className="mt-0.5 shrink-0" aria-hidden="true" /><span className="min-w-0 break-all">{archiveFile.name}<span className="ml-2 text-muted-foreground">{(archiveFile.size / 1024 / 1024).toFixed(2)} MiB</span></span></p>}
          <p id="skill-zip-limits" className="mt-3 text-xs leading-5 text-muted-foreground">支持未加密的单卷标准 ZIP（Stored / Deflate），最大 16 MiB。解压后单文件 ≤ 8 MiB、总计 ≤ 64 MiB，最多 10,000 个条目。支持 UTF-8 相对路径；ZIP64 和自解压包暂不支持。</p>
        </div>
        <label className="block text-sm font-medium" htmlFor="skill-zip-root">Skill 相对目录 <span className="font-normal text-muted-foreground">（可选）</span>
          <Input id="skill-zip-root" className="mt-2 border-muted-foreground/70 font-mono placeholder:text-muted-foreground" value={rootPath} maxLength={512} placeholder="例如 skills/demo" aria-describedby={notice ? "skill-zip-root-help skill-zip-notice" : "skill-zip-root-help"} onChange={(event) => setRootPath(event.target.value)} />
          <span id="skill-zip-root-help" className="mt-2 block text-xs font-normal leading-5 text-muted-foreground">留空时优先选择包根目录的 SKILL.md，否则选择唯一的 Skill；多个 Skill 时请填写目标目录。</span>
        </label>
      </fieldset>}
      <div className="mt-5" aria-live="polite" aria-atomic="true">
        {(busy || operation && !terminalStatusList.includes(operation.status)) && <div className="rounded-lg border p-4 text-sm"><p>{isPublishing ? "正在发布并保存安装记录…" : operation?.cancelRequested ? "已请求取消，正在结束安全步骤…" : operation ? "正在校验压缩包并准备 Skill…" : "正在读取文件并准备上传…"}</p>
          {!isPublishing && operation?.progressTotal != null && operation.progressTotal > 0 && <Progress className="mt-3" aria-label="ZIP 条目校验进度" value={Math.min(100, Math.max(0, operation.progressCurrent / operation.progressTotal * 100))} />}
          {isPublishing && <p className="mt-2 text-xs text-muted-foreground">发布阶段请等待完成。</p>}
        </div>}
        {isCompleted && <p className="flex items-center gap-2 rounded-lg border p-4 text-sm"><FileCheck2 size={18} aria-hidden="true" />安装完成，Skill 已添加到列表。</p>}
      </div>
      {statusError && <Alert variant="destructive" className="mt-3" role="alert"><AlertTitle>安装状态暂不可确认</AlertTitle><AlertDescription className="break-words">{statusError}</AlertDescription></Alert>}
      {notice && <Alert id="skill-zip-notice" variant="destructive" className="mt-3" role="alert"><AlertTitle>ZIP Skill 安装未完成</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}
      {operationID && <div className="mt-3 space-y-2 break-all font-mono text-xs text-muted-foreground"><p>操作 ID：{operationID}</p><p>Skill ID：{skillID}</p></div>}
      {hasOperation && <div className="mt-3 space-y-3 rounded-lg border p-4 text-sm"><p>{operation?.status === "recovery_required" ? "安装尚未完成，请返回 Skills，在安装恢复列表核对实体并继续或放弃。" : isCompleted ? "后台已确认安装完成，可返回 Skills 查看。" : operation && ["failed", "cancelled", "not_published", "rolled_back"].includes(operation.status) ? "本次操作已结束。请检查结果，或重新选择 ZIP 开始新安装。" : "安装结果待核实，请保留此操作地址。"}</p>{operation?.errorCode && <p className="wrap-anywhere text-xs text-muted-foreground">错误：{operation.errorCode}</p>}<Button type="button" variant="outline" disabled={busy || isCancelling} onClick={() => setReloadVersion(value => value + 1)}>重新查询状态</Button></div>}
      <div className="mt-6 flex flex-wrap justify-end gap-2">
        {!hasOperation && <Button type="button" variant="outline" disabled={busy} onClick={onClose}>取消</Button>}
        {operation?.cancellable && !isPublishing && !terminalStatusList.includes(operation.status) && <Button type="button" variant="outline" disabled={isCancelling || operation.cancelRequested} onClick={() => void cancel()}>{isCancelling || operation.cancelRequested ? "正在取消…" : "取消安装"}</Button>}
        {!busy && operation && ["failed", "cancelled", "not_published", "rolled_back"].includes(operation.status) && <Button type="button" variant="outline" disabled={isCancelling} onClick={() => onLeave(() => navigate(skillZipInstallPath, { replace: true }))}>重新选择 ZIP</Button>}
        {!hasOperation && <Button type="submit" disabled={busy || !archiveFile}>{busy ? "安装中…" : "确认安装"}</Button>}
      </div>
    </form>
  </CardContent></Card>}</div>;
}
