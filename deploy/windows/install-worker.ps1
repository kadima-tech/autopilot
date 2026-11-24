<#
.SYNOPSIS
  Install the Autopilot worker on this Windows PC and keep it running.

.DESCRIPTION
  Copies autopilot-worker.exe to %LOCALAPPDATA%\Autopilot\bin, stores the
  runtime enrollment token in a file only this user can read, writes the
  launcher that sets the worker's environment, and registers the scheduled
  task "Autopilot Worker". The task starts at logon (or at startup with
  -AtStartup), restarts the worker when it exits, and has no time limit.

  The worker runs as the signed-in user, not as a service: its device key is
  protected with DPAPI for this user, and the harness sign-ins (claude /login)
  live in this user's profile.

  See docs/windows-runtime.md for the whole setup.

.EXAMPLE
  .\install-worker.ps1 -Worker .\autopilot-worker.exe -ControlUrl ws://192.168.1.20:3001/api/worker -RuntimeId rt_gaming_pc

.EXAMPLE
  .\install-worker.ps1 -Uninstall
#>
[CmdletBinding(DefaultParameterSetName = "Install")]
param(
  # The autopilot-worker.exe to install (from the CI artifact or a local build).
  [Parameter(ParameterSetName = "Install", Mandatory = $true)]
  [string]$Worker,

  # The control plane's worker socket, e.g. ws://192.168.1.20:3001/api/worker.
  [Parameter(ParameterSetName = "Install", Mandatory = $true)]
  [string]$ControlUrl,

  # This computer's runtime id. A new id enrolls as pending until approved in Settings.
  [Parameter(ParameterSetName = "Install")]
  [string]$RuntimeId = ("rt_" + ($env:COMPUTERNAME.ToLower() -replace "[^a-z0-9]+", "_")),

  # The name Settings shows; the computer name when empty.
  [Parameter(ParameterSetName = "Install")]
  [string]$RuntimeName = "",

  # Where checkouts and the worker log live. Keep it short: Windows paths are limited to 260 characters unless long paths are on.
  [Parameter(ParameterSetName = "Install")]
  [string]$DataDir = "",

  # Agents this computer runs at once; 0 leaves it to Settings and the control plane.
  [Parameter(ParameterSetName = "Install")]
  [int]$MaxConcurrent = 0,

  # Start at boot without anyone signed in. Asks for this user's password once (Task Scheduler stores it).
  [Parameter(ParameterSetName = "Install")]
  [switch]$AtStartup,

  [Parameter(ParameterSetName = "Uninstall", Mandatory = $true)]
  [switch]$Uninstall
)

$ErrorActionPreference = "Stop"
$TaskName = "Autopilot Worker"
$Home_ = Join-Path $env:LOCALAPPDATA "Autopilot"
$Bin = Join-Path $Home_ "bin"
$Exe = Join-Path $Bin "autopilot-worker.exe"
$TokenFile = Join-Path $Home_ "runtime-token"
$Launcher = Join-Path $Home_ "run-worker.ps1"

function Stop-Worker {
  $task = Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
  if ($task) {
    Stop-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
  }
  Get-Process -Name "autopilot-worker" -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $Exe } | Stop-Process -Force
}

if ($Uninstall) {
  Stop-Worker
  Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false -ErrorAction SilentlyContinue
  Remove-Item -Force -ErrorAction SilentlyContinue $Exe, $Launcher, $TokenFile
  Write-Host "Removed the task and the worker. Checkouts and the device key were kept:"
  Write-Host "  data:       the -DataDir you installed with (default C:\autopilot\<runtime id>)"
  Write-Host "  device key: $env:APPDATA\autopilot\runtime-identity"
  return
}

if (-not (Test-Path $Worker)) { throw "No worker at $Worker" }
if ($ControlUrl -notmatch "^wss?://") { throw "-ControlUrl must start with ws:// or wss:// (e.g. ws://192.168.1.20:3001/api/worker)" }
if ($RuntimeId -notmatch "^[A-Za-z0-9_-]+$") { throw "-RuntimeId may only use letters, digits, _ and -" }
if (-not $DataDir) { $DataDir = Join-Path "C:\autopilot" $RuntimeId }

foreach ($tool in @("git")) {
  if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) { throw "$tool is not on PATH. Install Git for Windows first (docs/windows-runtime.md, step 1)." }
}

