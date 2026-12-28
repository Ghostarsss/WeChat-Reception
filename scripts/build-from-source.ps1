param([switch]$PrepareOnly)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'msvc-env.ps1')
$project = Split-Path $PSScriptRoot -Parent
$target = Join-Path $project 'target'
$components = Join-Path $target 'components'
$release = Join-Path $target 'release'
$previous = @{}
foreach ($name in @('CARGO_TARGET_DIR','OPENSSL_NO_ASM','OPENSSL_RUST_USE_NASM','LC_ALL','PATH')) {
    $previous[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
}
function Sha([string]$Path) { (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant() }
function Copy-Component([string]$Directory, [string]$Name, [string[]]$Files) {
    foreach ($file in $Files) { Copy-Item -LiteralPath (Join-Path $Directory $file) -Destination (Join-Path $release $file) }
    Copy-Item -LiteralPath (Join-Path $Directory 'build-evidence.json') -Destination (Join-Path $release "$Name-build-evidence.json")
}
function Get-Asset([uri]$Url, [string]$Path, [string]$Hash) {
    if (Test-Path -LiteralPath $Path) {
        if ((Sha $Path) -ne $Hash) { throw "Remove the corrupt cached download: $Path" }
        return
    }
    $pending = "$Path.download"
    & curl.exe -fL --retry 2 --output $pending $Url.AbsoluteUri
    if ($LASTEXITCODE -ne 0 -or (Sha $pending) -ne $Hash) { throw "Cannot verify $Url" }
    Move-Item -LiteralPath $pending -Destination $Path
}
Push-Location $project
try {
    Initialize-MsvcEnvironment
    $perl = Split-Path (Find-WeRCNativePerl) -Parent
    New-Item -ItemType Directory -Force -Path $components,$release | Out-Null
    $scratch = Join-Path $target ('source-build-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $scratch | Out-Null
    $bridge = Join-Path $scratch 'message-bridge'
    $voice = Join-Path $scratch 'voice'
    $emoticon = Join-Path $scratch 'emoticon'
    & (Join-Path $PSScriptRoot 'build-message-bridge.ps1') -OutputDirectory $bridge
    & (Join-Path $PSScriptRoot 'build-voice-codec.ps1') -OutputDirectory $voice
    & (Join-Path $PSScriptRoot 'build-emoticon-codec.ps1') -OutputDirectory $emoticon
    $bridgeDestination = Join-Path $components 'message-bridge'
    New-Item -ItemType Directory -Force -Path $bridgeDestination | Out-Null
    foreach ($file in @('build-evidence.json','werc-message-host.exe','werc-message-bridge.dll')) {
        Copy-Item -LiteralPath (Join-Path $bridge $file) -Destination $bridgeDestination
    }
    Copy-Component $bridge 'message' @('werc-message-host.exe','werc-message-bridge.dll')
    Copy-Component $voice 'voice-codec' @('werc-voice-codec.exe')
    Copy-Component $emoticon 'emoticon-codec' @('werc-emoticon-codec.exe','werc-emoticon-codec-source.zip')

    $sql = Join-Path $components 'sqlcipher'
    $sqlBuild = Join-Path $target 'build/sqlcipher'
    $env:CARGO_TARGET_DIR = $sqlBuild
    $env:OPENSSL_NO_ASM = '1'
    $env:OPENSSL_RUST_USE_NASM = '0'
    $env:LC_ALL = 'C'
    $oldPath = $env:PATH
    $env:PATH = $perl + ';' + $env:PATH
    try {
        & cargo.exe build --locked --release --manifest-path workers/sqlcipher/Cargo.toml
        if ($LASTEXITCODE -ne 0) { throw 'SQLCipher worker build failed' }
        & cargo.exe test --locked --release --manifest-path workers/sqlcipher/Cargo.toml
        if ($LASTEXITCODE -ne 0) { throw 'SQLCipher worker tests failed' }
    } finally { $env:PATH = $oldPath }
    $sqlDestination = Join-Path $sql 'debug'
    New-Item -ItemType Directory -Force -Path $sqlDestination | Out-Null
    $worker = Join-Path $sqlDestination 'werc-sqlcipher-worker.exe'
    Copy-Item -LiteralPath (Join-Path $sqlBuild 'release/werc-sqlcipher-worker.exe') -Destination $worker
    [ordered]@{
        passed=$true; executable_sha256=(Sha $worker)
        source_files=@(Get-ChildItem -LiteralPath 'workers/sqlcipher' -Recurse -File | Where-Object {
            $_.FullName -notmatch '[\\/]target[\\/]' -and $_.Name -match '^(Cargo\.(toml|lock)|.+\.rs)$'
        } | ForEach-Object { @{path=$_.FullName.Substring($project.Length + 1).Replace('\','/');sha256=(Sha $_.FullName)} })
    } | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $sql 'source-evidence.json') -Encoding UTF8
    Restore-WeRCEnvironment $previous
    if ($PrepareOnly) { return }

    # WeChat-Reception slim build: ASR (whisper.cpp + model + Sherpa runtime)
    # is not built or downloaded. Voice messages still download/send via the
    # voice codec; transcription is left to the backend.
    & (Join-Path $PSScriptRoot 'release-v1.ps1')
} finally {
    Restore-WeRCEnvironment $previous
    Pop-Location
}
