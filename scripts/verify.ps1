# Requires PowerShell 7, Rust, a C99 compiler (clang), and the .NET 8 SDK or newer.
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
    $ccArgs = @('-std=c99','-Wall','-Wextra','-Werror','-shared')
    if (-not $IsWindows) { $ccArgs += '-fPIC' }
    clang @ccArgs examples/echo.c -o $old
    clang @ccArgs -DCORDIS_SAMPLE_V2 examples/echo.c -o $new
    cargo run --locked -p rh-cordis --example minimal
    cargo run --locked -p rh-cordis-native --example run -- $old
    dotnet build bindings/dotnet/ExamplePlugin -c Release
    $managed = (Resolve-Path bindings/dotnet/ExamplePlugin/bin/Release/net8.0/ExamplePlugin.dll).Path
    dotnet run --project bindings/dotnet/Smoke -c Release -- $old $managed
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