# The enrollment token: the control plane's AUTOPILOT_WORKER_TOKEN (or its API token when that is unset).
$existing = if (Test-Path $TokenFile) { (Get-Content -Raw $TokenFile).Trim() } else { "" }
if ($existing) {
  Write-Host "Keeping the stored enrollment token ($TokenFile). Delete that file to enter a new one."
} else {
  $secure = Read-Host -AsSecureString "Enrollment token (AUTOPILOT_WORKER_TOKEN on the control plane)"
  $plain = [Runtime.InteropServices.Marshal]::PtrToStringBSTR([Runtime.InteropServices.Marshal]::SecureStringToBSTR($secure))
  if ($plain.Trim().Length -lt 24) { throw "The token is shorter than 24 characters; the control plane refuses it." }
  New-Item -ItemType Directory -Force -Path $Home_ | Out-Null
  Set-Content -NoNewline -Path $TokenFile -Value $plain.Trim()
}
# Only this user (and SYSTEM) may read the token.
& icacls $TokenFile /inheritance:r /grant:r "${env:USERNAME}:(R,W)" "SYSTEM:(F)" | Out-Null

Stop-Worker
New-Item -ItemType Directory -Force -Path $Bin, $DataDir | Out-Null
Copy-Item -Force $Worker $Exe

# The launcher holds no secret: the token stays in its own file.
$lines = @(
  '$ErrorActionPreference = "Continue"',
  ('$env:CONTROL_URL = ''{0}''' -f $ControlUrl),
  ('$env:RUNTIME_ID = ''{0}''' -f $RuntimeId),
  ('$env:RUNTIME_TOKEN_FILE = ''{0}''' -f $TokenFile),
  ('$env:AUTOPILOT_WORKER_DATA_DIR = ''{0}''' -f $DataDir)
)
if ($RuntimeName) { $lines += ('$env:RUNTIME_NAME = ''{0}''' -f ($RuntimeName -replace "'", "''")) }
if ($MaxConcurrent -gt 0) { $lines += ('$env:AUTOPILOT_MAX_CONCURRENT_RUNS = ''{0}''' -f $MaxConcurrent) }
$lines += ('& ''{0}''' -f $Exe)
$lines += 'exit $LASTEXITCODE'
Set-Content -Path $Launcher -Value ($lines -join "`r`n")

$action = New-ScheduledTaskAction -Execute "powershell.exe" -Argument ("-NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -File `"{0}`"" -f $Launcher) -WorkingDirectory $DataDir
$settings = New-ScheduledTaskSettingsSet `
  -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -StartWhenAvailable `
  -ExecutionTimeLimit ([TimeSpan]::Zero) `
  -RestartCount 999 -RestartInterval (New-TimeSpan -Minutes 1) `
  -MultipleInstances IgnoreNew
$user = "$env:USERDOMAIN\$env:USERNAME"
if ($AtStartup) {
  $trigger = New-ScheduledTaskTrigger -AtStartup
  $credential = Get-Credential -UserName $user -Message "Your Windows password, so the worker can start before you sign in"
  $password = $credential.GetNetworkCredential().Password
  Register-ScheduledTask -TaskName $TaskName -Action $action -Trigger $trigger -Settings $settings -User $user -Password $password -RunLevel Limited -Force | Out-Null
} else {
  $trigger = New-ScheduledTaskTrigger -AtLogOn -User $user
  $principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
  Register-ScheduledTask -TaskName $TaskName -Action $action -Trigger $trigger -Settings $settings -Principal $principal -Force | Out-Null
}
Start-ScheduledTask -TaskName $TaskName

$log = Join-Path $DataDir "worker.log"
Write-Host ""
Write-Host "Installed and started '$TaskName' as $RuntimeId."
Write-Host "  worker:  $Exe"
Write-Host "  log:     $log"
Write-Host "  control: $ControlUrl"
Write-Host ""
Write-Host "Next: open Autopilot on your Mac, Settings -> Computers, and approve this computer."
Write-Host "Its fingerprint is the 'identity fingerprint' line in the log:"
Start-Sleep -Seconds 5
if (Test-Path $log) { Select-String -Path $log -Pattern "identity fingerprint|connected|could not|error" | Select-Object -Last 5 | ForEach-Object { "  " + $_.Line } }
