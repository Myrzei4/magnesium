$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
$cargo = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$env:USERPROFILE\.cargo" }
$flags = '-Ctarget-feature=+crt-static', "--remap-path-prefix=$cargo=cargo", "--remap-path-prefix=$env:USERPROFILE=home", "--remap-path-prefix=$PSScriptRoot=viewer", '-Clink-arg=/PDBALTPATH:%_PDB%'
$env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1f
$env:CARGO_TARGET_DIR = "$PSScriptRoot\target\share"
cargo build --release --locked --offline
if ($LASTEXITCODE) { exit $LASTEXITCODE }
$exe = "$env:CARGO_TARGET_DIR\release\magnesium.exe"
$text = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($exe))
foreach ($word in $env:USERNAME, $PSScriptRoot, 'vcruntime140') {
    foreach ($form in $word, ($word.ToCharArray() -join "`0")) {
        if ($text.IndexOf($form, [StringComparison]::OrdinalIgnoreCase) -ge 0) { throw "$word is inside magnesium.exe" }
    }
}
$exe

$private = "$PSScriptRoot\..\magnesium-signing-key\private.key"
if (-not (Test-Path $private)) { throw "No signing key: $private" }
$version = [regex]::Match([IO.File]::ReadAllText("$PSScriptRoot\Cargo.toml"), '(?m)^version = "(.+?)"').Groups[1].Value
$public = [regex]::Match([IO.File]::ReadAllText("$PSScriptRoot\src\update.rs"), 'const KEY: &str = "(\w+)"').Groups[1].Value
$key = [Security.Cryptography.CngKey]::Import([Convert]::FromBase64String([IO.File]::ReadAllText($private)), [Security.Cryptography.CngKeyBlobFormat]::EccPrivateBlob)
$blob = $key.Export([Security.Cryptography.CngKeyBlobFormat]::EccPublicBlob)
if ([BitConverter]::ToString($blob[8..71]).Replace('-', '') -ne $public) { throw 'The signing key does not match the one in update.rs' }
$hash = (Get-FileHash $exe).Hash.ToLower()
$sign = (New-Object Security.Cryptography.ECDsaCng $key).SignData([Text.Encoding]::ASCII.GetBytes("Magnesium $version $hash"))
$out = "$PSScriptRoot\..\Magnesium-release\v$version"
New-Item -ItemType Directory -Force $out | Out-Null
Copy-Item $exe $out
[IO.File]::WriteAllText("$out\latest.txt", "$version`n$hash`n$([BitConverter]::ToString($sign).Replace('-', '').ToLower())`n")
(Resolve-Path $out).Path
