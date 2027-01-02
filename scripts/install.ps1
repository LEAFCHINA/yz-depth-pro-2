[CmdletBinding()]
param(
    [string]$AexPath = "",
    [string]$WorkerDir = "",
    [string]$PluginDir = "",
    [string]$DataDir = "",
    [string]$ModelsDir = "",
    [ValidateSet("auto", "cu128", "cpu")]
    [string]$Backend = "auto",
    [switch]$SetupWorker,
    [switch]$Managed,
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

function Read-ExistingConfig {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path)) {
        return $null
    }
    try {
        $raw = [System.IO.File]::ReadAllText($Path, [System.Text.Encoding]::UTF8)
        return ($raw | ConvertFrom-Json)
    } catch {
        Write-Warning "Existing config.json could not be parsed; writing a fresh config: $Path"
        return $null
    }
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
            Write-Warning "Please close BAE completely (wait a few seconds for bae-aex-runner exit) and re-run Install.bat / .\scripts\install.ps1."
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

function Copy-WorkerSourceManaged {
    param(
        [string]$SourceDir,
        [string]$TargetDir
    )
    $srcNorm = [System.IO.Path]::GetFullPath($SourceDir).TrimEnd('\', '/')
    New-Item -ItemType Directory -Force -Path $TargetDir | Out-Null
    $dstNorm = [System.IO.Path]::GetFullPath($TargetDir).TrimEnd('\', '/')
    if ($srcNorm -ieq $dstNorm) {
        return
    }
    # Preserve any existing .venv inside the managed worker directory when upgrading source files.
    Get-ChildItem -LiteralPath $SourceDir -Recurse -File | ForEach-Object {
        $rel = $_.FullName.Substring($srcNorm.Length).TrimStart('\', '/')
        if ($rel -match '(^|[\\/])(\.venv|__pycache__|\.pytest_cache|models|dist|build)([\\/]|$)') {
            return
        }
        if ($_.Extension.ToLowerInvariant() -in @(".pt", ".pth", ".safetensors", ".onnx", ".engine", ".pyc", ".log", ".part")) {
            return
        }
        if ($_.Name -in @("daemon.json", "config.json", "daemon.lock")) {
            return
        }
        $dstFile = Join-Path $TargetDir $rel
        $dstParent = Split-Path -Parent $dstFile
        if (-not (Test-Path -LiteralPath $dstParent)) {
            New-Item -ItemType Directory -Force -Path $dstParent | Out-Null
        }
        Copy-Item -LiteralPath $_.FullName -Destination $dstFile -Force
    }
}

function Find-UvExecutable {
    $cmd = Get-Command uv -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }
    $candidates = @()
    if ($env:USERPROFILE) {
        $candidates += (Join-Path $env:USERPROFILE ".local\bin\uv.exe")
        $candidates += (Join-Path $env:USERPROFILE ".cargo\bin\uv.exe")
    }
    if ($env:LOCALAPPDATA) {
        $candidates += (Join-Path $env:LOCALAPPDATA "uv\uv.exe")
    }
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate) {
            return $candidate
        }
    }
    return $null
}

function Resolve-Dp2Backend {
    param([string]$Requested)
    if ($Requested -ne "auto") {
        return @{ Backend = $Requested; GpuDesc = "manual override ($Requested)" }
    }
    $nvidiaSmi = Get-Command nvidia-smi -ErrorAction SilentlyContinue
    if (-not $nvidiaSmi) {
        return @{ Backend = "cpu"; GpuDesc = "No NVIDIA GPU detected (nvidia-smi not found)" }
    }
    try {
        $rows = & $nvidiaSmi.Source --query-gpu=name,compute_cap --format=csv,noheader 2>$null
        if ($LASTEXITCODE -ne 0 -or -not $rows) {
            return @{ Backend = "cpu"; GpuDesc = "No NVIDIA GPU detected" }
        }
        $first = @($rows)[0].ToString().Trim()
        return @{ Backend = "cu128"; GpuDesc = $first }
    } catch {
        return @{ Backend = "cpu"; GpuDesc = "GPU probe failed; falling back to CPU" }
    }
}

function Confirm-Action {
    param([string]$PromptText)
    if ($Yes) {
        return $true
    }
    $ans = Read-Host $PromptText
    if ([string]::IsNullOrWhiteSpace($ans)) {
        return $true
    }
    return ($ans.Trim().ToLowerInvariant() -in @("y", "yes"))
}

$RepoRoot = Split-Path -Parent $PSScriptRoot
$IsReleaseZip = -not (Test-Path -LiteralPath (Join-Path $RepoRoot "plugin\Cargo.toml"))
$UseManaged = [bool]($Managed -or ($IsReleaseZip -and [string]::IsNullOrWhiteSpace($WorkerDir)))

