import ctypes
import json
from pathlib import Path
from uuid import uuid4

root = Path('.playwright-mcp') / ('project-codex-case-probe-' + str(uuid4()))
root.mkdir()
(root / 'skill.md').write_text('before', encoding='utf-8')
(root / 'staged').write_text('after', encoding='utf-8')
kernel = ctypes.WinDLL('kernel32', use_last_error=True)
kernel.ReplaceFileW.argtypes = [ctypes.c_wchar_p, ctypes.c_wchar_p, ctypes.c_wchar_p, ctypes.c_uint, ctypes.c_void_p, ctypes.c_void_p]
kernel.ReplaceFileW.restype = ctypes.c_int
assert kernel.ReplaceFileW(str((root / 'SKILL.md').resolve()), str((root / 'staged').resolve()), None, 0, None, None)
report = {'root': str(root), 'replaceTarget': 'SKILL.md', 'actualNameList': [item.name for item in root.iterdir()]}
(root / 'report.json').write_text(json.dumps(report, indent=2), encoding='utf-8')
print(json.dumps(report))
