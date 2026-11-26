$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
    $triple = 'x86_64-pc-windows-msvc'
    $hostLine = rustc -vV | Select-String "^host: "
    if ("$hostLine" -ne "host: $triple") { throw "Build in a Rust x64 MSVC developer shell" }
    cargo build --release --locked
    if ($LASTEXITCODE) { throw 'Cargo build failed' }
    $metadata = cargo metadata --locked --format-version 1 --filter-platform $triple | ConvertFrom-Json
    if ($LASTEXITCODE) { throw 'Cannot read dependency metadata' }
    $release = Join-Path $metadata.target_directory "release"
    $dist = Join-Path $PSScriptRoot 'dist'
    $stage = Join-Path $dist ([guid]::NewGuid().ToString('N'))
    $bundle = Join-Path $stage 'Portstack'
    New-Item -ItemType Directory -Path $bundle -Force | Out-Null
    Copy-Item "$release/naui-winappsdk/*" $bundle -Recurse
    Copy-Item "$release/PortstackDesktop.exe","$release/portstack.exe","$PSScriptRoot/README.md" $bundle
    Copy-Item "$PSScriptRoot/skills" $bundle -Recurse
    $licenses = Join-Path $bundle 'third-party'
    New-Item -ItemType Directory -Path (Join-Path $licenses 'Adminer') -Force | Out-Null
    Copy-Item "$PSScriptRoot/vendor/adminer/LICENSE*","$PSScriptRoot/vendor/adminer/NOTICE" (Join-Path $licenses 'Adminer')
    foreach ($pkg in $metadata.packages) {
        if (!$pkg.source) { continue }
        $folder = Split-Path $pkg.manifest_path
        $destination = Join-Path $licenses "$($pkg.name)-$($pkg.version)"
        foreach ($file in Get-ChildItem -LiteralPath $folder -File | Where-Object { $_.Name -match '^(LICENSE|LICENCE|COPYING|NOTICE)' }) {
            New-Item -ItemType Directory -Force -Path $destination | Out-Null
            Copy-Item -LiteralPath $file.FullName -Destination $destination
        }
    }
    $archive = Join-Path $dist 'Portstack-windows-x64.zip'
    tar.exe -a -cf $archive -C $stage Portstack
    if ($LASTEXITCODE) { throw 'Archive creation failed' }
    Write-Output $archive
} finally {
    Pop-Location
}
