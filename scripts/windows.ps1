# Builds and installs Delta on Windows. The Makefile calls this, and it also works without make:
#
#   powershell -ExecutionPolicy Bypass -File scripts\windows.ps1 install
#
# It needs no administrator: everything goes to the folders of the current user.
# This file has to work in Windows PowerShell 5.1, so keep it to plain ASCII.

param(
    [Parameter(Position = 0)]
    [ValidateSet('build', 'run', 'install', 'uninstall', 'clean', 'help')]
    [string] $Task = 'build',
    # Where to install Delta.
    [string] $Prefix = '',
    # For "run": what to open.
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]] $Open = @()
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$built = Join-Path $root 'dist\delta.exe'
if (-not $Prefix) {
    $Prefix = Join-Path $env:LOCALAPPDATA 'Programs\Delta'
}
$Prefix = [IO.Path]::GetFullPath($Prefix)
$installed = Join-Path $Prefix 'delta.exe'

function Get-Shortcut {
    Join-Path ([Environment]::GetFolderPath('Programs')) 'Delta.lnk'
}

function Invoke-Cargo {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        # Right after installing Rust, open terminals do not know it yet.
        $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
        $env:Path = (Join-Path $cargoHome 'bin') + ';' + $env:Path
    }
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        throw ('Rust is not installed. Get it with "winget install Rustlang.Rustup", ' +
            'open a new terminal and try again.')
    }
    # Cargo reports its progress as errors, which must not end this script.
    $ErrorActionPreference = 'Continue'
    & cargo @args
    if ($LASTEXITCODE -ne 0) {
        throw ('"cargo ' + ($args -join ' ') + '" failed. If it could not find link.exe or cl.exe, ' +
            'install the C++ tools of Visual Studio, see "Windows" in README.md.')
    }
}

# Windows does not replace a program that is running, but lets it be renamed.
function Copy-Program([string] $From, [string] $To) {
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $To) | Out-Null
    Remove-OldProgram $To
    if (Test-Path -LiteralPath $To) {
        try {
            Remove-Item -LiteralPath $To -Force
        } catch {
            Move-Item -LiteralPath $To -Destination ($To + '.' + [Guid]::NewGuid().ToString('N') + '.old')
            Write-Host 'Delta is running. Close and reopen it to use the new version.'
        }
    }
    Copy-Item -LiteralPath $From -Destination $To
}

function Remove-OldProgram([string] $Path) {
    $folder = Split-Path -Parent $Path
    if (Test-Path -LiteralPath $folder) {
        # One that is still running stays until the next time.
        Get-ChildItem -LiteralPath $folder -Filter 'delta.exe.*.old' |
            Remove-Item -Force -ErrorAction SilentlyContinue
    }
}

function Build-Delta {
    Push-Location -LiteralPath $root
    try {
        Invoke-Cargo build --release --locked --bin delta
        # The folder can be set with CARGO_TARGET_DIR or in Cargo's own settings.
        $metadata = & cargo metadata --format-version 1 --no-deps --locked | Out-String | ConvertFrom-Json
        $program = Join-Path $metadata.target_directory 'release\delta.exe'
    } finally {
        Pop-Location
    }
    Copy-Program $program $built
    $size = [Math]::Round((Get-Item -LiteralPath $built).Length / 1MB)
    Write-Host "Built dist\delta.exe ($size MB)"
}

# Changes the PATH of the user. [Environment]::SetEnvironmentVariable alone would replace entries such
# as %USERPROFILE%\bin by what they mean at the moment.
function Edit-UserPath([scriptblock] $Change) {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
    try {
        $keep = [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames
        $before = [string] $key.GetValue('Path', '', $keep)
        $entries = @($before -split ';' | Where-Object { $_ })
        $after = @(& $Change $entries) -join ';'
        if ($after -eq $before) {
            return
        }
        $key.SetValue('Path', $after, [Microsoft.Win32.RegistryValueKind]::ExpandString)
    } finally {
        $key.Close()
    }
    # Tells running programs that the environment has changed.
    [Environment]::SetEnvironmentVariable('DeltaInstaller', $null, 'User')
}

function Install-Delta {
    Build-Delta
    Copy-Program $built $installed

    $shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut((Get-Shortcut))
    $shortcut.TargetPath = $installed
    $shortcut.WorkingDirectory = $HOME
    $shortcut.Description = 'Code editor'
    $shortcut.Save()

    Edit-UserPath {
        param($entries)
        if ($entries -contains $Prefix) { $entries } else { $entries + $Prefix }
    }
    Write-Host "Installed Delta to $Prefix"
    Write-Host 'It is in the Start menu. New terminals also know it as "delta".'
}

function Uninstall-Delta {
    if (Test-Path -LiteralPath $installed) {
        try {
            Remove-Item -LiteralPath $installed -Force
        } catch {
            throw 'Delta is still running. Close it and try again.'
        }
    }
    Remove-OldProgram $installed
    # Only if there is nothing else in it.
    if ((Test-Path -LiteralPath $Prefix) -and -not (Get-ChildItem -LiteralPath $Prefix -Force)) {
        Remove-Item -LiteralPath $Prefix
    }
    $shortcut = Get-Shortcut
    if (Test-Path -LiteralPath $shortcut) {
        Remove-Item -LiteralPath $shortcut
    }
    Edit-UserPath { param($entries) $entries | Where-Object { $_ -ne $Prefix } }
    Write-Host 'Removed Delta. Your settings and extensions are still in these folders:'
    Write-Host "  $(Join-Path $env:APPDATA 'delta')"
    Write-Host "  $(Join-Path $env:LOCALAPPDATA 'delta')"
}

try {
    switch ($Task) {
        'build' { Build-Delta }
        'run' {
            Build-Delta
            & $built @Open
        }
        'install' { Install-Delta }
        'help' {
            Select-String -LiteralPath (Join-Path $root 'Makefile') -Pattern '^([a-z]+):.*## (.*)' |
                ForEach-Object {
                    $parts = $_.Matches[0].Groups
                    '  ' + $parts[1].Value.PadRight(12) + $parts[2].Value
                }
        }
        'uninstall' { Uninstall-Delta }
        'clean' {
            Push-Location -LiteralPath $root
            try { Invoke-Cargo clean } finally { Pop-Location }
            $dist = Join-Path $root 'dist'
            if (Test-Path -LiteralPath $dist) {
                Remove-Item -LiteralPath $dist -Recurse -Force
            }
        }
    }
} catch {
    Write-Host "Error: $($_.Exception.Message)" -ForegroundColor Red
    exit 1
}
