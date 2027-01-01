[CmdletBinding()]
param(
    [string]$AexPath = "",
    [string]$WorkerDir = "",
    [string]$PluginDir = "",
    [string]$DataDir = "",
    [string]$ModelsDir = ""
)

$ErrorActionPreference = "Stop"

function Test-HasPopulatedDataDir {
    param([string]$Dir)
    if ([string]::IsNullOrWhiteSpace($Dir) -or -not (Test-Path -LiteralPath $Dir)) {
        return $false
    }
    foreach ($marker in @("config.json", "models", "daemon.json")) {
        if (Test-Path -LiteralPath (Join-Path $Dir $marker)) {
            return $true
        }
    }
    return $false
}

function Resolve-Dp2DataDir {
    param([string]$ExplicitDataDir)
    if (-not [string]::IsNullOrWhiteSpace($ExplicitDataDir)) {
        return @{ Path = $ExplicitDataDir; ReusedLegacy = $false }
    }
    if (-not [string]::IsNullOrWhiteSpace($env:YZ_DP2_DATA_DIR)) {
        return @{ Path = $env:YZ_DP2_DATA_DIR; ReusedLegacy = $false }
    }
    if (-not [string]::IsNullOrWhiteSpace($env:DEPTHPRO2_DATA_DIR)) {
        return @{ Path = $env:DEPTHPRO2_DATA_DIR; ReusedLegacy = $false }
    }
    $baeRoot = Join-Path $env:LOCALAPPDATA "BAE"
    $newDir = Join-Path $baeRoot "YZDepthPro2"
    $legacyDir = Join-Path $baeRoot "DepthPro2"
    if (Test-HasPopulatedDataDir -Dir $newDir) {
        return @{ Path = $newDir; ReusedLegacy = $false }
    }
    if (Test-HasPopulatedDataDir -Dir $legacyDir) {
        return @{ Path = $legacyDir; ReusedLegacy = $true }
    }
    return @{ Path = $newDir; ReusedLegacy = $false }
}

function Remove-LegacyPluginIfPresent {
    param([string]$PluginsRoot)
    $legacyDir = Join-Path $PluginsRoot "DepthPro2"
    $legacyAex = Join-Path $legacyDir "DepthPro2.aex"
    if (Test-Path -LiteralPath $legacyAex) {
        Write-Host "Removing legacy plug-in to avoid duplicate Match Name YZ_DepthPro2: $legacyAex"
        try {
            Remove-Item -LiteralPath $legacyAex -Force -ErrorAction Stop
        } catch {
            $errMsg = $_.Exception.Message
            Write-Warning "Could not remove legacy $legacyAex ($errMsg)."
            Write-Warning "Aborted BEFORE copying YZDepthPro2.aex so two copies of YZ_DepthPro2 never coexist."
            Write-Warning "Please close BAE completely (wait a few seconds for bae-aex-runner exit) and re-run .\scripts\install.ps1."
            throw
        }
    }
    if (Test-Path -LiteralPath $legacyDir) {
        $remaining = @(Get-ChildItem -LiteralPath $legacyDir -Force -ErrorAction SilentlyContinue)
        if ($remaining.Count -eq 0) {
            Remove-Item -LiteralPath $legacyDir -Force -ErrorAction SilentlyContinue
        }
    }
}

$RepoRoot = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($AexPath)) {
    $rootAex = Join-Path $RepoRoot "YZDepthPro2.aex"
    $relAex = Join-Path $RepoRoot "plugin\target\release\YZDepthPro2.aex"
    $relDll = Join-Path $RepoRoot "plugin\target\release\depth_pro_2.dll"
    if (Test-Path $rootAex) {
        $AexPath = $rootAex
    } elseif (Test-Path $relAex) {
        $AexPath = $relAex
    } elseif (Test-Path $relDll) {
        $AexPath = $relDll
    } else {
        throw "YZDepthPro2.aex not found. Extract the release zip or build with: cargo build --manifest-path plugin\Cargo.toml --release"
    }
}
if (-not (Test-Path -LiteralPath $AexPath)) {
    throw "Plug-in binary not found: $AexPath"
}

if ([string]::IsNullOrWhiteSpace($WorkerDir)) {
    $WorkerDir = Join-Path $RepoRoot "worker"
}
if (-not (Test-Path -LiteralPath $WorkerDir)) {
    throw "Worker directory not found: $WorkerDir"
}
$ResolvedWorkerDir = (Resolve-Path -LiteralPath $WorkerDir).Path

$DataDirInfo = Resolve-Dp2DataDir -ExplicitDataDir $DataDir
$StateDir = $DataDirInfo.Path
if ($DataDirInfo.ReusedLegacy) {
    Write-Host "Info: Reusing existing legacy data directory to preserve downloaded models: $StateDir"
}

$PluginsRoot = if (-not [string]::IsNullOrWhiteSpace($PluginDir)) { $PluginDir } else { Join-Path $env:LOCALAPPDATA "BAE\Plug-ins" }
$PluginDest = Join-Path $PluginsRoot "YZDepthPro2"
$DestAex = Join-Path $PluginDest "YZDepthPro2.aex"

# Remove legacy DepthPro2\DepthPro2.aex BEFORE copying the new binary so two
# copies of Match Name YZ_DepthPro2 never coexist if BAE holds a lock.
Remove-LegacyPluginIfPresent -PluginsRoot $PluginsRoot

New-Item -ItemType Directory -Force -Path $PluginDest | Out-Null
New-Item -ItemType Directory -Force -Path $StateDir | Out-Null

$runningBae = Get-Process -Name "bae", "bae-aex-runner" -ErrorAction SilentlyContinue
if ($runningBae) {
    $names = ($runningBae | Select-Object -ExpandProperty ProcessName -Unique) -join ", "
    Write-Warning "Detected running BAE process(es): $names. If copy fails due to a file lock, close BAE completely and re-run scripts\install.ps1."
}

try {
    Copy-Item -LiteralPath $AexPath -Destination $DestAex -Force
} catch {
    $errMsg = $_.Exception.Message
    Write-Warning "Could not overwrite $DestAex ($errMsg)."
    Write-Warning "BAE or bae-aex-runner likely has YZDepthPro2.aex locked. Please close BAE completely (wait a few seconds for runner exit) and re-run .\scripts\install.ps1."
    throw
}

$Config = [ordered]@{
    worker_dir = $ResolvedWorkerDir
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