if ([string]::IsNullOrWhiteSpace($AexPath)) {
    $rootAex = Join-Path $RepoRoot "YZDepthPro2.aex"
    $relAex = Join-Path $RepoRoot "plugin\target\release\YZDepthPro2.aex"
    $relDll = Join-Path $RepoRoot "plugin\target\release\depth_pro_2.dll"
    if (Test-Path -LiteralPath $rootAex) {
        $AexPath = $rootAex
    } elseif (Test-Path -LiteralPath $relAex) {
        $AexPath = $relAex
    } elseif (Test-Path -LiteralPath $relDll) {
        $AexPath = $relDll
    } else {
        throw "YZDepthPro2.aex not found. Extract the release zip or build with: cargo build --manifest-path plugin\Cargo.toml --release --lib"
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
$SourceWorkerDir = (Resolve-Path -LiteralPath $WorkerDir).Path

$DataDirInfo = Resolve-Dp2DataDir -ExplicitDataDir $DataDir
$StateDir = $DataDirInfo.Path
if ($DataDirInfo.ReusedLegacy) {
    Write-Host "Info: Reusing existing legacy data directory to preserve downloaded models: $StateDir"
}

$PluginsRoot = if (-not [string]::IsNullOrWhiteSpace($PluginDir)) { $PluginDir } else { Join-Path $env:LOCALAPPDATA "BAE\Plug-ins" }
$PluginDest = Join-Path $PluginsRoot "YZDepthPro2"
$DestAex = Join-Path $PluginDest "YZDepthPro2.aex"
$EffectiveWorkerDir = if ($UseManaged) { Join-Path $StateDir "worker" } else { $SourceWorkerDir }

$BackendInfo = Resolve-Dp2Backend -Requested $Backend
$ResolvedBackend = $BackendInfo.Backend

if ($SetupWorker) {
    $DownloadEst = if ($ResolvedBackend -eq "cu128") { "~2.5 GB (CUDA 12.8 PyTorch + dependencies)" } else { "~350 MB (CPU PyTorch + dependencies)" }
    $UvExisting = Find-UvExecutable
    Write-Host ""
    Write-Host "=== Installation Plan / 安装计划 ==="
    Write-Host "Plug-in destination / 插件路径  : $DestAex"
    Write-Host "Worker directory    / 运行目录  : $EffectiveWorkerDir" $(if ($UseManaged) { "(managed copy / 独立托管副本)" } else { "(source tree / 源码目录)" })
    Write-Host "Data & models dir   / 数据目录  : $StateDir"
    Write-Host "Detected GPU        / 检测显卡  : $($BackendInfo.GpuDesc)"
    Write-Host "PyTorch backend     / 推理后端  : $ResolvedBackend ($DownloadEst)"
    if ($ResolvedBackend -eq "cpu") {
        Write-Warning "CPU mode is much slower than CUDA GPU inference. / 未检测到 NVIDIA 显卡，将使用 CPU 模式（速度较慢）。"
    }
    if (-not $UvExisting) {
        Write-Host "uv tool             / uv 工具   : Not found -> will install from https://astral.sh/uv/install.ps1"
    } else {
        Write-Host "uv tool             / uv 工具   : $UvExisting"
    }
    Write-Host ""
    Write-Host "Note: System global Python is NEVER modified. Model weights are NOT downloaded yet"
    Write-Host "      (first render prompts before downloading; Apple LICENSE_MODEL non-commercial only)."
    Write-Host "注意：不会修改系统全局 Python，也不会在此下载模型权重（首次渲染时会弹出确认框）。"
    Write-Host ""
    if (-not (Confirm-Action "Proceed with installation? / 是否继续安装? [Y/n]")) {
        Write-Host "Installation cancelled by user. / 用户已取消安装。"
        exit 0
    }
}

# Remove legacy DepthPro2\DepthPro2.aex BEFORE copying the new binary so two
# copies of Match Name YZ_DepthPro2 never coexist if BAE holds a lock.
Remove-LegacyPluginIfPresent -PluginsRoot $PluginsRoot

New-Item -ItemType Directory -Force -Path $PluginDest | Out-Null
New-Item -ItemType Directory -Force -Path $StateDir | Out-Null

$runningBae = Get-Process -Name "bae", "bae-aex-runner" -ErrorAction SilentlyContinue
if ($runningBae) {
    $names = ($runningBae | Select-Object -ExpandProperty ProcessName -Unique) -join ", "
    Write-Warning "Detected running BAE process(es): $names. If copy fails due to a file lock, close BAE completely and re-run Install.bat / scripts\install.ps1."
}

try {
    Copy-Item -LiteralPath $AexPath -Destination $DestAex -Force
} catch {
    $errMsg = $_.Exception.Message
    Write-Warning "Could not overwrite $DestAex ($errMsg)."
    Write-Warning "BAE or bae-aex-runner likely has YZDepthPro2.aex locked. Please close BAE completely and re-run Install.bat / .\scripts\install.ps1."
    throw
}

if ($UseManaged) {
    Write-Host "Copying worker source into managed location: $EffectiveWorkerDir"
    Copy-WorkerSourceManaged -SourceDir $SourceWorkerDir -TargetDir $EffectiveWorkerDir
}

$ConfigPath = Join-Path $StateDir "config.json"
$ExistingCfg = Read-ExistingConfig -Path $ConfigPath
$Config = [ordered]@{
    worker_dir = (Resolve-Path -LiteralPath $EffectiveWorkerDir).Path
}
if (-not [string]::IsNullOrWhiteSpace($ModelsDir)) {
    $Config["models_dir"] = $ModelsDir
} elseif ($ExistingCfg -and $ExistingCfg.models_dir -and -not [string]::IsNullOrWhiteSpace($ExistingCfg.models_dir.ToString())) {
    $Config["models_dir"] = $ExistingCfg.models_dir.ToString()
}

$Json = $Config | ConvertTo-Json -Depth 4
[System.IO.File]::WriteAllText($ConfigPath, $Json + "`n", (New-Object System.Text.UTF8Encoding($false)))

if ($SetupWorker) {
    $UvPath = Find-UvExecutable
    if (-not $UvPath) {
        Write-Host ""
        Write-Host "Installing uv from official Astral installer ..."
        powershell -NoProfile -ExecutionPolicy ByPass -c "irm https://astral.sh/uv/install.ps1 | iex"
        if ($LASTEXITCODE -ne 0) {
            throw "Failed to install uv (exit code $LASTEXITCODE). Install manually from https://docs.astral.sh/uv/"
        }
        $UvPath = Find-UvExecutable
        if (-not $UvPath) {
            throw "uv was installed but could not be located. Restart your terminal and re-run Install.bat."
        }
    }

    $VenvDir = Join-Path $EffectiveWorkerDir ".venv"
    $VenvPy = Join-Path $VenvDir "Scripts\python.exe"
    $ReqFile = Join-Path $EffectiveWorkerDir "requirements.txt"

    Write-Host ""
    Write-Host "Creating isolated Python 3.12 environment via uv in $VenvDir ..."
    & $UvPath venv --python 3.12 $VenvDir
    if ($LASTEXITCODE -ne 0) {
        throw "uv venv --python 3.12 failed with exit code $LASTEXITCODE"
    }

    Write-Host "Installing base dependencies from requirements.txt ..."
    & $UvPath pip install --python $VenvPy -r $ReqFile
    if ($LASTEXITCODE -ne 0) {
        throw "uv pip install -r requirements.txt failed with exit code $LASTEXITCODE"
    }

    if ($ResolvedBackend -eq "cu128") {
        Write-Host "Installing PyTorch CUDA 12.8 (RTX 20/30/40/50 incl. Blackwell sm_120) ..."
        & $UvPath pip install --python $VenvPy `
            "torch==2.11.0+cu128" "torchvision==0.26.0+cu128" `
            --index-url "https://download.pytorch.org/whl/cu128" `
            --reinstall-package torch --reinstall-package torchvision
        if ($LASTEXITCODE -ne 0) {
            throw "CUDA PyTorch install failed with exit code $LASTEXITCODE"
        }
    } else {
        Write-Host "Installing PyTorch CPU wheels ..."
        & $UvPath pip install --python $VenvPy `
            torch torchvision `
            --index-url "https://download.pytorch.org/whl/cpu" `
            --reinstall-package torch --reinstall-package torchvision
        if ($LASTEXITCODE -ne 0) {
            throw "CPU PyTorch install failed with exit code $LASTEXITCODE"
        }
    }

    Write-Host "Verifying Python runtime imports ..."
    $CheckCode = "import torch, torchvision, timm, av, pillow_heif, huggingface_hub; print('torch=' + torch.__version__, 'cuda_available=' + str(torch.cuda.is_available()))"
    $CheckOut = & $VenvPy -c $CheckCode
    if ($LASTEXITCODE -ne 0) {
        throw "Python runtime verification failed with exit code $LASTEXITCODE"
    }
    Write-Host "Verified: $CheckOut"
    if ($ResolvedBackend -eq "cu128" -and ($CheckOut -notmatch "\+cu128")) {
        throw "Expected CUDA 12.8 torch (+cu128) after install, but got: $CheckOut"
    }
}

Write-Host ""
Write-Host "Installed YZ Depth pro2 : $DestAex"
Write-Host "Wrote config            : $ConfigPath"
Write-Host "Worker directory        : $($Config.worker_dir)"
if ($UseManaged) {
    Write-Host ""
    Write-Host "You can now safely delete the downloaded zip and extracted installer folder."
    Write-Host "现在可以安全删除下载的压缩包与解压目录，不会影响插件运行。"
}
Write-Host "Restart BAE (or click 'Search Again' in Preferences > Plug-in & Script Folders)."
Write-Host "Find the effect under: Effect > YZ Tools > YZ Depth pro2"
