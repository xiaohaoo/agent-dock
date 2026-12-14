import ctypes
import hashlib
import json
import os
from pathlib import Path
import re
import sqlite3
import sys
import uuid
from ctypes import wintypes

root = Path(sys.argv[1]).resolve()
fixture_id = root.name.removeprefix('project-desktop-I399-')
assert str(uuid.UUID(fixture_id, version=4)) == fixture_id
assert (root / '.agent-dock-fixture').read_text() == fixture_id
database_path = root / 'app/config/config.db'
action = sys.argv[2]
assert action in ['shared-root', 'fail-complete', 'drop-trigger', 'inspect', 'cleanup']

if action == 'shared-root':
    # 使用与生产Windows路径实现相同的Known Folder，不用环境变量伪造共享根。
    profile_id = (ctypes.c_ubyte * 16).from_buffer_copy(uuid.UUID('5e6c858f-0e22-4760-9afe-ea3317b67173').bytes_le)
    pointer = wintypes.LPWSTR()
    shell = ctypes.WinDLL('shell32')
    shell.SHGetKnownFolderPath.argtypes = [ctypes.c_void_p, wintypes.DWORD, wintypes.HANDLE, ctypes.POINTER(wintypes.LPWSTR)]
    shell.SHGetKnownFolderPath.restype = ctypes.c_long
    assert shell.SHGetKnownFolderPath(ctypes.byref(profile_id), 0, None, ctypes.byref(pointer)) >= 0
    try:
        shared_root = Path(pointer.value) / '.agents/skills'
    finally:
        ole = ctypes.WinDLL('ole32')
        ole.CoTaskMemFree.argtypes = [ctypes.c_void_p]
        ole.CoTaskMemFree(ctypes.cast(pointer, ctypes.c_void_p))
    assert not os.path.lexists(shared_root), '系统共享Skills根须实际不存在，不能读取用户资源'
    print(json.dumps({'nativeSharedRootAbsent': True}))
    sys.exit(0)

if action in ['fail-complete', 'drop-trigger']:
    connection = sqlite3.connect(database_path, timeout=10)
    if action == 'fail-complete':
        operation_id = sys.argv[3]
        assert str(uuid.UUID(operation_id, version=4)) == operation_id
        connection.execute(f"CREATE TRIGGER fixture_i399_reject_completion BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='completed' BEGIN SELECT RAISE(ABORT,'isolated desktop completion'); END")
    else:
        connection.execute('DROP TRIGGER fixture_i399_reject_completion')
    connection.commit()
    connection.close()
    print(json.dumps({'action': action, 'completed': True}))
    sys.exit(0)

before_hash = hashlib.sha256(database_path.read_bytes()).hexdigest()
connection = sqlite3.connect(database_path.as_uri() + '?mode=ro', uri=True)
connection.execute('PRAGMA query_only=ON')
assert connection.execute('PRAGMA integrity_check').fetchone()[0] == 'ok'
reference_set = set(connection.execute('SELECT keychain_service,keychain_account FROM provider_credentials'))
provider_ids = {row[0] for row in connection.execute('SELECT id FROM providers')}
backup_list = list(connection.execute("SELECT backup_path,keychain_ref_json,content_hash,source_path_id,backup_type FROM backup_records WHERE storage_format='encrypted'"))
for _, reference_json, _, _, _ in backup_list:
    if reference_json:
        reference = json.loads(reference_json)
        reference_set.add((reference['service'], reference['account']))


def collect_references(value):
    if isinstance(value, dict):
        if value.get('service') == 'agent-dock' and isinstance(value.get('account'), str):
            reference_set.add((value['service'], value['account']))
        for member in value.values():
            collect_references(member)
    elif isinstance(value, list):
        for member in value:
            collect_references(member)


for (cursor_json,) in connection.execute('SELECT cursor_json FROM operations'):
    collect_references(json.loads(cursor_json))
pending_count = connection.execute('SELECT COUNT(*) FROM pending_operations').fetchone()[0]
connection.close()
if action == 'inspect':
    print(json.dumps({'integrity': 'ok', 'pendingCount': pending_count, 'referenceCount': len(reference_set), 'encryptedBackupCount': len(backup_list)}))
    sys.exit(0)


class Credential(ctypes.Structure):
    _fields_ = [('Flags', wintypes.DWORD), ('Type', wintypes.DWORD), ('TargetName', wintypes.LPWSTR), ('Comment', wintypes.LPWSTR), ('LastWritten', wintypes.FILETIME), ('CredentialBlobSize', wintypes.DWORD), ('CredentialBlob', ctypes.POINTER(ctypes.c_ubyte)), ('Persist', wintypes.DWORD), ('AttributeCount', wintypes.DWORD), ('Attributes', ctypes.c_void_p), ('TargetAlias', wintypes.LPWSTR), ('UserName', wintypes.LPWSTR)]


advapi = ctypes.WinDLL('advapi32', use_last_error=True)
advapi.CredReadW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, ctypes.POINTER(ctypes.POINTER(Credential))]
advapi.CredReadW.restype = wintypes.BOOL
advapi.CredDeleteW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD]
advapi.CredDeleteW.restype = wintypes.BOOL
advapi.CredFree.argtypes = [ctypes.c_void_p]


