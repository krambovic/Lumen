[CmdletBinding()]
param(
    # 2.7.4 keeps the fingerprint's X25519MLKEM768 key share in the REALITY
    # ClientHello; older tags strip it and fail against Xray-core 26.9.8+.
    [string]$Ref = "v1.14.6-extended-2.7.4",
    [string]$Repository = "https://github.com/shtorm-7/sing-box-extended.git",
    [string]$LumenRevision = "2",
    [string]$GoExecutable = "go",
    [string]$WorkDirectory = ""
)

$ErrorActionPreference = "Stop"
$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$patchPaths = @(
    (Join-Path $repoRoot "android\patches\sing-box-extended-direct-masque.patch"),
    (Join-Path $repoRoot "android\patches\sing-box-extended-openvpn-readiness.patch")
)
foreach ($patchPath in $patchPaths) {
    if (-not (Test-Path -LiteralPath $patchPath -PathType Leaf)) {
        throw "sing-box Android compatibility patch is missing: $patchPath"
    }
}

$ownsWorkDirectory = [string]::IsNullOrWhiteSpace($WorkDirectory)
if ($ownsWorkDirectory) {
    $WorkDirectory = Join-Path ([IO.Path]::GetTempPath()) ("lumen-sing-box-android-" + [guid]::NewGuid().ToString("N"))
}
$workRoot = [IO.Path]::GetFullPath($WorkDirectory)
$source = Join-Path $workRoot "source"

try {
    New-Item -ItemType Directory -Path $workRoot -Force | Out-Null
    & git clone --filter=blob:none --depth 1 --branch $Ref $Repository $source
    if ($LASTEXITCODE -ne 0) { throw "failed to clone sing-box-extended ref $Ref" }

    foreach ($patchPath in $patchPaths) {
        & git -C $source apply --unidiff-zero --check $patchPath
        if ($LASTEXITCODE -ne 0) { throw "a Lumen Android patch is incompatible with ${Ref}: $patchPath" }
        & git -C $source apply --unidiff-zero $patchPath
        if ($LASTEXITCODE -ne 0) { throw "failed to apply Lumen Android patch: $patchPath" }
    }

    # Keep the network feature set of the extended Android CLI artifacts already
    # shipped by Lumen. The embedded admin web UI is intentionally omitted: the
    # app never exposes it, and its generated dist directory is not part of the
    # tagged source tree.
    $tags = @(
        "with_gvisor", "with_quic", "with_dhcp", "with_wireguard", "with_utls",
        "with_acme", "with_clash_api", "with_tailscale", "with_masque", "with_openvpn",
        "with_mtproxy", "with_trusttunnel", "with_call", "with_sudoku",
        "with_manager", "with_profiler", "badlinkname", "tfogo_checklinkname0"
    ) -join ","
    $sharedLdflags = (Get-Content -LiteralPath (Join-Path $source "release\LDFLAGS") -Raw).Trim()
    $upstreamVersion = $Ref.TrimStart([char]'v')
    $version = "$upstreamVersion-lumen.$LumenRevision"
    $ldflags = "-X github.com/sagernet/sing-box/constant.Version=$version $sharedLdflags -s -w -buildid="

    $sdkPath = $env:ANDROID_HOME
    if ([string]::IsNullOrWhiteSpace($sdkPath)) {
        $localProperties = Join-Path $repoRoot "android\local.properties"
        $sdkLine = Get-Content -LiteralPath $localProperties | Where-Object { $_ -like "sdk.dir=*" } | Select-Object -First 1
        if ($sdkLine) { $sdkPath = $sdkLine.Substring("sdk.dir=".Length).Replace('/', '\') }
    }
    if (-not (Test-Path -LiteralPath $sdkPath -PathType Container)) { throw "Android SDK not found" }
    $ndkRoot = Join-Path $sdkPath "ndk\28.0.13004108"
    if (-not (Test-Path -LiteralPath $ndkRoot -PathType Container)) { throw "Android NDK r28 (28.0.13004108) not found" }

    $toolchain = Join-Path $ndkRoot "toolchains\llvm\prebuilt\windows-x86_64\bin"
    $targets = @(
        @{ Abi = "arm64-v8a"; GoArch = "arm64"; Cc = "aarch64-linux-android23-clang.cmd"; Cxx = "aarch64-linux-android23-clang++.cmd"; GoArm = "" },
        @{ Abi = "armeabi-v7a"; GoArch = "arm"; Cc = "armv7a-linux-androideabi23-clang.cmd"; Cxx = "armv7a-linux-androideabi23-clang++.cmd"; GoArm = "7" },
        @{ Abi = "x86_64"; GoArch = "amd64"; Cc = "x86_64-linux-android23-clang.cmd"; Cxx = "x86_64-linux-android23-clang++.cmd"; GoArm = "" }
    )

    Push-Location $source
    try {
        foreach ($target in $targets) {
            $output = Join-Path $repoRoot "android\app\src\main\jniLibs\$($target.Abi)\libsingbox.so"
            $env:CGO_ENABLED = "1"
            # Matches the extended project's release binaries and keeps the
            # embedded executable compact enough for per-ABI APK packaging.
            $env:GOEXPERIMENT = "nodwarf5"
            $env:GOOS = "android"
            $env:GOARCH = $target.GoArch
            $env:GOARM = $target.GoArm
            $env:CC = Join-Path $toolchain $target.Cc
            $env:CXX = Join-Path $toolchain $target.Cxx
            & $GoExecutable build -trimpath -o $output -tags $tags -ldflags $ldflags ./cmd/sing-box
            if ($LASTEXITCODE -ne 0) { throw "failed to build sing-box-extended for $($target.Abi)" }
        }
    }
    finally {
        Pop-Location
    }
}
finally {
    if ($ownsWorkDirectory -and (Test-Path -LiteralPath $workRoot)) {
        $tempRoot = [IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd('\') + '\'
        if ($workRoot.StartsWith($tempRoot, [StringComparison]::OrdinalIgnoreCase)) {
            Remove-Item -LiteralPath $workRoot -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}
