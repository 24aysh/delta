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
# Brings the functions that install and remove Delta. The download for Windows has the same file.
. (Join-Path $PSScriptRoot 'delta-setup.ps1') -Prefix $Prefix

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

try {
    switch ($Task) {
        'build' { Build-Delta }
        'run' {
            Build-Delta
            & $built @Open
        }
        'install' {
            Build-Delta
            Install-Delta $built
        }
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
