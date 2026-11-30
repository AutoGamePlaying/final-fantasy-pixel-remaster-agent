#!/usr/bin/env bash
# Check the game-host PowerShell scripts: each starts with a UTF-8 BOM and parses cleanly.
#
# Windows PowerShell 5.1 reads BOM-less scripts in the ANSI code page, which garbles Chinese
# text. Parsing needs pwsh; without it only the BOM check runs. This is the shell replacement
# for the old repository's tools/check_ps_scripts.py.
#
#   bash machine/check-scripts.sh
set -euo pipefail

here="$(dirname "${BASH_SOURCE[0]}")"

mapfile -d '' scripts < <(find "$here" -type f \( -name '*.ps1' -o -name '*.psm1' \) -print0 | sort -z)
if [[ ${#scripts[@]} -eq 0 ]]; then
    echo "machine/ 下没有 PowerShell 脚本"
    exit 0
fi

failed=0
for script in "${scripts[@]}"; do
    bom="$(head -c 3 "$script" | od -An -tx1 | tr -d ' \n')"
    if [[ "$bom" != "efbbbf" ]]; then
        echo "$script: 缺少 UTF-8 BOM(Windows PowerShell 5.1 会把中文读成乱码)"
        failed=1
    fi
done

pwsh="$(command -v pwsh || true)"
if [[ -z "$pwsh" ]]; then
    if [[ "$failed" -eq 0 ]]; then
        echo "${#scripts[@]} 个 PowerShell 脚本的 UTF-8 BOM 检查通过;未安装 pwsh,跳过语法检查"
    else
        echo "未安装 pwsh,跳过语法检查"
    fi
    exit "$failed"
fi

parse_script="$(mktemp "${TMPDIR:-/tmp}/ffpr-check-ps.XXXXXX.ps1")"
trap 'rm -f "$parse_script"' EXIT
cat >"$parse_script" <<'PS'
foreach ($path in $args) {
    $errors = $null
    [void][System.Management.Automation.Language.Parser]::ParseFile($path, [ref]$null, [ref]$errors)
    foreach ($e in $errors) { '{0}:{1}: {2}' -f $path, $e.Extent.StartLineNumber, $e.Message }
}
PS

output="$("$pwsh" -NoProfile -NonInteractive -File "$parse_script" "${scripts[@]}")" || failed=1
if [[ -n "$output" ]]; then
    printf '%s\n' "$output"
    failed=1
fi
if [[ "$failed" -eq 0 ]]; then
    echo "${#scripts[@]} 个 PowerShell 脚本检查通过"
fi
exit "$failed"
