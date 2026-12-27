# Builds the macwin.exe that is published, in target\publish\release.
#
# It is the same program with two differences. The C runtime goes inside, so that it opens on
# a Windows with nothing installed, and the paths of this computer stay out of it.
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$old = $env:CARGO_ENCODED_RUSTFLAGS
$env:CARGO_ENCODED_RUSTFLAGS = @(
    '-Ctarget-feature=+crt-static'
    "--remap-path-prefix=$(Join-Path $cargoHome 'registry\src')=crates"
    "--remap-path-prefix=$PSScriptRoot=macwin"
) -join [char]0x1f
cargo build --release --locked --manifest-path (Join-Path $PSScriptRoot 'Cargo.toml') --target-dir (Join-Path $PSScriptRoot 'target\publish')
$code = $LASTEXITCODE
$env:CARGO_ENCODED_RUSTFLAGS = $old
if ($code -ne 0) { throw 'The build failed.' }

$exe = Join-Path $PSScriptRoot 'target\publish\release\macwin.exe'
$text = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($exe))
if ($text.IndexOf($env:USERPROFILE, [StringComparison]::OrdinalIgnoreCase) -ge 0) { throw 'It has paths of this computer inside.' }
if ($text -match '(?i)vcruntime\d+\.dll') { throw 'It needs the C runtime of Visual Studio.' }
"$exe"
"$((Get-Item $exe).Length) bytes, SHA-256 $((Get-FileHash $exe).Hash.ToLower())"
