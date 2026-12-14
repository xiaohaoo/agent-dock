from pathlib import Path

path = Path('doc/实现方案.md')
text = path.read_text(encoding='utf-8')
position = text.index('## 13. 会话管理与用量统计')
assert 'I399 D09 桌面联合验收合同' not in text
contract = 'I399 D09 桌面联合验收合同（2026-11-14，编码前登记，P6/P7/P8/P13/P14/M4/M8/M12/T14/T1）：重新构建当前生产release并生成全新空config便携产物；保留I394原发布目录不启动不改写。真实Tauri嵌入页面/CDP操控项目采集保存、应用预检、原生预检/明确确认、禁用再启用及待恢复入口，不替换前端API或后端授权。仅在随机有标记的独立测试便携目录启动，固定摘要Codex0.162.1和系统Known Folder共享Skills根实际缺失、唯一PATH及显式CODEX_HOME，不读取真实工具配置/账号。Provider凭据经生产安全上传IPC进入系统密钥链，其余起点通过正常IPC创建而不植入业务表；Skill源文件为最小中文资源夹具。回环合成Responses模型请求真实CLI调用只读MCP读取实际发布中文资源，并观察Prompt/Skill/结果回流。SQL完成故障只通过测试专用SQLite触发器注入，应用关闭后移除触发器，重启真实窗口由页面原ID续交/回滚；不伪造业务成功记录、不增加产品测试开关。逐阶段校验实际文件/操作收据/内部绑定及未受管字段，外改失败保持目标和恢复依据；原认证首写点实际解密比对、无凭据导出/日志、结束清理本轮随机系统引用并独立审计。若暴露生产缺陷先登记精确合同再在原模块修复。仅Windows固定版本和合成上游，不声称真实账号、其他平台或全部77项完成；发布产物与测试运行目录分离，结果另记。\n\n'
path.write_text(text[:position] + contract + text[position:], encoding='utf-8')
