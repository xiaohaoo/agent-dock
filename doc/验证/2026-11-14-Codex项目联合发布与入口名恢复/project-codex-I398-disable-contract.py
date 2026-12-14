from pathlib import Path

path = Path('doc/实现方案.md')
text = path.read_text(encoding='utf-8')
start = text.index('I398 原生复现后的修订')
end = text.index('\n\n', start)
text = text[:end] + '\n\nI398 禁用预览复现后的修订（2026-11-14，编码前登记）：修正实际SKILL.md名称后，两种真实CLI均完成启用和更新观测，但禁用预览将真实大小写目录项与数据库小写快照补偿路径重复加入，错误拒绝共享物理目标。授权层只在补偿缺失快照文件时按既有Windows ASCII折叠键去重，保留实际目标文件名、摘要和存在集合；其他平台精确匹配规则不变，真实源目录内部的大小写冲突仍拒绝。新增生产合并逻辑边界测试，并重跑两种CLI完整禁用/回滚/再启用链。' + text[end:]
path.write_text(text, encoding='utf-8')
