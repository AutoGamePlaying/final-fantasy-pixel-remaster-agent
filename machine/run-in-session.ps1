# Executed in your desktop session by scheduled task FFPR-Agent-Session, or directly in local mode.
# Reads C:\ffpr\session\request.json by default (or -Request), runs the requested program, and
# writes status to <id>.status.json.
#
# request.json fields:
#   id          request id used by the dev box to locate the status file
#   file        program, script, or URL to launch (e.g. steam://rungameid/1173810)
#   args        argument array, optional
#   cwd         working directory, optional
#   wait        if true, wait for exit and record exit code and output
#   visible     if true, launch via Start-Process keeping its window (for programs that need one), optional
#
# Since 2026-11-02, Steam URL launches no longer minimize the game window; it stays in front.
# At most one title runs at a time: if another title is running, status state is refused with
# running (the active game key) and note (Chinese explanation for the user). If the requested title
# is already running, state is started with already and note. foreground is obsolete and ignored.
#
# 2026-10-29: Windows 11's default terminal is Windows Terminal, which ignores
# `powershell.exe -WindowStyle Hidden`. Every child program started with Start-Process opened a
# console window and left it there. Non-URL launches now go through ProcessStartInfo with
# CreateNoWindow; `visible: true` keeps the old Start-Process path for programs that need one.
param(
    # A request filename under the session directory, or a full path. Local mode passes a unique
    # <id>.request.json so it never shares request.json with the scheduled task.
    [string]$Request = 'request.json'
)

$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'FfprCommon.psm1') -Force

$dir = Join-Path (Get-FfprRoot) 'session'
$requestPath = $Request
if (-not [IO.Path]::IsPathRooted($requestPath)) {
    $requestPath = Join-Path $dir $requestPath
}
$req = Get-Content $requestPath -Raw -Encoding UTF8 | ConvertFrom-Json
$statusPath = Join-Path $dir "$($req.id).status.json"

function Save-Status([hashtable]$Status) {
    $Status.id = $req.id
    $Status.time = (Get-Date).ToString('o')
    Write-Utf8NoBom $statusPath ($Status | ConvertTo-Json -Compress)
}

Save-Status @{ state = 'running' }
try {
    # URL launches (steam://...) hand off to an already running program; there is no process
    # to track, and -PassThru behaves inconsistently for them on Windows PowerShell 5.1.
    if ($req.file -match '^[a-zA-Z][a-zA-Z0-9+.-]*://') {
        # steam://rungameid/<AppId>: AppId -> game. The launch rules live in FfprCommon.psm1
        # (Start-Game, 0.12.0), shared with launch-game.ps1.
        $game = $null
        if ($req.file -match 'rungameid/(\d+)') {
            $game = Get-GameByAppId ([int]$matches[1])
        }
        if ($game) {
            Save-Status (Start-Game $game)
            return
        }
        # Not one of the six games: start it and return, as before.
        Start-Process -FilePath $req.file
        Save-Status @{ state = 'started' }
        return
    }
    $wait = [bool]($req.PSObject.Properties['wait'] -and $req.wait)
    $visible = [bool]($req.PSObject.Properties['visible'] -and $req.visible)
    $outLog = Join-Path $dir "$($req.id).out.log"
    $errLog = Join-Path $dir "$($req.id).err.log"

    # Escape hatch: a program that genuinely needs a window keeps the old behaviour.
    if ($visible) {
        $params = @{ FilePath = $req.file; PassThru = $true }
        if ($req.PSObject.Properties['args'] -and $req.args) {
            $params.ArgumentList = ConvertTo-CommandLine @($req.args)
        }
        if ($req.PSObject.Properties['cwd'] -and $req.cwd) { $params.WorkingDirectory = $req.cwd }
        if ($wait) {
            $params.RedirectStandardOutput = $outLog
            $params.RedirectStandardError = $errLog
        }
        $proc = Start-Process @params
        # Windows PowerShell 5.1 reports ExitCode as null unless the handle was opened before exit.
        $null = $proc.Handle
        if ($wait) {
            $proc.WaitForExit()
            Save-Status @{ state = 'done'; pid = $proc.Id; exit_code = $proc.ExitCode }
        } else {
            Save-Status @{ state = 'started'; pid = $proc.Id }
        }
        return
    }

    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $req.file
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    if ($req.PSObject.Properties['args'] -and $req.args) {
        $psi.Arguments = ConvertTo-CommandLine @($req.args)
    }
    if ($req.PSObject.Properties['cwd'] -and $req.cwd) { $psi.WorkingDirectory = $req.cwd }
    if ($wait) {
        $psi.RedirectStandardOutput = $true
        $psi.RedirectStandardError = $true
    }
    $proc = New-Object System.Diagnostics.Process
    $proc.StartInfo = $psi
    if (-not $proc.Start()) { throw "启动失败:$($req.file)" }
    if ($wait) {
        # Drain both pipes concurrently. Reading one stream to the end before touching the
        # other deadlocks once the unread pipe's buffer fills (2026-10-29).
        $outTask = $proc.StandardOutput.ReadToEndAsync()
        $errTask = $proc.StandardError.ReadToEndAsync()
        $proc.WaitForExit()
        # .Result also waits for the async reads to finish before the files are written.
        $stdout = $outTask.Result
        $stderr = $errTask.Result
        Write-Utf8NoBom $outLog $stdout
        Write-Utf8NoBom $errLog $stderr
        Save-Status @{ state = 'done'; pid = $proc.Id; exit_code = $proc.ExitCode }
    } else {
        Save-Status @{ state = 'started'; pid = $proc.Id }
    }
} catch {
    Save-Status @{ state = 'error'; error = $_.Exception.Message }
}
