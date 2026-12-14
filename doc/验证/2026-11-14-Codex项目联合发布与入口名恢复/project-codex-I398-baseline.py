from pathlib import Path

current = Path('src-tauri/src/tests/project_snapshot/project_projection/skills.rs').read_bytes()
archived_path = Path('doc/验证/2026-11-13-项目Skills中文文件名发布与恢复/source__src-tauri__src__tests__project_snapshot__project_projection__skills.rs')
archived = archived_path.read_bytes()
baseline = current.replace(b'mod name_case;\r\n', b'').replace(b'mod name_case;\n', b'')
assert baseline == archived, '只移除本轮模块声明必须与I396归档完全相同'
target = Path('.playwright-mcp/project-codex-I398-before/src-tauri__src__tests__project_snapshot__project_projection__skills.rs')
assert not target.exists()
target.write_bytes(archived)
print('skills.rs基线从I396归档逐字节验证并恢复；未修改生产源码')
