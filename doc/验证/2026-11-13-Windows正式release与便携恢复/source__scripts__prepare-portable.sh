#!/usr/bin/env bash
set -euo pipefail

script_directory="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# 共用相同的干净目录与失败标记边界，不同步任何运行时配置。
exec node "$script_directory/prepare-portable.mjs" "${1:-dist-portable}" "${2:-}"
