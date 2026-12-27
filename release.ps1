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
