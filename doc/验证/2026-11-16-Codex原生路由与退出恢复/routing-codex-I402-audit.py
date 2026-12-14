import ctypes
import hashlib
import json
import pathlib
import sqlite3
import sys
import uuid
from ctypes import wintypes

root = pathlib.Path(sys.argv[1]).resolve()
fixture_id = root.name.removeprefix("routing-codex-I402-")
assert str(uuid.UUID(fixture_id, version=4)) == fixture_id
assert (root / ".agent-dock-fixture").read_text() == fixture_id
references = json.loads((root / "references.json").read_text(encoding="utf-8"))
reference_set = {(item["service"], item["account"]) for item in references}
assert reference_set
advapi = ctypes.WinDLL("advapi32", use_last_error=True)
advapi.CredReadW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, ctypes.POINTER(ctypes.c_void_p)]
advapi.CredReadW.restype = wintypes.BOOL
advapi.CredDeleteW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD]
advapi.CredDeleteW.restype = wintypes.BOOL
advapi.CredFree.argtypes = [ctypes.c_void_p]
observations = []
for service, account in sorted(reference_set):
    assert service == "agent-dock"
    assert account.startswith(("provider/", "route/codex/", "backup/"))
    generation = account.split("/")[-1]
    assert str(uuid.UUID(generation, version=4)) == generation
    target = f"{account}.{service}"
    pointer = ctypes.c_void_p()
    found = bool(advapi.CredReadW(target, 1, 0, ctypes.byref(pointer)))
    error_code = ctypes.get_last_error()
    if found:
        advapi.CredFree(pointer)
        if "--cleanup" in sys.argv:
            assert advapi.CredDeleteW(target, 1, 0)
            pointer = ctypes.c_void_p()
            found = bool(advapi.CredReadW(target, 1, 0, ctypes.byref(pointer)))
            error_code = ctypes.get_last_error()
            if found:
                advapi.CredFree(pointer)
    observations.append({"service": service, "account": account, "absent": not found and error_code == 1168})
assert all(item["absent"] for item in observations)
database_path = root / "app/config/config.db"
before_hash = hashlib.sha256(database_path.read_bytes()).hexdigest()
connection = sqlite3.connect(database_path.as_uri() + "?mode=ro", uri=True)
connection.execute("PRAGMA query_only=ON")
integrity = connection.execute("PRAGMA integrity_check").fetchone()[0]
pending_count = connection.execute("SELECT count(*) FROM pending_operations").fetchone()[0]
backup_count = connection.execute("SELECT count(*) FROM backup_records WHERE storage_format='encrypted'").fetchone()[0]
connection.close()
assert integrity == "ok"
assert before_hash == hashlib.sha256(database_path.read_bytes()).hexdigest()
report = {"root": str(root), "integrity": integrity, "pendingCount": pending_count, "encryptedBackupCount": backup_count, "referenceCount": len(observations), "allReferencesAbsent": True, "databaseUnchanged": True, "databaseSha256": before_hash, "referenceList": observations}
(root / "independent-audit.json").write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
print(json.dumps({key: value for key, value in report.items() if key != "referenceList"}, ensure_ascii=False, indent=2))
