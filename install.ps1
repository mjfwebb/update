# Builds update.exe and copies it into ~\bin (or -Bin), which it adds to your PATH when it is
# missing. A change to the Rust code needs this script again. -Completion also adds Tab
# completion of provider names to your PowerShell profile and ~/.bashrc.
param([string]$Bin = (Join-Path $HOME 'bin'), [switch]$Completion)
$ErrorActionPreference = 'Stop'
# Against PowerShell's own folder, which .NET's GetFullPath doesn't follow.
$Bin = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Bin)
$exe = Join-Path $Bin 'update.exe'
# The profile line quotes the path in single quotes, which PowerShell also ends on U+2018 to
# U+201B, so such a path could break out of it and run as profile code.
if ($Completion -and $exe -match '[\u2018-\u201B]') { throw "-Completion can't quote a path with a curly single quote: $exe" }

# From the repo's folder, so rustup reads rust-toolchain.toml; the build goes where cargo says,
# which CARGO_TARGET_DIR or a cargo config can move.
Push-Location $PSScriptRoot
try {
    cargo build --release --locked
    if ($LASTEXITCODE) { throw 'cargo build failed' }
    $target = (cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory
    if ($LASTEXITCODE -or -not $target) { throw 'cargo metadata failed' }
} finally {
    Pop-Location
}

New-Item -ItemType Directory -Force $Bin | Out-Null
# A running update.exe can't be overwritten, but it can be renamed; the old copy goes next time.
$old = "$exe.old"
Remove-Item $old -ErrorAction SilentlyContinue
if (Test-Path $old) { Write-Warning "$old is still in use; it goes at the next install." }
if (Test-Path $exe) { Move-Item $exe $old -Force -ErrorAction SilentlyContinue }
Copy-Item (Join-Path $target 'release\update.exe') $exe
Remove-Item $old -ErrorAction SilentlyContinue

# Git Bash puts ~\bin on its own PATH, so check the PATH that PowerShell and cmd start with. The
# user PATH is read and written as stored, so %VARIABLE% entries stay as they are.
$envKey = Get-Item HKCU:\Environment
$userPath = [string]$envKey.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
$expanded = [Environment]::ExpandEnvironmentVariables($userPath) + ';' + [Environment]::GetEnvironmentVariable('Path', 'Machine')
if (($expanded -split ';' | ForEach-Object { $_.TrimEnd('\') }) -notcontains $Bin.TrimEnd('\')) {
    $new = if ($userPath) { $userPath.TrimEnd(';') + ";$Bin" } else { $Bin }
    Set-ItemProperty HKCU:\Environment -Name Path -Value $new -Type ExpandString
    Write-Host "Added $Bin to your PATH (open a new shell)"
}

# Tab completion of provider names: one line in each shell's profile, added once, in UTF-8
# (Add-Content in PowerShell 5.1 would write the ANSI code page). A PowerShell profile gets a
# byte order mark when new, which 5.1 needs to read it as UTF-8; bash reads none.
function Add-ProfileLine([string]$Path, [string]$Line, [bool]$Bom) {
    if ((Test-Path $Path) -and (Select-String -LiteralPath $Path -SimpleMatch $Line -Quiet)) { return }
    New-Item -ItemType Directory -Force (Split-Path $Path) | Out-Null
    [IO.File]::AppendAllText($Path, "`n# update: Tab completes provider names`n$Line`n", [Text.UTF8Encoding]::new($Bom))
    Write-Host "Tab completion added to $Path (open a new shell)"
}
if ($Completion) {
    # The full path, so the lines never run another update.exe that is earlier on PATH.
    $q = $exe.Replace("'", "''")
    Add-ProfileLine $PROFILE.CurrentUserAllHosts "if (Test-Path -LiteralPath '$q') { & '$q' --completions powershell | Out-String | Invoke-Expression }" $true
    $b = '/' + $exe.Substring(0, 1).ToLower() + $exe.Substring(2).Replace('\', '/').Replace("'", "'\''")
    Add-ProfileLine (Join-Path $HOME '.bashrc') "[ -x '$b' ] && eval `"`$('$b' --completions bash)`"" $false
}
Write-Host "update -> $exe"
