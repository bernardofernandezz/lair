# Installs lair into %LOCALAPPDATA%\Programs\lair (no admin needed):
#   irm https://raw.githubusercontent.com/bernardofernandezz/lair/main/install.ps1 | iex
# LAIR_INSTALL_DIR changes where it goes; LAIR_VARIANT=cuda|vulkan|cpu skips GPU detection.
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue' # Windows PowerShell's progress bar makes downloads crawl.
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $repo = 'bernardofernandezz/lair'
    if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64') {
        throw "No prebuilt lair for Windows $env:PROCESSOR_ARCHITECTURE. See https://github.com/$repo#build-from-source"
    }
    $dir = if ($env:LAIR_INSTALL_DIR) { $env:LAIR_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\lair' }
    $variant = $env:LAIR_VARIANT
    if (-not $variant -and (Get-Command nvidia-smi -ErrorAction SilentlyContinue)) {
        # The NVIDIA driver installs nvidia-smi: the CUDA build is the fastest there.
        $variant = 'cuda'
    }
    if (-not $variant) {
        # GPU drivers (NVIDIA, AMD, Intel) install the Vulkan loader here; the Vulkan build can't start without it.
        $variant = if (Test-Path (Join-Path $env:SystemRoot 'System32\vulkan-1.dll')) { 'vulkan' } else { 'cpu' }
    }
    $asset = "lair-windows-x86_64-$variant"
    $file = "$asset.tar.gz"
    $base = "https://github.com/$repo/releases/latest/download"
    # bsdtar, shipped with Windows 10 and later. Not whatever `tar` is on PATH: GNU tar misreads `C:` paths.
    $tar = Join-Path $env:SystemRoot 'System32\tar.exe'
    if (-not (Test-Path $tar)) { throw 'lair needs Windows 10 (1803) or later.' }

    $tmp = Join-Path ([IO.Path]::GetTempPath()) "lair-install-$PID"
    New-Item -ItemType Directory -Force -Path $tmp | Out-Null
    try {
        Write-Host "Downloading $asset..."
        try { Invoke-WebRequest -UseBasicParsing "$base/$file" -OutFile (Join-Path $tmp $file) }
        catch { throw "Couldn't download $asset from the latest release. Check https://github.com/$repo/releases, or build from source." }

        # Every release publishes SHA256SUMS; without it, or on a mismatch, nothing is installed.
        try { Invoke-WebRequest -UseBasicParsing "$base/SHA256SUMS" -OutFile (Join-Path $tmp 'SHA256SUMS') }
        catch { throw "The latest release has no SHA256SUMS, so the download can't be verified. Nothing was installed." }
        $line = Get-Content (Join-Path $tmp 'SHA256SUMS') | Where-Object { $_ -match "^[0-9a-fA-F]{64} [ *]$([regex]::Escape($file))$" } | Select-Object -First 1
        if (-not $line) { throw "SHA256SUMS doesn't list $file. Nothing was installed." }
        $actual = (Get-FileHash -Algorithm SHA256 (Join-Path $tmp $file)).Hash
        if ($actual -ne $line.Substring(0, 64)) {
            throw "$file doesn't match its checksum: the download is corrupted or was tampered with. Nothing was installed."
        }

        Push-Location $tmp
        try { & $tar -xzf $file } finally { Pop-Location }
        if ($LASTEXITCODE -ne 0) { throw "tar couldn't unpack $file. Nothing was installed." }
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
        # lair.exe, and the CUDA DLLs that come with the CUDA build. A running lair.exe can't be
        # overwritten; stop `lair serve` first if this fails.
        Get-ChildItem $tmp -File | Where-Object { $_.Name -ne $file -and $_.Name -ne 'SHA256SUMS' } |
            Move-Item -Force -Destination $dir
    }
    finally {
        Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
    }

    Write-Host "Installed $dir\lair.exe"
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (($userPath -split ';') -notcontains $dir) {
        [Environment]::SetEnvironmentVariable('Path', (($userPath, $dir | Where-Object { $_ }) -join ';'), 'User')
        $env:Path = "$env:Path;$dir"
        Write-Host "Added it to your PATH (new terminals pick it up)."
    }
    # Start menu entry for the desktop app. It starts minimized, so the console lair.exe gets never
    # flashes up before lair hides it.
    $lnk = (New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path ([Environment]::GetFolderPath('Programs')) 'lair.lnk'))
    $lnk.TargetPath = Join-Path $dir 'lair.exe'
    $lnk.Arguments = 'app'
    $lnk.WindowStyle = 7
    $lnk.Description = 'Your own AI on your own hardware'
    $lnk.Save()
    Write-Host 'Added lair to the Start menu.'

    Write-Host ''
    Write-Host '  lair                  chat in the terminal (downloads a starter model the first time)'
    Write-Host '  lair app              open the desktop app (also in the Start menu)'
    Write-Host '  lair serve            headless API server for integrations on http://localhost:8080'
    Write-Host '  lair pull <model>     download a model (Hugging Face, Ollama name, or .gguf URL)'
    Write-Host '  lair list             show your models'
    Write-Host '  lair service install  start lair automatically in the background'
    Write-Host '  lair update           switch to the latest release'
}
