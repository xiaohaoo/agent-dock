import json
import pathlib
import re
import sqlite3
import sys
import tomllib

root = pathlib.Path(sys.argv[1]).resolve()
assert root.name.startswith('project-codex-I398-')
config = tomllib.loads((root / 'native/config.toml').read_text(encoding='utf-8'))
auth = json.loads((root / 'native/auth.json').read_text(encoding='utf-8'))
secrets = [config['model_providers']['agent_dock']['experimental_bearer_token'], auth['OPENAI_API_KEY']]


def redact(text):
    for secret in secrets:
        text = text.replace(secret, '<fixture-redacted>')
    return re.sub(r'synthetic-codex-(?:original|project|auth)-[a-f0-9-]{36}', '<fixture-redacted>', text)


connection = sqlite3.connect((root / 'native/logs_2.sqlite').as_uri() + '?mode=ro', uri=True)
connection.execute('PRAGMA query_only=ON')
table_list = connection.execute('SELECT name FROM sqlite_master WHERE type=?', ['table']).fetchall()
print(table_list)
for (table,) in table_list:
    assert re.fullmatch(r'[a-z_0-9]+', table)
    print(table, connection.execute('PRAGMA table_info(' + table + ')').fetchall())
    if table == 'logs':
        rows = connection.execute('SELECT level,target,feedback_log_body FROM logs ORDER BY id DESC LIMIT 35').fetchall()
        encoded = redact(json.dumps(rows, ensure_ascii=False))
        (root / 'redacted-diagnostics.json').write_text(encoded, encoding='utf-8')
        print(encoded)
connection.close()
