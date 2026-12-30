# Builds macwin, installs it in %LOCALAPPDATA%\Programs\macwin and sets it to
# start with Windows. Run it again to update.
#
#   .\install.ps1              installs or updates
#   .\install.ps1 -Uninstall   removes it (and gives the taskbar back)
param([switch]$Uninstall)
# Without 'Stop', because cargo writes its progress to stderr and PowerShell 5.1
# would take it for an error. Failures are looked for in $LASTEXITCODE.

$repo = $PSScriptRoot
$dest = Join-Path $env:LOCALAPPDATA 'Programs\macwin'
$exe = Join-Path $dest 'macwin.exe'
$built = Join-Path $repo 'target\release\macwin.exe'
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'

if (-not $Uninstall -and -not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'Rust is needed to build macwin. It is at https://rustup.rs'
}

# Close the running one cleanly (whichever copy it is), so that it gives the
# taskbar back and lets go of the .exe that is about to be replaced.
foreach ($candidate in @($exe, $built)) {
    if (Test-Path $candidate) { & $candidate --quit; break }
}
for ($i = 0; $i -lt 20 -and (Get-Process macwin -ErrorAction SilentlyContinue); $i++) {
    Start-Sleep -Milliseconds 250
}

if ($Uninstall) {
    Remove-ItemProperty $runKey -Name macwin -ErrorAction SilentlyContinue
    Remove-Item $dest -Recurse -Force -ErrorAction SilentlyContinue
    'macwin is uninstalled. Its settings stay in %APPDATA%\macwin and HKCU\Software\macwin.'
    return
}

cargo build --release --manifest-path (Join-Path $repo 'Cargo.toml')
if ($LASTEXITCODE -ne 0) { throw 'The build failed.' }

New-Item -ItemType Directory -Force $dest | Out-Null
Copy-Item $built $exe -Force -ErrorAction Stop
Set-ItemProperty $runKey -Name macwin -Value "`"$exe`""
# Through Explorer, so that macwin does not hang from this console. An agent or an editor
# that runs the script may kill everything it started when its session ends.
explorer.exe $exe
"macwin is installed in $exe and starts with Windows."
