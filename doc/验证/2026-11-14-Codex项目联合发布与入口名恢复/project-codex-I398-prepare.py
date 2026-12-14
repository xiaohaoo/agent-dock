from pathlib import Path

directory = Path('src-tauri/src/tests/project_snapshot/project_projection')
claude_path = directory / 'native_claude.rs'
claude = claude_path.read_text(encoding='utf-8')
start = claude.index('// 只跟踪本轮真实系统密钥链写入')
end = claude.index('fn observe_cli(')
helpers = claude[start:end]
helpers = helpers.replace('struct ScopedStore(Mutex<Vec<CredentialRef>>);', 'pub(super) struct ScopedStore(pub(super) Mutex<Vec<CredentialRef>>);')
for function in ['scan', 'save_preview', 'apply']:
    helpers = helpers.replace(f'fn {function}(', f'pub(super) fn {function}(')
helpers = helpers.replace('    disabled: bool,\n', '    disabled: bool,\n    tool_id: ToolId,\n')
helpers = helpers.replace('&[ToolId::ClaudeCode]', '&[tool_id.clone()]')
helpers = helpers.replace('.all(|file| file.observed_version == "2.1.220")', '.all(|file| file.observed_version == match tool_id {\n                ToolId::ClaudeCode => "2.1.220",\n                ToolId::Codex => "0.162.1",\n                _ => panic!("原生联合夹具未声明此工具版本"),\n            })')
support = 'use super::*;\nuse crate::{domain::{credential::*, project::*, skill::*}, platform::credential::SystemCredentialStore};\nuse tokio_util::sync::CancellationToken;\n\n' + helpers
support_path = directory / 'native_support.rs'
assert not support_path.exists()
support_path.write_text(support, encoding='utf-8')
claude = claude[:start] + claude[end:]
claude = claude.replace('use super::*;', 'use super::*;\nuse super::native_support::{ScopedStore, scan, save_preview, apply};', 1)
for disabled in ['false', 'true']:
    claude = claude.replace(f'save_preview(&database, &paths, &store, {disabled})', f'save_preview(&database, &paths, &store, {disabled}, ToolId::ClaudeCode)')
claude_path.write_text(claude, encoding='utf-8')
module_path = directory.parent / 'project_projection.rs'
module = module_path.read_text(encoding='utf-8')
module = module.replace('mod native_claude;', 'mod native_claude;\n#[cfg(windows)]\nmod native_codex;\n#[cfg(windows)]\nmod native_support;')
module_path.write_text(module, encoding='utf-8')
