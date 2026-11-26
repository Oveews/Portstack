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
    Copy-Item "$release/PortstackDesktop.exe","$release/portstack.exe","$PSScriptRoot/README.md","$PSScriptRoot/LICENSE" $bundle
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
    if ($env:PORTSTACK_SIGN_RELEASE -eq '1') {
        $identity = [Security.Cryptography.X509Certificates.X509Certificate2]::new((Join-Path $PSScriptRoot 'assets/release-signer.cer'))
        foreach ($name in 'portstack.exe','PortstackDesktop.exe') {
            $file = Join-Path $bundle $name
            & signtool.exe sign /sha1 $identity.Thumbprint /fd SHA256 $file
            if ($LASTEXITCODE) {throw "Authenticode signing failed for $name"}
            $actual = [Security.Cryptography.X509Certificates.X509Certificate2]::new([Security.Cryptography.X509Certificates.X509Certificate]::CreateFromSignedFile($file))
            if ($actual.Thumbprint -ne $identity.Thumbprint) {throw 'Unexpected Authenticode signer'}
        }
    }
    $files = @(Get-ChildItem -LiteralPath $bundle -File -Recurse | ForEach-Object {
        [ordered]@{path=$_.FullName.Substring($bundle.Length+1).Replace([char]92,[char]47);sha256=(Get-FileHash -LiteralPath $_.FullName).Hash.ToLowerInvariant()}
    })
    [IO.File]::WriteAllText((Join-Path $bundle 'portstack-files.json'),($files | ConvertTo-Json -Compress))
    $archive = Join-Path $dist 'Portstack-windows-x64.zip'
    tar.exe -a -cf $archive -C $stage Portstack
    if ($LASTEXITCODE) { throw 'Archive creation failed' }
    if ($env:PORTSTACK_SIGN_RELEASE -eq '1') {
        $v = ($metadata.packages | Where-Object { $_.name -eq 'portstack' }).version
        $signed = Join-Path $dist 'release.json'
        [IO.File]::WriteAllText($signed,([ordered]@{version=$v;sha256=(Get-FileHash $archive).Hash.ToLowerInvariant()}|ConvertTo-Json -Compress))
        Add-Type -AssemblyName System.Security
        $content=[Security.Cryptography.Pkcs.ContentInfo]::new([IO.File]::ReadAllBytes($signed))
        $cms=[Security.Cryptography.Pkcs.SignedCms]::new($content,$true)
        $cert=Get-Item ('Cert:/CurrentUser/My/'+$identity.Thumbprint)
        $signer=[Security.Cryptography.Pkcs.CmsSigner]::new($cert)
        $signer.IncludeOption=[Security.Cryptography.X509Certificates.X509IncludeOption]::EndCertOnly
        $cms.ComputeSignature($signer)
        [IO.File]::WriteAllBytes((Join-Path $dist 'release.p7s'),$cms.Encode())
    }
    Write-Output $archive
} finally {
    Pop-Location
}
