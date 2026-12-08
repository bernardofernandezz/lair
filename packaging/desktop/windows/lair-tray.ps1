# Native Windows system tray helper for lair (zero third-party dependencies).
# Run directly or via Start Menu Startup:
#   powershell.exe -NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File lair-tray.ps1
param(
    [string]$HostAddress = '127.0.0.1',
    [int]$Port = 8080,
    [string]$LairPath = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

# Used to release the GDI handle returned by Bitmap.GetHicon() after cloning into a managed Icon.
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class LairNativeIcon {
    [DllImport("user32.dll", CharSet = CharSet.Auto)]
    public extern static bool DestroyIcon(IntPtr handle);
}
"@

function Find-LairBinary {
    param([string]$Explicit)
    if ($Explicit -and (Test-Path -LiteralPath $Explicit)) {
        return (Resolve-Path -LiteralPath $Explicit).Path
    }
    $onPath = Get-Command 'lair.exe' -ErrorAction SilentlyContinue
    if ($onPath -and $onPath.Source) {
        return $onPath.Source
    }
    $candidates = @(
        (Join-Path $env:LOCALAPPDATA 'Programs\lair\lair.exe'),
        (Join-Path $PSScriptRoot 'lair.exe')
    )
    foreach ($candidate in $candidates) {
        if ($candidate -and (Test-Path -LiteralPath $candidate)) {
            return $candidate
        }
    }
    return $null
}

function Test-LairListening {
    param([string]$TargetHost, [int]$TargetPort)
    $client = New-Object System.Net.Sockets.TcpClient
    try {
        $async = $client.BeginConnect($TargetHost, $TargetPort, $null, $null)
        if (-not $async.AsyncWaitHandle.WaitOne(300, $false)) {
            return $false
        }
        $client.EndConnect($async)
        return $true
    }
    catch {
        return $false
    }
    finally {
        $client.Close()
    }
}

function New-PearlIcon {
    param([bool]$Running)
    $bmp = New-Object System.Drawing.Bitmap(32, 32)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    try {
        $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
        $g.Clear([System.Drawing.Color]::Transparent)

        $rimColor = if ($Running) {
            [System.Drawing.Color]::FromArgb(255, 124, 133, 224)  # indigo accent (docs/brand.md)
        } else {
            [System.Drawing.Color]::FromArgb(255, 120, 124, 132)  # graphite muted
        }
        $bodyBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 20, 21, 23))
        $rimPen = New-Object System.Drawing.Pen($rimColor, 2.5)
        $specBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(95, 247, 248, 248))
        try {
            $g.FillEllipse($bodyBrush, 3, 3, 26, 26)
            $g.FillEllipse($specBrush, 8, 7, 10, 8)
            $g.DrawEllipse($rimPen, 3, 3, 26, 26)
        }
        finally {
            $bodyBrush.Dispose()
            $rimPen.Dispose()
            $specBrush.Dispose()
        }

        $hIcon = $bmp.GetHicon()
        try {
            $raw = [System.Drawing.Icon]::FromHandle($hIcon)
            return [System.Drawing.Icon]$raw.Clone()
        }
        finally {
            [void][LairNativeIcon]::DestroyIcon($hIcon)
        }
    }
    finally {
        $g.Dispose()
        $bmp.Dispose()
    }
}

function Open-LairUrl {
    param([string]$Url, [bool]$AppMode = $true)
    if ($AppMode) {
        $relBrowsers = @(
            'Google\Chrome\Application\chrome.exe',
            'Microsoft\Edge\Application\msedge.exe',
            'BraveSoftware\Brave-Browser\Application\brave.exe'
        )
        $roots = @($env:ProgramFiles, ${env:ProgramFiles(x86)}, $env:LOCALAPPDATA) | Where-Object { $_ }
        foreach ($root in $roots) {
            foreach ($rel in $relBrowsers) {
                $bin = Join-Path $root $rel
                if (Test-Path -LiteralPath $bin) {
                    Start-Process -FilePath $bin -ArgumentList "--app=$Url" | Out-Null
                    return
                }
            }
        }
    }
    Start-Process $Url | Out-Null
}

function Get-StartupVbsPath {
    return Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Startup\lair-tray.vbs'
}

