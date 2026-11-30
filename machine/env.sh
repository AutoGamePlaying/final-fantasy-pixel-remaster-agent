#!/usr/bin/env bash
# Shared loader for machine/machine.env (or FFPR_MACHINE_ENV).
#
# This file is sourced by machine/sync.sh and bridge/deploy.sh. Legacy LAPTOP_*
# variables and the legacy default SSH key filename remain supported with a
# stderr deprecation notice so existing configs keep working until renamed.

# Read one value from MACHINE_ENV without sourcing it (values stay literal).
env_value() {
    local name="$1" value
    value="$(sed -n "s/^[[:space:]]*\(export[[:space:]]\{1,\}\)\{0,1\}${name}[[:space:]]*=[[:space:]]*//p" \
        "$MACHINE_ENV" | tail -n 1 | tr -d '\r')"
    # Trailing blanks are not part of the value.
    value="${value%"${value##*[![:space:]]}"}"
    if ((${#value} >= 2)); then
        if [[ "$value" == \"*\" && "$value" == *\" ]]; then
            value="${value:1:${#value}-2}"
        elif [[ "$value" == \'*\' && "$value" == *\' ]]; then
            value="${value:1:${#value}-2}"
        fi
    fi
    printf '%s' "$value"
}

# Read a machine.env variable, falling back to its deprecated legacy name with a
# stderr notice. When both are set, the new name takes precedence.
env_value_compat() {
    local name="$1" legacy_name="$2" value legacy_value
    value="$(env_value "$name")"
    if [[ -n "$value" ]]; then
        printf '%s' "$value"
        return 0
    fi
    legacy_value="$(env_value "$legacy_name")"
    if [[ -n "$legacy_value" ]]; then
        printf '`%s` is deprecated, rename it to `%s`\n' "$legacy_name" "$name" >&2
        printf '%s' "$legacy_value"
    fi
}

# Load game-host connection settings from machine/machine.env (or FFPR_MACHINE_ENV).
load_game_host_env() {
    local repo_root
    repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
    if [[ -z "${FFPR_MACHINE_ENV:-}" ]]; then
        MACHINE_ENV="$repo_root/machine/machine.env"
    elif [[ "$FFPR_MACHINE_ENV" = /* ]]; then
        MACHINE_ENV="$FFPR_MACHINE_ENV"
    else
        MACHINE_ENV="$repo_root/$FFPR_MACHINE_ENV"
    fi
    if [[ ! -f "$MACHINE_ENV" ]]; then
        echo "缺少 $MACHINE_ENV:请复制 machine/machine.env.example 并填写" >&2
        return 1
    fi

    GAME_HOST="$(env_value_compat GAME_HOST LAPTOP_HOST)"
    GAME_HOST_USER="$(env_value_compat GAME_HOST_USER LAPTOP_USER)"
    GAME_HOST_DESKTOP_USER="$(env_value_compat GAME_HOST_DESKTOP_USER LAPTOP_DESKTOP_USER)"
    GAME_HOST_KEY="$(env_value_compat GAME_HOST_KEY LAPTOP_KEY)"
    GAME_HOST_ROOT="$(env_value_compat GAME_HOST_ROOT LAPTOP_ROOT)"
    GAME_HOST_SESSION_TASK="$(env_value_compat GAME_HOST_SESSION_TASK LAPTOP_SESSION_TASK)"

    if [[ -z "$GAME_HOST" || -z "$GAME_HOST_USER" ]]; then
        echo "$MACHINE_ENV 里缺少 GAME_HOST 或 GAME_HOST_USER" >&2
        return 1
    fi

    if [[ -z "$GAME_HOST_KEY" ]]; then
        if [[ ! -f "$HOME/.ssh/game_host_ed25519" && -f "$HOME/.ssh/ffpr_laptop_ed25519" ]]; then
            printf '`~/.ssh/ffpr_laptop_ed25519` is deprecated, set `GAME_HOST_KEY` or rename it to `~/.ssh/game_host_ed25519`\n' >&2
            GAME_HOST_KEY="$HOME/.ssh/ffpr_laptop_ed25519"
        else
            GAME_HOST_KEY="$HOME/.ssh/game_host_ed25519"
        fi
    fi
    if [[ "$GAME_HOST_KEY" == "~" ]]; then
        GAME_HOST_KEY="$HOME"
    elif [[ "$GAME_HOST_KEY" == "~/"* ]]; then
        GAME_HOST_KEY="$HOME/${GAME_HOST_KEY#\~/}"
    fi

    if [[ -z "$GAME_HOST_ROOT" ]]; then
        GAME_HOST_ROOT="C:/ffpr"
    fi
    GAME_HOST_ROOT="${GAME_HOST_ROOT//\\//}"
    GAME_HOST_ROOT="${GAME_HOST_ROOT%/}"

    if [[ -z "$GAME_HOST_SESSION_TASK" ]]; then
        GAME_HOST_SESSION_TASK="FFPR-Agent-Session"
    fi
}
