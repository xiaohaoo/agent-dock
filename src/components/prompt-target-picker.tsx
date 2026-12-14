import type { PromptSyncSelection } from "../api";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";

export const promptTargetList: Array<{ selection: PromptSyncSelection; label: string; version: string; directory: string; pathID: string }> = [
  { selection: { toolId: "claude_code", targetPath: "CLAUDE.md" }, label: "Claude Code", version: "2.1.220", directory: "CLAUDE_CONFIG_DIR", pathID: "claude_code.prompt_user" },
  { selection: { toolId: "codex", targetPath: "AGENTS.md" }, label: "Codex", version: "0.162.1", directory: "CODEX_HOME", pathID: "codex.prompt_user" },
  { selection: { toolId: "gemini_cli", targetPath: "GEMINI.md" }, label: "Gemini CLI", version: "0.64.0", directory: "GEMINI_CLI_HOME/.gemini", pathID: "gemini_cli.prompt_user" },
];

export function PromptTargetPicker({ toolID, disabled, onChange }: { toolID: string; disabled: boolean; onChange: (value: string) => void }) {
  return <div className="space-y-2"><label htmlFor="prompt-target-tool" className="text-sm font-medium">目标工具</label><Select value={toolID} disabled={disabled} onValueChange={onChange}><SelectTrigger id="prompt-target-tool" className="w-full sm:w-80"><SelectValue /></SelectTrigger><SelectContent>{promptTargetList.map((target) => <SelectItem key={target.selection.toolId} value={target.selection.toolId}>{target.label} · {target.selection.targetPath}</SelectItem>)}</SelectContent></Select><p className="text-xs leading-5 text-muted-foreground">{toolID === "codex" ? "用户指令将在新会话中读取。存在 AGENTS.override.md 时需先处理覆盖文件；其他作用域和启动参数仍遵循工具优先级。" : toolID === "gemini_cli" ? "用户 GEMINI.md 将在新会话中与其他上下文共同加载；此处只管理这份用户文件，项目和自定义上下文保持工具原有规则。" : "用户指令将在新会话中读取；其他作用域和启动参数仍遵循工具优先级。"}</p></div>;
}
