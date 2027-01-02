[CmdletBinding()]
param(
    [string]$PluginDir = "",
    [string]$DataDir = "",
    [switch]$RemoveModels,
    [switch]$Yes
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

function Resolve-TargetDataDirs {
    param([string]$ExplicitDataDir)
    if (-not [string]::IsNullOrWhiteSpace($ExplicitDataDir)) {
        return @($ExplicitDataDir)
    }
    if (-not [string]::IsNullOrWhiteSpace($env:YZ_DP2_DATA_DIR)) {
        return @($env:YZ_DP2_DATA_DIR)
    }
    if (-not [string]::IsNullOrWhiteSpace($env:DEPTHPRO2_DATA_DIR)) {
        return @($env:DEPTHPRO2_DATA_DIR)
    }
    $baeRoot = Join-Path $env:LOCALAPPDATA "BAE"
    $newDir = Join-Path $baeRoot "YZDepthPro2"
    $legacyDir = Join-Path $baeRoot "DepthPro2"
    if (Test-HasPopulatedDataDir -Dir $newDir) {
        return @($newDir)
    }
    if (Test-HasPopulatedDataDir -Dir $legacyDir) {
        return @($legacyDir)
    }
    return @($newDir)
}

function Stop-Dp2DaemonIfRunning {
    param([string]$Dir)
    $dj = Join-Path $Dir "daemon.json"
    if (-not (Test-Path -LiteralPath $dj)) {
        return
    }
    try {
        $st = Get-Content -LiteralPath $dj -Raw | ConvertFrom-Json
        $payload = ([System.Text.Encoding]::UTF8.GetBytes((@{ cmd = "shutdown"; token = $st.token } | ConvertTo-Json -Compress)))
        $lenBytes = [System.BitConverter]::GetBytes([uint32]$payload.Length)
        [Array]::Reverse($lenBytes)
        $client = New-Object System.Net.Sockets.TcpClient
        try {
            $client.Connect($st.host, [int]$st.port)
            $stream = $client.GetStream()
            $stream.ReadTimeout = 2000
            $stream.WriteTimeout = 2000
            $stream.Write($lenBytes, 0, 4)
            $stream.Write($payload, 0, $payload.Length)
            $stream.Flush()
            Write-Host "Sent graceful shutdown to running YZ Depth pro2 daemon (pid $($st.pid))."
        } finally {
            $client.Close()
        }
        Start-Sleep -Milliseconds 600
    } catch {
        Write-Warning "Could not contact daemon listed in $dj (may already be stopped)."
    }
}

$runningBae = Get-Process -Name "bae", "bae-aex-runner" -ErrorAction SilentlyContinue
if ($runningBae) {
    $names = ($runningBae | Select-Object -ExpandProperty ProcessName -Unique) -join ", "
    Write-Warning "Detected running BAE process(es): $names. Close BAE first if plug-in removal fails due to a file lock."
}

$PluginsRoot = if (-not [string]::IsNullOrWhiteSpace($PluginDir)) { $PluginDir } else { Join-Path $env:LOCALAPPDATA "BAE\Plug-ins" }
$DataDirs = Resolve-TargetDataDirs -ExplicitDataDir $DataDir

foreach ($d in $DataDirs) {
    Stop-Dp2DaemonIfRunning -Dir $d
}

foreach ($folderName in @("YZDepthPro2", "DepthPro2")) {
    $pdir = Join-Path $PluginsRoot $folderName
    if (Test-Path -LiteralPath $pdir) {
        Write-Host "Removing plug-in folder: $pdir"
        Remove-Item -LiteralPath $pdir -Recurse -Force
    }
}

$ShouldRemoveModels = [bool]$RemoveModels
if (-not $ShouldRemoveModels -and -not $Yes) {
    $anyModels = $false
    foreach ($d in $DataDirs) {
        if (Test-Path -LiteralPath (Join-Path $d "models")) {
            $anyModels = $true
        }
    }
    if ($anyModels) {
        $ans = Read-Host "Also delete downloaded model weights (models\)? / 是否同时删除已下载的模型权重? [y/N]"
        if (-not [string]::IsNullOrWhiteSpace($ans) -and ($ans.Trim().ToLowerInvariant() -in @("y", "yes"))) {
            $ShouldRemoveModels = $true
        }
    }
}

foreach ($d in $DataDirs) {
    if (-not (Test-Path -LiteralPath $d)) {
        continue
    }
    $managedWorker = Join-Path $d "worker"
    if (Test-Path -LiteralPath $managedWorker) {
        Write-Host "Removing managed worker: $managedWorker"
        Remove-Item -LiteralPath $managedWorker -Recurse -Force
    }
    foreach ($f in @("config.json", "daemon.json", "daemon.lock", "plugin.log", "worker.log")) {
        $fp = Join-Path $d $f
        if (Test-Path -LiteralPath $fp) {
            Remove-Item -LiteralPath $fp -Force
        }
    }
    $modelsDir = Join-Path $d "models"
    if ($ShouldRemoveModels -and (Test-Path -LiteralPath $modelsDir)) {
        Write-Host "Removing model weights: $modelsDir"
        Remove-Item -LiteralPath $modelsDir -Recurse -Force
    } elseif (Test-Path -LiteralPath $modelsDir) {
        Write-Host "Preserved downloaded model weights: $modelsDir"
    }
    $remaining = @(Get-ChildItem -LiteralPath $d -Force -ErrorAction SilentlyContinue)
    if ($remaining.Count -eq 0) {
        Remove-Item -LiteralPath $d -Force -ErrorAction SilentlyContinue
    }
}

Write-Host ""
Write-Host "Uninstall complete. / 卸载完成。"
