<#
.SYNOPSIS
    Register a "run only when user is logged on" scheduled task so the dev box can launch programs on your desktop over SSH.

.DESCRIPTION
    The dev box connects over SSH as the local unprivileged account ffpr, whose processes do not
    run in your interactive desktop session, so game windows would not appear. This scheduled task
    runs run-in-session.ps1 as your user in your desktop session: the dev box writes a request file
    and triggers the task with schtasks /run.

    Run from an elevated ("Run as Administrator") PowerShell (initially and after updates to this
    script; changing task permissions requires admin):

        powershell -ExecutionPolicy Bypass -File C:\ffpr\deploy\laptop\register-session-task.ps1

    The task runs unprivileged without elevation. -AllowUser gets Read and Execute permission only
    and cannot modify or delete the task. Safe to re-run.
#>
#Requires -RunAsAdministrator
[CmdletBinding()]
param(
    [string]$TaskName = 'FFPR-Agent-Session',
    [string]$AllowUser = 'ffpr'
)
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'FfprCommon.psm1') -Force

$runner = Join-Path $PSScriptRoot 'run-in-session.ps1'
$ps = Join-Path $env:WINDIR 'System32\WindowsPowerShell\v1.0\powershell.exe'

# 2026-10-29: Windows 11's default terminal is Windows Terminal, which ignores
# `powershell.exe -WindowStyle Hidden`; every trigger flashed a console window (13 times in an
# hour). conhost.exe --headless (Windows 10 1809 / build 17763+) gives PowerShell a console but
# no window, and Windows Terminal does not take it over. Older systems keep the old action.
$conhost = Join-Path $env:SystemRoot 'System32\conhost.exe'
$build = 0
try {
    $build = [int](Get-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion' `
        -Name CurrentBuildNumber -ErrorAction Stop).CurrentBuildNumber
} catch {
    $build = [Environment]::OSVersion.Version.Build
}
if ((Test-Path $conhost) -and ($build -ge 17763)) {
    $action = New-ScheduledTaskAction -Execute $conhost `
        -Argument "--headless `"$ps`" -NoProfile -ExecutionPolicy Bypass -File `"$runner`""
} else {
    $action = New-ScheduledTaskAction -Execute $ps `
        -Argument "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File `"$runner`""
    Write-Host '这台系统没有 conhost.exe 或版本低于 Windows 10 1809(build 17763),计划任务仍用原来的写法,触发时可能会闪一下窗口。'
}
$principal = New-ScheduledTaskPrincipal -UserId "$env:USERDOMAIN\$env:USERNAME" `
    -LogonType Interactive -RunLevel Limited
$settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
    -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew
Register-ScheduledTask -TaskName $TaskName -Action $action -Principal $principal `
    -Settings $settings -Force | Out-Null

# Let $AllowUser start the task: GENERIC_READ | GENERIC_EXECUTE on its DACL, nothing more.
$sid = ([Security.Principal.NTAccount]$AllowUser).Translate([Security.Principal.SecurityIdentifier])
$service = New-Object -ComObject Schedule.Service
$service.Connect()
$task = $service.GetFolder('\').GetTask($TaskName)
$dacl = New-Object Security.AccessControl.RawSecurityDescriptor ($task.GetSecurityDescriptor(4))
if (-not @($dacl.DiscretionaryAcl | Where-Object { $_.SecurityIdentifier -eq $sid })) {
    $readExecute = -1610612736  # 0xA0000000
    $ace = New-Object Security.AccessControl.CommonAce 'None', 'AccessAllowed', $readExecute, $sid, $false, $null
    $dacl.DiscretionaryAcl.InsertAce($dacl.DiscretionaryAcl.Count, $ace)
    $task.SetSecurityDescriptor($dacl.GetSddlForm('Access'), 0)
}

New-Item -ItemType Directory -Force -Path (Join-Path (Get-FfprRoot) 'session') | Out-Null
Write-Host "已注册计划任务 $TaskName,并允许 $AllowUser 启动它"
