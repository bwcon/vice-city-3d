# Builds the add-on without the paths of this computer in it, and makes dist\ViceCity3D-<version>.zip.
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
$playing = Get-Process larp, larp-znver5, vodka, vodka-continued, vodka-native, hustler, tequila, suspect-native -ErrorAction SilentlyContinue
if ($playing) { throw "The game runs: $($playing.Name -join ', ')" }

$version = [regex]::Match((Get-Content Cargo.toml -Raw), '(?m)^version = "(.+)"').Groups[1].Value
$cargo = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$HOME\.cargo" }
# (This takes the place of the flags in .cargo\config.toml, so the first one is here too.)
$env:CARGO_ENCODED_RUSTFLAGS = '-Ctarget-feature=+crt-static', "--remap-path-prefix=$cargo=cargo", "--remap-path-prefix=$PSScriptRoot=addon" -join [char]0x1f
cargo build --release --offline --target-dir target\dist
if ($LASTEXITCODE) { throw 'cargo build failed' }

$dll = "$PSScriptRoot\target\dist\release\vice_city_3d.dll"
$text = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($dll))
foreach ($private in $HOME, $PSScriptRoot) {
    foreach ($form in $private, ($private -replace '\\', '/'), ($private -replace '\\', '\\'), ($private.ToCharArray() -join "`0")) {
        if ($text.IndexOf($form, [StringComparison]::OrdinalIgnoreCase) -ge 0) { throw "The add-on holds a private path" }
    }
}

$to = "$PSScriptRoot\dist\ViceCity3D-$version"
if (Test-Path $to) { Remove-Item $to -Recurse -Force }
New-Item -ItemType Directory -Force "$to\ViceCity3D\licenses", "$to\ViceCity3D\docs" | Out-Null
Copy-Item $dll $to
Copy-Item README.md, LICENSE, THIRD_PARTY.md "$to\ViceCity3D"
Copy-Item docs\*.jpg "$to\ViceCity3D\docs"
Copy-Item licenses\*, look\assets\OFL.txt "$to\ViceCity3D\licenses"
Compress-Archive "$to\*" "$to.zip" -Force
Get-FileHash $dll, "$to.zip" | Select-Object Hash, Path | Format-List