function Set-AutoStart {
    param([bool]$Enable, [string]$ScriptFile, [string]$TargetHost, [int]$TargetPort)
    $vbsPath = Get-StartupVbsPath
    if ($Enable) {
        if (-not $ScriptFile) {
            throw 'Save lair-tray.ps1 to disk before enabling Start at login.'
        }
        $parent = Split-Path -Parent $vbsPath
        if (-not (Test-Path -LiteralPath $parent)) {
            New-Item -ItemType Directory -Force -Path $parent | Out-Null
        }
        $cmd = "powershell.exe -NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File `"$ScriptFile`" -HostAddress $TargetHost -Port $TargetPort"
        $escaped = $cmd.Replace('"', '""')
        $content = @(
            "' Starts the lair system tray helper at login without opening a console window.",
            'Set sh = CreateObject("WScript.Shell")',
            "sh.Run `"$escaped`", 0, False"
        ) -join "`r`n"
        Set-Content -LiteralPath $vbsPath -Value $content -Encoding ASCII
    }
    elseif (Test-Path -LiteralPath $vbsPath) {
        Remove-Item -LiteralPath $vbsPath -Force
    }
}

$trimmedHost = $HostAddress.Trim()
$connectHost = if ($trimmedHost -in @('', '0.0.0.0', '::', '[::]')) { '127.0.0.1' } else { $trimmedHost.Trim('[', ']') }
$urlHost = if ($connectHost.Contains(':')) { "[$connectHost]" } else { $connectHost }
$uiUrl = "http://${urlHost}:${Port}"
$configUrl = "${uiUrl}/#config"
$apiUrl = "${uiUrl}/v1"

# Avoid spawning duplicate tray icons; re-launching opens the UI instead.
$createdMutex = $false
$mutex = New-Object System.Threading.Mutex($true, 'Local\LairTrayMutex', [ref]$createdMutex)
if (-not $createdMutex) {
    Open-LairUrl -Url $uiUrl -AppMode $true
    exit 0
}

$lairExe = Find-LairBinary -Explicit $LairPath
if (-not $lairExe) {
    [System.Windows.Forms.MessageBox]::Show(
        "Couldn't find lair.exe.`n`nInstall lair first (irm https://raw.githubusercontent.com/bernardofernandezz/lair/main/install.ps1 | iex) or pass -LairPath.",
        'lair',
        [System.Windows.Forms.MessageBoxButtons]::OK,
        [System.Windows.Forms.MessageBoxIcon]::Warning
    ) | Out-Null
    $mutex.ReleaseMutex()
    $mutex.Dispose()
    exit 1
}

$script:state = @{
    Process     = $null
    RunningIcon = New-PearlIcon -Running $true
    StoppedIcon = New-PearlIcon -Running $false
}

function Start-LairServer {
    if (Test-LairListening -TargetHost $connectHost -TargetPort $Port) {
        return
    }
    if ($script:state.Process -and -not $script:state.Process.HasExited) {
        return
    }
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $lairExe
    $psi.Arguments = "serve --host $HostAddress --port $Port"
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.WindowStyle = [System.Diagnostics.ProcessWindowStyle]::Hidden
    $script:state.Process = [System.Diagnostics.Process]::Start($psi)
}

function Stop-OwnedServer {
    $proc = $script:state.Process
    if ($proc -and -not $proc.HasExited) {
        try {
            $proc.Kill()
            [void]$proc.WaitForExit(3000)
        }
        catch {
            # Process may have already exited on its own.
        }
    }
    $script:state.Process = $null
}

function Wait-LairReady {
    param([int]$TimeoutMs = 5000)
    $deadline = [DateTime]::UtcNow.AddMilliseconds($TimeoutMs)
    while ([DateTime]::UtcNow -lt $deadline) {
        if (Test-LairListening -TargetHost $connectHost -TargetPort $Port) {
            return $true
        }
        Start-Sleep -Milliseconds 100
    }
    return $false
}

# Start `lair serve` automatically if nothing is listening yet.
Start-LairServer

$notify = New-Object System.Windows.Forms.NotifyIcon
$notify.Text = "lair (:${Port})"
$notify.Visible = $true

$menu = New-Object System.Windows.Forms.ContextMenuStrip

$statusItem = New-Object System.Windows.Forms.ToolStripMenuItem
$statusItem.Enabled = $false

$openItem = New-Object System.Windows.Forms.ToolStripMenuItem('Open lair')
$openItem.Font = New-Object System.Drawing.Font($openItem.Font, [System.Drawing.FontStyle]::Bold)

$modelsItem = New-Object System.Windows.Forms.ToolStripMenuItem('Settings → Models')
$toggleItem = New-Object System.Windows.Forms.ToolStripMenuItem('Stop Server')
$copyApiItem = New-Object System.Windows.Forms.ToolStripMenuItem('Copy API URL')

