# Installs the delta.exe next to this file for the current user, with an entry in the Start menu, an
# icon on the desktop and the command "delta", or removes all of that again:
#
#   powershell -ExecutionPolicy Bypass -File delta-setup.ps1
#   powershell -ExecutionPolicy Bypass -File delta-setup.ps1 -Uninstall
#
# It needs no administrator. windows.ps1 uses the functions of this file too.
# This file has to work in Windows PowerShell 5.1, so keep it to plain ASCII.

param(
    # Where to install Delta.
    [string] $Prefix = '',
    [switch] $Uninstall
)

$ErrorActionPreference = 'Stop'
if (-not $Prefix) {
    $Prefix = Join-Path $env:LOCALAPPDATA 'Programs\Delta'
}
$Prefix = [IO.Path]::GetFullPath($Prefix)
$installed = Join-Path $Prefix 'delta.exe'
# These come with the program: this file, to remove Delta later, and the licenses.
$companions = @('delta-setup.ps1', 'delta-licenses.txt')

# In the Start menu, where the search of Windows finds it, and on the desktop.
function Get-Shortcuts {
    foreach ($place in 'Programs', 'DesktopDirectory') {
        $folder = [Environment]::GetFolderPath($place)
        if ($folder) {
            Join-Path $folder 'Delta.lnk'
        }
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

function Install-Delta([string] $Program) {
    if (-not (Test-Path -LiteralPath $Program)) {
        throw "There is no $Program. Unpack the whole download and try again."
    }
    # Somebody may have unpacked the download right where it belongs.
    if ([IO.Path]::GetFullPath($Program) -ne $installed) {
        Copy-Program $Program $installed
    }
    foreach ($name in $companions) {
        $from = Join-Path $PSScriptRoot $name
        $to = Join-Path $Prefix $name
        if ((Test-Path -LiteralPath $from) -and $from -ne $to) {
            Copy-Item -LiteralPath $from -Destination $to -Force
        }
    }

    $shell = New-Object -ComObject WScript.Shell
    foreach ($path in Get-Shortcuts) {
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $path) | Out-Null
        $shortcut = $shell.CreateShortcut($path)
        $shortcut.TargetPath = $installed
        $shortcut.WorkingDirectory = $HOME
        $shortcut.Description = 'Code editor'
        $shortcut.IconLocation = "$installed,0"
        $shortcut.Save()
    }

    Edit-UserPath {
        param($entries)
        if ($entries -contains $Prefix) { $entries } else { $entries + $Prefix }
    }
    Write-Host "Installed Delta to $Prefix"
    Write-Host 'It is on the desktop and in the Start menu. New terminals also know it as "delta".'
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
    foreach ($path in @($companions | ForEach-Object { Join-Path $Prefix $_ }) + @(Get-Shortcuts)) {
        if (Test-Path -LiteralPath $path) {
            Remove-Item -LiteralPath $path -Force
        }
    }
    # Only if there is nothing else in it.
    if ((Test-Path -LiteralPath $Prefix) -and -not (Get-ChildItem -LiteralPath $Prefix -Force)) {
        Remove-Item -LiteralPath $Prefix
    }
    Edit-UserPath { param($entries) $entries | Where-Object { $_ -ne $Prefix } }
    Write-Host 'Removed Delta. Your settings and extensions are still in these folders:'
    Write-Host "  $(Join-Path $env:APPDATA 'delta')"
    Write-Host "  $(Join-Path $env:LOCALAPPDATA 'delta')"
}

# windows.ps1 loads this file with a dot, only for the functions.
if ($MyInvocation.InvocationName -ne '.') {
    try {
        if ($Uninstall) {
            Uninstall-Delta
        } else {
            Install-Delta (Join-Path $PSScriptRoot 'delta.exe')
        }
    } catch {
        Write-Host "Error: $($_.Exception.Message)" -ForegroundColor Red
        exit 1
    }
}
