import ctypes
import hashlib
import json
import pathlib
import sqlite3
import sys
import uuid
from ctypes import wintypes

root = pathlib.Path(sys.argv[1]).resolve()
fixture_id = root.name.removeprefix("project-gemini-I400-")
assert str(uuid.UUID(fixture_id, version=4)) == fixture_id
assert (root / ".agent-dock-fixture").read_text() == fixture_id
database_path = root / "app/config/config.db"
before_hash = hashlib.sha256(database_path.read_bytes()).hexdigest()
connection = sqlite3.connect(database_path.as_uri() + "?mode=ro", uri=True)
connection.execute("PRAGMA query_only=ON")
integrity = connection.execute("PRAGMA integrity_check").fetchone()[0]
assert integrity == "ok"
reference_set = set(connection.execute("SELECT keychain_service,keychain_account FROM provider_credentials"))
for (encoded,) in connection.execute("SELECT keychain_ref_json FROM backup_records WHERE keychain_ref_json IS NOT NULL"):
    reference = json.loads(encoded)
    reference_set.add((reference["service"], reference["account"]))


def collect_references(value):
    if isinstance(value, dict):
        if value.get("service") == "agent-dock" and isinstance(value.get("account"), str):
            reference_set.add((value["service"], value["account"]))
        for item in value.values():
            collect_references(item)
    elif isinstance(value, list):
        for item in value:
            collect_references(item)


for (cursor,) in connection.execute("SELECT cursor_json FROM operations"):
    collect_references(json.loads(cursor))
pending_count = connection.execute("SELECT COUNT(*) FROM pending_operations").fetchone()[0]
backup_count = connection.execute("SELECT COUNT(*) FROM backup_records WHERE storage_format='encrypted'").fetchone()[0]
connection.close()
advapi = ctypes.WinDLL("advapi32", use_last_error=True)
advapi.CredReadW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, ctypes.POINTER(ctypes.c_void_p)]
advapi.CredReadW.restype = wintypes.BOOL
advapi.CredFree.argtypes = [ctypes.c_void_p]
observations = []
for service, account in sorted(reference_set):
    assert service == "agent-dock"
    pointer = ctypes.c_void_p()
    # 仅判断随机测试引用是否还存在，绝不读取或打印密钥内容。
    found = bool(advapi.CredReadW(f"{account}.{service}", 1, 0, ctypes.byref(pointer)))
    error_code = ctypes.get_last_error()
    if found:
        advapi.CredFree(pointer)
    observations.append({"service": service, "account": account, "absent": not found and error_code == 1168, "errorCode": None if found else error_code})
assert reference_set
assert all(item["absent"] for item in observations)
after_hash = hashlib.sha256(database_path.read_bytes()).hexdigest()
assert before_hash == after_hash
identity = json.loads((root / 'identity.json').read_text(encoding='utf-8'))
names = [entry.name for entry in (root / 'home/.gemini/skills' / ('agent-dock-' + identity['skillId'])).iterdir()]
exact_native_metadata = 'SKILL.md' in names and 'skill.md' not in names
if (root / 'backend-report.json').exists():
    assert exact_native_metadata
report = {"fixture": str(root), "integrity": integrity, "pendingCount": pending_count, "encryptedBackupCount": backup_count, "referenceCount": len(observations), "allReferencesAbsent": True, "databaseUnchanged": True, "databaseSha256": after_hash, "referenceList": observations, "exactNativeMetadataName": exact_native_metadata}
(root / "independent-audit.json").write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
print(json.dumps({key: value for key, value in report.items() if key != "referenceList"}, ensure_ascii=False, indent=2))