$autoStartItem = New-Object System.Windows.Forms.ToolStripMenuItem('Start at login')
$autoStartItem.Checked = Test-Path -LiteralPath (Get-StartupVbsPath)

$quitItem = New-Object System.Windows.Forms.ToolStripMenuItem('Quit')

[void]$menu.Items.Add($statusItem)
[void]$menu.Items.Add((New-Object System.Windows.Forms.ToolStripSeparator))
[void]$menu.Items.Add($openItem)
[void]$menu.Items.Add($modelsItem)
[void]$menu.Items.Add((New-Object System.Windows.Forms.ToolStripSeparator))
[void]$menu.Items.Add($toggleItem)
[void]$menu.Items.Add($copyApiItem)
[void]$menu.Items.Add($autoStartItem)
[void]$menu.Items.Add((New-Object System.Windows.Forms.ToolStripSeparator))
[void]$menu.Items.Add($quitItem)

$notify.ContextMenuStrip = $menu

$refreshStatus = {
    $listening = Test-LairListening -TargetHost $connectHost -TargetPort $Port
    if ($listening) {
        $statusItem.Text = "lair — running on :${Port}"
        $toggleItem.Text = 'Stop Server'
        $notify.Icon = $script:state.RunningIcon
        $notify.Text = "lair — running on :${Port}"
    }
    else {
        $statusItem.Text = 'lair — stopped'
        $toggleItem.Text = 'Start Server'
        $notify.Icon = $script:state.StoppedIcon
        $notify.Text = 'lair — stopped'
    }
    $autoStartItem.Checked = Test-Path -LiteralPath (Get-StartupVbsPath)
}

$openAction = {
    if (-not (Test-LairListening -TargetHost $connectHost -TargetPort $Port)) {
        Start-LairServer
        [void](Wait-LairReady -TimeoutMs 5000)
    }
    & $refreshStatus
    Open-LairUrl -Url $uiUrl -AppMode $true
}

$openItem.Add_Click($openAction)
$notify.Add_DoubleClick($openAction)

$modelsItem.Add_Click({
    if (-not (Test-LairListening -TargetHost $connectHost -TargetPort $Port)) {
        Start-LairServer
        [void](Wait-LairReady -TimeoutMs 5000)
    }
    & $refreshStatus
    Open-LairUrl -Url $configUrl -AppMode $false
})

$toggleItem.Add_Click({
    if (Test-LairListening -TargetHost $connectHost -TargetPort $Port) {
        if ($script:state.Process -and -not $script:state.Process.HasExited) {
            Stop-OwnedServer
        }
        else {
            $notify.ShowBalloonTip(
                3000,
                'lair',
                "lair on :${Port} was started outside the tray app. Stop it where it was started.",
                [System.Windows.Forms.ToolTipIcon]::Info
            )
        }
    }
    else {
        Start-LairServer
        [void](Wait-LairReady -TimeoutMs 5000)
    }
    & $refreshStatus
})

$copyApiItem.Add_Click({
    [System.Windows.Forms.Clipboard]::SetText($apiUrl)
    $notify.ShowBalloonTip(2000, 'lair', "Copied $apiUrl", [System.Windows.Forms.ToolTipIcon]::Info)
})

$autoStartItem.Add_Click({
    $want = -not $autoStartItem.Checked
    try {
        Set-AutoStart -Enable $want -ScriptFile $PSCommandPath -TargetHost $HostAddress -TargetPort $Port
        $autoStartItem.Checked = $want
    }
    catch {
        [System.Windows.Forms.MessageBox]::Show(
            "Couldn't update Start at login: $($_.Exception.Message)",
            'lair',
            [System.Windows.Forms.MessageBoxButtons]::OK,
            [System.Windows.Forms.MessageBoxIcon]::Error
        ) | Out-Null
    }
})

$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = 3000
$timer.Add_Tick($refreshStatus)

$quitItem.Add_Click({
    $timer.Stop()
    Stop-OwnedServer
    $notify.Visible = $false
    $notify.Dispose()
    $script:state.RunningIcon.Dispose()
    $script:state.StoppedIcon.Dispose()
    [System.Windows.Forms.Application]::Exit()
})

& $refreshStatus
$timer.Start()

try {
    [System.Windows.Forms.Application]::Run()
}
finally {
    $timer.Stop()
    $timer.Dispose()
    Stop-OwnedServer
    $notify.Visible = $false
    $notify.Dispose()
    $mutex.ReleaseMutex()
    $mutex.Dispose()
}
