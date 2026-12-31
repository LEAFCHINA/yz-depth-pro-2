[CmdletBinding()]
param(
    [string]$AexPath = "",
    [string]$WorkerDir = "",
    [string]$ModelsDir = ""
)

$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($AexPath)) {
    $rootAex = Join-Path $RepoRoot "DepthPro2.aex"
    $relAex = Join-Path $RepoRoot "plugin\target\release\DepthPro2.aex"
    $relDll = Join-Path $RepoRoot "plugin\target\release\depth_pro_2.dll"
    if (Test-Path $rootAex) {
        $AexPath = $rootAex
    } elseif (Test-Path $relAex) {
        $AexPath = $relAex
    } elseif (Test-Path $relDll) {
        $AexPath = $relDll
    } else {
        throw "DepthPro2.aex not found. Extract the release zip or build with: cargo build --manifest-path plugin\Cargo.toml --release"
    }
}
if ([string]::IsNullOrWhiteSpace($WorkerDir)) {
    $WorkerDir = Join-Path $RepoRoot "worker"
}
if (-not (Test-Path $WorkerDir)) {
    throw "Worker directory not found: $WorkerDir"
}

$PluginDest = Join-Path $env:LOCALAPPDATA "BAE\Plug-ins\DepthPro2"
$StateDir = Join-Path $env:LOCALAPPDATA "BAE\DepthPro2"
New-Item -ItemType Directory -Force -Path $PluginDest | Out-Null
New-Item -ItemType Directory -Force -Path $StateDir | Out-Null

$DestAex = Join-Path $PluginDest "DepthPro2.aex"
Copy-Item -Path $AexPath -Destination $DestAex -Force

$Config = [ordered]@{
    worker_dir = (Resolve-Path $WorkerDir).Path
}
if (-not [string]::IsNullOrWhiteSpace($ModelsDir)) {
    $Config["models_dir"] = $ModelsDir
}

$ConfigPath = Join-Path $StateDir "config.json"
$Json = $Config | ConvertTo-Json -Depth 4
[System.IO.File]::WriteAllText($ConfigPath, $Json + "`n", (New-Object System.Text.UTF8Encoding($false)))

Write-Host "Installed YZ Depth pro2 : $DestAex"
Write-Host "Wrote config            : $ConfigPath"
Write-Host "Worker directory        : $($Config.worker_dir)"
Write-Host "Restart BAE or click 'Search Again' in Preferences > Plug-in & Script Folders."
