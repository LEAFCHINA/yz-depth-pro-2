[CmdletBinding()]
param(
    [string]$Version = "0.1.1",
    [string]$OutputDir = ""
)

$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($OutputDir)) {
    $OutputDir = Join-Path $RepoRoot "dist"
}

$DllPath = Join-Path $RepoRoot "plugin\target\release\depth_pro_2.dll"
$AexPath = Join-Path $RepoRoot "plugin\target\release\DepthPro2.aex"

# Always rebuild release binary with path remapping and stripped debug info so no
# local usernames or .pdb paths leak into the distributed .aex binary.
$CargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
$RustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE ".rustup" }
$RemapFlags = @(
    "--remap-path-prefix=$CargoHome=/cargo",
    "--remap-path-prefix=$RustupHome=/rustup",
    "--remap-path-prefix=$env:USERPROFILE=/user",
    "--remap-path-prefix=$RepoRoot=/src",
    "-C", "link-arg=/DEBUG:NONE"
)
$PrevEncodedRustFlags = $env:CARGO_ENCODED_RUSTFLAGS
$PrevRustFlags = $env:RUSTFLAGS
$PrevToolchain = $env:RUSTUP_TOOLCHAIN
try {
    # CARGO_ENCODED_RUSTFLAGS splits on 0x1f so paths containing spaces (e.g. "My Projects") work intact.
    $env:RUSTFLAGS = $null
    $env:CARGO_ENCODED_RUSTFLAGS = ($RemapFlags -join ([char]0x1f))
    if (-not $env:RUSTUP_TOOLCHAIN) { $env:RUSTUP_TOOLCHAIN = "1.100" }
    cargo build --manifest-path (Join-Path $RepoRoot "plugin\Cargo.toml") --release
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release failed with exit code $LASTEXITCODE"
    }
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $PrevEncodedRustFlags
    $env:RUSTFLAGS = $PrevRustFlags
    $env:RUSTUP_TOOLCHAIN = $PrevToolchain
}
Copy-Item -Path $DllPath -Destination $AexPath -Force

# Sanity scan: ensure PiPL is embedded and no local username or .pdb path leaked.
$Bytes = [System.IO.File]::ReadAllBytes($AexPath)
$Ascii = [System.Text.Encoding]::ASCII.GetString($Bytes)
if (-not $Ascii.Contains("YZ_DepthPro2") -or -not $Ascii.Contains("MIB8") -or -not $Ascii.Contains("EffectMain")) {
    throw "Refusing to package: Windows PiPL resource or EffectMain export missing inside $AexPath"
}
if ($env:USERNAME -and $Ascii.IndexOf($env:USERNAME, [System.StringComparison]::OrdinalIgnoreCase) -ge 0) {
    throw "Refusing to package: local username leaked inside $AexPath"
}
if ($Ascii.IndexOf("depth_pro_2.pdb", [System.StringComparison]::OrdinalIgnoreCase) -ge 0) {
    throw "Refusing to package: .pdb path leaked inside $AexPath"
}

$PkgName = "YZ-Depth-Pro2-v$Version-windows-x64"
$Stage = Join-Path $OutputDir $PkgName
$ZipPath = Join-Path $OutputDir "$PkgName.zip"

if (Test-Path $Stage) {
    Remove-Item -Recurse -Force $Stage
}
if (Test-Path $ZipPath) {
    Remove-Item -Force $ZipPath
}
New-Item -ItemType Directory -Force -Path $Stage | Out-Null

Copy-Item -Path $AexPath -Destination (Join-Path $Stage "DepthPro2.aex") -Force
foreach ($doc in @("README.md", "LICENSE", "THIRD_PARTY_NOTICES.md", "protocol.md")) {
    $src = Join-Path $RepoRoot $doc
    if (Test-Path $src) {
        Copy-Item -Path $src -Destination (Join-Path $Stage $doc) -Force
    }
}

$ScriptsDst = Join-Path $Stage "scripts"
New-Item -ItemType Directory -Force -Path $ScriptsDst | Out-Null
Copy-Item -Path (Join-Path $RepoRoot "scripts\install.ps1") -Destination (Join-Path $ScriptsDst "install.ps1") -Force

# Copy worker source without venv, caches, logs, daemon state, or model weights.
$WorkerSrc = Join-Path $RepoRoot "worker"
if (Test-Path $WorkerSrc) {
    $WorkerDst = Join-Path $Stage "worker"
    New-Item -ItemType Directory -Force -Path $WorkerDst | Out-Null
    Get-ChildItem -Path $WorkerSrc -Recurse -File | ForEach-Object {
        $rel = $_.FullName.Substring($WorkerSrc.Length).TrimStart('\', '/')
        if ($rel -match '(^|[\\/])(\.venv|__pycache__|\.pytest_cache|models|dist|build)([\\/]|$)') {
            return
        }
        if ($_.Extension -in @(".pt", ".pth", ".safetensors", ".onnx", ".engine", ".pyc", ".log")) {
            return
        }
        $dstFile = Join-Path $WorkerDst $rel
        $dstDir = Split-Path -Parent $dstFile
        if (-not (Test-Path $dstDir)) {
            New-Item -ItemType Directory -Force -Path $dstDir | Out-Null
        }
        Copy-Item -Path $_.FullName -Destination $dstFile -Force
    }
}

Compress-Archive -Path $Stage -DestinationPath $ZipPath -Force
$Hash = (Get-FileHash -Path $ZipPath -Algorithm SHA256).Hash.ToLowerInvariant()
Write-Host "Packaged release : $ZipPath"
Write-Host "SHA256           : $Hash"
Write-Host "Stage kept at    : $Stage"
