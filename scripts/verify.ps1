# Requires PowerShell 7, Rust, a C11 compiler (clang), and the .NET 10 runtime, and an SDK that can target net10.0.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Push-Location (Split-Path $PSScriptRoot)
try {
    cargo fmt --all -- --check
    cargo test --workspace --all-features --locked
    cargo build --locked -p rh-cordis-bridge -p rh-cordis-packages
    $run = Join-Path (Resolve-Path target).Path ("integration-" + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $run | Out-Null
    $debug = (Resolve-Path target/debug).Path
    if ($IsWindows) {
        $ext = '.dll'
        $env:PATH = $debug + [IO.Path]::PathSeparator + $env:PATH
    } elseif ($IsMacOS) {
        $ext = '.dylib'
        $env:DYLD_LIBRARY_PATH = $debug + [IO.Path]::PathSeparator + $env:DYLD_LIBRARY_PATH
    } else {
        $ext = '.so'
        $env:LD_LIBRARY_PATH = $debug + [IO.Path]::PathSeparator + $env:LD_LIBRARY_PATH
    }
    $old = Join-Path $run ("echo-v1" + $ext)
    $new = Join-Path $run ("echo-v2" + $ext)
    $ccArgs = @('-std=c11','-Wall','-Wextra','-Werror','-shared')
    if (-not $IsWindows) { $ccArgs += '-fPIC' }
    clang @ccArgs examples/echo.c -o $old
    clang @ccArgs -DCORDIS_SAMPLE_V2 examples/echo.c -o $new
    $cHost = Join-Path $run 'cordis-host-smoke'
    if ($IsWindows) {
        $cHost += '.exe'
        $bridge = Join-Path $debug 'cordis_bridge.dll.lib'
    } else { $bridge = Join-Path $debug ("libcordis_bridge" + $ext) }
    clang -std=c11 -Wall -Wextra -Werror -Iabi/include -Ibridge/include bridge/tests/host.c $bridge -o $cHost
    & $cHost $old $new
    cargo run --locked -p rh-cordis --example minimal
    cargo run --locked -p rh-cordis-native --example run -- $old
    dotnet build bindings/dotnet/ExamplePlugin -c Release
    $managed = (Resolve-Path bindings/dotnet/ExamplePlugin/bin/Release/net10.0/ExamplePlugin.dll).Path
    dotnet run --project bindings/dotnet/Smoke -c Release -- $old $managed
    dotnet pack bindings/dotnet/Rh.Cordis -c Release --no-build --output $run
    $sdkPackage = [IO.Compression.ZipFile]::OpenRead((Join-Path $run 'Rh.Cordis.0.1.2.nupkg'))
    try {
        if (-not $sdkPackage.GetEntry('lib/net10.0/Rh.Cordis.dll')) {
            throw 'Rh.Cordis 0.1.2 SDK package is missing the .NET 10 assembly'
        }
    } finally { $sdkPackage.Dispose() }
    $secret = Join-Path $run 'test-only.key'
    $public = Join-Path $run 'test-only.pub'
    $release = Join-Path $run 'echo-v2-release'
    $store = Join-Path $run 'installed'
    $platform = [System.Runtime.InteropServices.RuntimeInformation]::RuntimeIdentifier
    $pack = Join-Path $debug 'cordis-pack'
    if ($IsWindows) { $pack += '.exe' }
    & $pack keygen $secret $public
    & $pack build demo.echo $platform 2.0.0 $new $release $secret $old
    cargo run --locked -p rh-cordis-hot --features packages --example signed_swap -- $old $release $public $store $platform
    $manifest = Get-Content -Raw (Join-Path $release 'release.json') | ConvertFrom-Json
    $delta = ($manifest.deltas.PSObject.Properties | Select-Object -First 1).Value
    Write-Host ("Native plugin release: {0} delta bytes / {1} full bytes." -f $delta.size,$manifest.full.size)
} finally { Pop-Location }
