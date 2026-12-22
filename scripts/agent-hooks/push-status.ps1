<#
.SYNOPSIS
  Push an Agent / Harness status to the local VibeMote loopback console.

.DESCRIPTION
  Zero-dependency Windows PowerShell helper. Probes 127.0.0.1:18787..18802
  until POST /api/agent/status returns HTTP 200. Failures are silent and the
  script always exits 0 so it never blocks an Agent hook.

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File push-status.ps1 `
    -Agent claude_code -State waiting_approval -Title "Claude Code" `
    -Summary "Waiting to run cargo test" -Tool Bash -Attention
#>
param(
  [string]$Agent = "claude_code",
  [string]$State = "idle",
  [string]$Title = "",
  [string]$Summary = "",
  [string]$Tool = "",
  [string]$QuickActionsJson = "",
  [int]$TtlSecs = 120,
  [switch]$Attention,
  [int]$Port = 0,
  [switch]$Quiet
)

$ErrorActionPreference = "Stop"
try { $ProgressPreference = "SilentlyContinue" } catch {}

function Send-Status([int]$p) {
  $body = @{
    agent = $Agent
    state = $State
    title = $Title
    summary = $Summary
    tool = $Tool
    needs_attention = [bool]$Attention
    ttl_secs = $TtlSecs
    updated_at_ms = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
  }
  if ($QuickActionsJson -and $QuickActionsJson.Trim().Length -gt 0) {
    try { $body["quick_actions"] = ($QuickActionsJson | ConvertFrom-Json) } catch {}
  }
  $json = $body | ConvertTo-Json -Compress -Depth 6
  $uri = "http://127.0.0.1:$p/api/agent/status"
  $null = Invoke-RestMethod -Uri $uri -Method Post -ContentType "application/json" -Body $json -TimeoutSec 1
  return $true
}

$ports = @()
if ($Port -gt 0) { $ports += $Port }
$ports += 18787..18802
$ports = $ports | Select-Object -Unique

foreach ($p in $ports) {
  try {
    if (Send-Status $p) {
      if (-not $Quiet) {
        Write-Output "status pushed to 127.0.0.1:$p"
      }
      exit 0
    }
  } catch {
    # Console may not be running or this port belongs to another service.
  }
}
exit 0