def target_name(service, account):
    # 只接受本轮数据库持有的随机引用；不枚举系统其他密钥链项。
    assert service == 'agent-dock'
    parts = account.split('/')
    if parts[0] == 'backup':
        assert len(parts) == 3
        for part in parts[1:]:
            assert str(uuid.UUID(part, version=4)) == part
    else:
        assert len(parts) == 4 and parts[0] == 'provider' and parts[1] in provider_ids
        assert str(uuid.UUID(parts[3], version=4)) == parts[3]
    return f'{account}.{service}'


def read_key(reference):
    pointer = ctypes.POINTER(Credential)()
    assert advapi.CredReadW(target_name(reference['service'], reference['account']), 1, 0, ctypes.byref(pointer))
    try:
        assert pointer.contents.CredentialBlobSize == 32
        return ctypes.string_at(pointer.contents.CredentialBlob, 32)
    finally:
        advapi.CredFree(pointer)


def decode_payload(encoded):
    # 只实现ADBK固定载荷所用的有界CBOR类型，不引入新生产依赖。
    offset = 0

    def read_item():
        nonlocal offset
        assert offset < len(encoded)
        initial = encoded[offset]
        offset += 1
        major, additional = initial >> 5, initial & 31
        if major == 7:
            assert additional in [20, 21]
            return additional == 21
        if additional < 24:
            size = additional
        else:
            assert additional in [24, 25, 26, 27]
            width = 1 << (additional - 24)
            assert offset + width <= len(encoded)
            size = int.from_bytes(encoded[offset:offset + width], 'big')
            offset += width
        if major == 0:
            return size
        if major in [2, 3]:
            assert size <= 64 * 1024 * 1024 and offset + size <= len(encoded)
            value = encoded[offset:offset + size]
            offset += size
            return value if major == 2 else value.decode('utf-8')
        assert major == 5 and size <= 16
        value = {}
        for _ in range(size):
            key = read_item()
            assert isinstance(key, str) and key not in value
            value[key] = read_item()
        return value

    payload = read_item()
    assert offset == len(encoded)
    return payload


original_match = False
if len(sys.argv) > 3:
    expected_hash = sys.argv[3]
    assert re.fullmatch('[a-f0-9]{64}', expected_hash)
    candidate_list = [row for row in backup_list if row[3:] == ('codex.config', 'tool_first_write')]
    if candidate_list:
        assert len(candidate_list) == 1
        backup_path, reference_json, envelope_hash, _, _ = candidate_list[0]
        backup_file = (root / 'app/config' / backup_path).resolve()
        assert backup_file.is_relative_to((root / 'app/config/backups').resolve())
        envelope = backup_file.read_bytes()
        assert hashlib.sha256(envelope).hexdigest() == envelope_hash
        assert envelope[:8] == b'ADBK\x01\x00\x01\x02' and envelope[8:20] == b'\0' * 12
        wrap_length = int.from_bytes(envelope[60:62], 'big')
        cipher_length = int.from_bytes(envelope[62:66], 'big')
        assert wrap_length <= 1024 and 66 + wrap_length + cipher_length == len(envelope)
        reference = json.loads(reference_json)
        assert envelope[66:66 + wrap_length] == reference['account'].encode()
        from nacl.bindings import crypto_aead_xchacha20poly1305_ietf_decrypt
        plaintext = crypto_aead_xchacha20poly1305_ietf_decrypt(envelope[66 + wrap_length:], envelope[:66 + wrap_length], envelope[36:60], read_key(reference))
        payload = decode_payload(plaintext)
        assert payload['existed'] is True and payload['format_version'] == 1
        assert hashlib.sha256(payload['bytes']).hexdigest() == payload['source_hash'] == expected_hash
        assert os.path.normcase(payload['normalized_path'].removeprefix('\\\\?\\')) == os.path.normcase(str(root / 'native/config.toml'))
        original_match = True
        del plaintext, payload

observations = []
for service, account in sorted(reference_set):
    target = target_name(service, account)
    if not advapi.CredDeleteW(target, 1, 0):
        assert ctypes.get_last_error() == 1168
    pointer = ctypes.POINTER(Credential)()
    found = bool(advapi.CredReadW(target, 1, 0, ctypes.byref(pointer)))
    if found:
        advapi.CredFree(pointer)
    assert not found and ctypes.get_last_error() == 1168
    observations.append({'service': service, 'account': account, 'absent': True})
assert hashlib.sha256(database_path.read_bytes()).hexdigest() == before_hash
report = {'integrity': 'ok', 'pendingCount': pending_count, 'referenceCount': len(reference_set), 'encryptedBackupCount': len(backup_list), 'databaseUnchanged': True, 'allReferencesAbsent': True, 'originalConfigDecryptedMatch': original_match, 'referenceList': observations}
(root / 'independent-audit.json').write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf-8')
print(json.dumps({key: value for key, value in report.items() if key != 'referenceList'}))
