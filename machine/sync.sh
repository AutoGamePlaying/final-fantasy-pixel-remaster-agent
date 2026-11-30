#!/usr/bin/env bash
# Sync the game-host scripts to <GAME_HOST_ROOT>/deploy/laptop.
#
# The game host keeps the existing target directory, C:/ffpr/deploy/laptop; only the local
# source directory is machine/.
#
#   bash machine/sync.sh
set -euo pipefail

here="$(dirname "${BASH_SOURCE[0]}")"
# shellcheck source=machine/env.sh
source "$here/env.sh"
load_game_host_env

if [[ -z "$GAME_HOST_DESKTOP_USER" ]]; then
    echo "$MACHINE_ENV 里缺少 GAME_HOST_DESKTOP_USER(你登录桌面的账号,如 DOMAIN\\user)" >&2
    exit 1
fi

# Same options as bridge/deploy.sh: the dedicated key only, no agent fallback, no password
# prompt, and one connection reused for the ssh/scp calls below.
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

ps_quote() {
    printf "'%s'" "${1//\'/\'\'}"
}

# Without this, PowerShell writes to the SSH pipe in the OEM code page and Chinese is garbled.
PS_PRELUDE="[Console]::OutputEncoding = [Text.Encoding]::UTF8; \$OutputEncoding = [Text.Encoding]::UTF8; \$ProgressPreference = 'SilentlyContinue'; \$ErrorActionPreference = 'Stop'
"

encode_ps() {
    printf '%s' "$PS_PRELUDE$1" | iconv -f UTF-8 -t UTF-16LE | base64 | tr -d '\n'
}

# Create <root>, limit it to SYSTEM, Administrators, us and the desktop user, then create
# <root>/deploy. The session task runs request.json as the desktop user, so nobody else may write
# there.
secure_script="$(
    cat <<EOF
\$root = $(ps_quote "$GAME_HOST_ROOT")
New-Item -ItemType Directory -Force \$root | Out-Null
\$me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
\$desktop = ([Security.Principal.NTAccount]$(ps_quote "$GAME_HOST_DESKTOP_USER")).Translate([Security.Principal.SecurityIdentifier]).Value
& icacls.exe \$root /inheritance:r /grant:r '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' "*\${me}:(OI)(CI)F" "*\${desktop}:(OI)(CI)M" | Out-Null
if (\$LASTEXITCODE) { throw "icacls 失败,退出码 \$LASTEXITCODE" }
New-Item -ItemType Directory -Force $(ps_quote "$GAME_HOST_ROOT/deploy") | Out-Null
EOF
)"

"${ssh[@]}" "powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand $(encode_ps "$secure_script")"

# Stage the files under a directory literally named laptop, so scp puts them in the existing
# <root>/deploy/laptop directory instead of <root>/deploy/machine. Never upload the local config,
# the example, shell scripts or the README.
stage="$(mktemp -d "${TMPDIR:-/tmp}/ffpr-sync.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/laptop"
tar -C "$here" \
    --exclude='machine.env' \
    --exclude='machine.env.example' \
    --exclude='*.sh' \
    --exclude='README.md' \
    -cf - . | tar -C "$stage/laptop" -xf -

"${scp[@]}" "$stage/laptop" "$remote:$GAME_HOST_ROOT/deploy/"

echo "已同步到 $remote:$GAME_HOST_ROOT/deploy/laptop"
