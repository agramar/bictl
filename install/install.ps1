# Installs or updates bictl on Windows:
#
#   irm https://raw.githubusercontent.com/agramar/bictl/main/install/install.ps1 | iex
#
# $env:BICTL_VERSION       a version such as v0.1.0 instead of the latest one
# $env:BICTL_INSTALL_DIR   the directory of the program instead of %LOCALAPPDATA%\Programs\bictl
# $env:BICTL_DOWNLOAD_URL  a mirror that has the archives and SHA256SUMS
# $env:BICTL_NO_PATH       set to 1 to leave the PATH of the user alone

# The block keeps the settings and variables of this script out of the session that runs it.
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    # Windows PowerShell may not offer TLS 1.2 by itself.
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    if (-not [Environment]::Is64BitOperatingSystem) { throw 'bictl needs a 64-bit version of Windows.' }

    $releases = 'https://github.com/agramar/bictl/releases'
    $url = if ($env:BICTL_DOWNLOAD_URL) { $env:BICTL_DOWNLOAD_URL.TrimEnd('/') }
    elseif ($env:BICTL_VERSION) { "$releases/download/v" + ($env:BICTL_VERSION -replace '^v', '') }
    else { "$releases/latest/download" }
    $dir = if ($env:BICTL_INSTALL_DIR) { $env:BICTL_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\bictl' }
    # Windows on Arm runs x64 programs too.
    $name = 'bictl-windows-x64'

    $tmp = Join-Path ([IO.Path]::GetTempPath()) ('bictl-' + [Guid]::NewGuid())
    New-Item -ItemType Directory -Path $tmp | Out-Null
    try {
        $zip = Join-Path $tmp "$name.zip"
        $sums = Join-Path $tmp 'SHA256SUMS'
        Write-Host "Downloading $url/$name.zip"
        Invoke-WebRequest "$url/$name.zip" -OutFile $zip -UseBasicParsing
        Invoke-WebRequest "$url/SHA256SUMS" -OutFile $sums -UseBasicParsing
        $line = Get-Content $sums | Where-Object { ($_ -split '\s+\*?')[1] -eq "$name.zip" } | Select-Object -First 1
        if (-not $line) { throw "SHA256SUMS does not list $name.zip" }
        # .NET instead of Get-FileHash and Expand-Archive, which are missing when PowerShell 7 starts Windows PowerShell.
        $sha = [Security.Cryptography.SHA256]::Create()
        try { $hash = [BitConverter]::ToString($sha.ComputeHash([IO.File]::ReadAllBytes($zip))) -replace '-', '' }
        finally { $sha.Dispose() }
        if ($hash -ne ($line -split '\s+')[0]) {
            throw "The checksum of $name.zip is wrong; nothing was installed."
        }
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [IO.Compression.ZipFile]::ExtractToDirectory($zip, $tmp)
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
        $dir = (Resolve-Path -LiteralPath $dir).ProviderPath
        $program = Join-Path $dir 'bictl.exe'
        Copy-Item (Join-Path $tmp "$name\bictl.exe") $program -Force
    }
    finally {
        Remove-Item $tmp -Recurse -Force
    }
    Write-Host "Installed $(& $program --version) to $program"

    if ($env:BICTL_NO_PATH -ne '1') {
        # Reads the value unexpanded, so that entries such as %USERPROFILE%\bin stay as they are.
        $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
        try {
            $path = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
            if (($path -split ';') -notcontains $dir) {
                $new = (@($path.TrimEnd(';'), $dir) | Where-Object { $_ }) -join ';'
                $key.SetValue('Path', $new, 'ExpandString')
                # Removing a variable that does not exist tells running programs that the environment changed.
                [Environment]::SetEnvironmentVariable('BICTL_PATH_CHANGED', $null, 'User')
                Write-Host "Added $dir to your PATH. Programs that are already open see it after a restart."
            }
        }
        finally { $key.Close() }
        if (($env:Path -split ';') -notcontains $dir) { $env:Path = "$env:Path;$dir" }
    }
}
