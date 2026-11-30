#!/usr/bin/env bash
# Build the bridge package and install it into every game on the game host (0.11.0).
#
#   bash bridge/deploy.sh            # all six
#   bash bridge/deploy.sh ff1 ff5    # only these
#
# The game-host install script skips games that are not installed or are running.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

games=()
if [[ $# -eq 0 ]]; then
    games=(ff1 ff2 ff3 ff4 ff5 ff6)
else
    for arg in "$@"; do
        case "$arg" in
            ff[1-6]) games+=("$arg") ;;
            *)
                echo "未知的作品 '$arg',可选:ff1 … ff6" >&2
                exit 2
                ;;
        esac
    done
fi

# shellcheck source=machine/env.sh
source "$root/machine/env.sh"
load_game_host_env

bash "$root/bridge/build.sh"

# Same options as machine/sync.sh: the dedicated key only, no agent fallback, no
# password prompt, and one connection reused for the scp/ssh calls below.
options=(
    -i "$GAME_HOST_KEY"
    -o IdentitiesOnly=yes
    -o BatchMode=yes
    -o ConnectTimeout=10
    -o WarnWeakCrypto=no
    -o ControlMaster=auto
    -o ControlPersist=300
    -o "ControlPath=$HOME/.ssh/ffpr-cm-%C"
)
remote="$GAME_HOST_USER@$GAME_HOST"
ssh=("ssh" "${options[@]}" "$remote")
scp=("scp" "${options[@]}" -r)

"${ssh[@]}" "powershell -NoProfile -ExecutionPolicy Bypass -Command \"Remove-Item -Recurse -Force 'C:\\ffpr\\staging\\bridge\\FfprBridge' -ErrorAction SilentlyContinue; New-Item -ItemType Directory -Force 'C:\\ffpr\\staging\\bridge' | Out-Null; New-Item -ItemType Directory -Force 'C:\\ffpr\\deploy\\laptop' | Out-Null\""

"${scp[@]}" "$root/bridge/bin/package/FfprBridge" "$remote:C:/ffpr/staging/bridge/"
"${scp[@]}" "$root/machine/install-bridge.ps1" "$root/machine/FfprCommon.psm1" \
    "$remote:C:/ffpr/deploy/laptop/"

games_arg="$(IFS=,; echo "${games[*]}")"
set +e
# 10-29: Windows PowerShell writes GBK to the pipe by default; ask for UTF-8 so the lines read.
"${ssh[@]}" "powershell -NoProfile -ExecutionPolicy Bypass -Command \"[Console]::OutputEncoding = [Text.Encoding]::UTF8; & 'C:\\ffpr\\deploy\\laptop\\install-bridge.ps1' -Games $games_arg; exit \$LASTEXITCODE\""
code=$?
set -e
echo "退出码 $code"
exit "$code"
