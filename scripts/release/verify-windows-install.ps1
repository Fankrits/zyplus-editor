<#
.SYNOPSIS
Verifies the Zyplus Windows installer branding, file layout, PE resources,
embedded icon, registry entries, Start-menu shortcut, app launch, and clean
uninstall.

.DESCRIPTION
Installs silently into a fresh directory with a space in its name (pre-seeded
with a fake legacy zyplus-gpui.exe), runs all branding and runtime checks,
silently uninstalls, verifies all artifacts and registry keys are removed,
and writes a JSON report to -Output.

Compatible with Windows PowerShell 5.1 and PowerShell 7+.
#>
param(
    [Parameter(Mandatory = $true)]
    [string]$Installer,

    [string]$InstallDir = '',

    [string]$ExpectedVersion = '',

    [string]$Output = ''
)

$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($InstallDir)) {
    $suffix = [guid]::NewGuid().ToString('N').Substring(0, 8)
    $InstallDir = Join-Path ([IO.Path]::GetTempPath()) ("Zyplus Install Test " + $suffix)
}

if ([string]::IsNullOrWhiteSpace($Output)) {
    $suffix = [guid]::NewGuid().ToString('N').Substring(0, 8)
    $Output = Join-Path ([IO.Path]::GetTempPath()) ("zyplus-verify-windows-" + $suffix + ".json")
}

$Installer = (Resolve-Path -LiteralPath $Installer).Path

if ((Test-Path -LiteralPath $Output -PathType Container)) {
    $LogDir = (Resolve-Path -LiteralPath $Output).Path
    $ReportPath = Join-Path $LogDir 'report.json'
} else {
    $parent = Split-Path -Parent $Output
    if ([string]::IsNullOrWhiteSpace($parent)) {
        $parent = (Get-Location).Path
    }
    New-Item -ItemType Directory -Force -Path $parent | Out-Null
    $LogDir = (Resolve-Path -LiteralPath $parent).Path
    $ReportPath = Join-Path $LogDir (Split-Path -Leaf $Output)
}

$InstallLog = Join-Path $LogDir 'install.log'
$UninstallLog = Join-Path $LogDir 'uninstall.log'
$AppOutLog = Join-Path $LogDir 'app.out'
$AppErrLog = Join-Path $LogDir 'app.err'

$script:Checks = New-Object System.Collections.ArrayList
$script:Passed = 0
$script:Failed = 0
$script:Warnings = 0

function Add-CheckResult {
    param(
        [string]$Name,
        [string]$Status,
        [string]$Detail
    )
    $entry = New-Object PSObject -Property ([ordered]@{
        name   = $Name
        status = $Status
        detail = $Detail
    })
    [void]$script:Checks.Add($entry)
    if ($Status -eq 'PASS') {
        $script:Passed++
    } elseif ($Status -eq 'WARN') {
        $script:Warnings++
    } else {
        $script:Failed++
    }
    if ([string]::IsNullOrEmpty($Detail)) {
        Write-Host ("{0}: {1}" -f $Status, $Name)
    } else {
        Write-Host ("{0}: {1} ({2})" -f $Status, $Name, $Detail)
    }
}

function Invoke-Check {
    param(
        [string]$Name,
        [scriptblock]$Body
    )
    try {
        $detail = & $Body
        if ($null -eq $detail) {
            $detail = ''
        }
        Add-CheckResult -Name $Name -Status 'PASS' -Detail ([string]$detail)
    } catch {
        Add-CheckResult -Name $Name -Status 'FAIL' -Detail $_.Exception.Message
    }
}

function Assert-True {
    param(
        [bool]$Condition,
        [string]$Message
    )
    if (-not $Condition) {
        throw $Message
    }
}

function Assert-Equal {
    param(
        $Actual,
        $Expected,
        [string]$Label
    )
    if ($Actual -ne $Expected) {
        throw ("{0}: expected '{1}', got '{2}'" -f $Label, $Expected, $Actual)
    }
}

function Get-RegistryDefaultValue {
    param([string]$RegistryPath)
    $key = Get-Item -LiteralPath $RegistryPath -ErrorAction Stop
    return [string]$key.GetValue('')
}

function Get-UserPathEntries {
    $regKey = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment')
    if ($null -eq $regKey) {
        return @()
    }
    try {
        $raw = [string]$regKey.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    } finally {
        $regKey.Close()
    }
    if ([string]::IsNullOrEmpty($raw)) {
        return @()
    }
    $entries = @()
    foreach ($part in ($raw -split ';')) {
        $trimmed = $part.Trim().TrimEnd('\')
        if ($trimmed -ne '') {
            $entries += $trimmed
        }
    }
    return $entries
}

function Test-UserPathContains {
    param([string]$Dir)
    $target = $Dir.Trim().TrimEnd('\')
    foreach ($entry in (Get-UserPathEntries)) {
        if ([string]::Equals($entry, $target, [System.StringComparison]::OrdinalIgnoreCase)) {
            return $true
        }
    }
    return $false
}

$exePath = Join-Path $InstallDir 'Zyplus.exe'
$icoPath = Join-Path $InstallDir 'zyplus.ico'
$uninsPath = Join-Path $InstallDir 'unins000.exe'
$legacyExePath = Join-Path $InstallDir 'zyplus-gpui.exe'
$uninstallRegKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{F4C857C7-833E-425A-A0AE-3F6D340CD8DE}_is1'
$zyplusFileKey = 'HKCU:\Software\Classes\Zyplus.File'
$dirShellKey = 'HKCU:\Software\Classes\Directory\shell\Zyplus'
$dirBgShellKey = 'HKCU:\Software\Classes\Directory\Background\shell\Zyplus'
$appsKey = 'HKCU:\Software\Classes\Applications\Zyplus.exe'
$appPathsKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\App Paths\Zyplus.exe'
$startMenuLnk = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Zyplus.lnk'

# ---- (a) Pre-seed legacy exe and install silently --------------------------

Invoke-Check -Name 'Pre-seed legacy exe and silent install' -Body {
    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Set-Content -LiteralPath $legacyExePath -Value 'legacy-stub' -Encoding Ascii
    Assert-True (Test-Path -LiteralPath $legacyExePath -PathType Leaf) 'failed to pre-seed zyplus-gpui.exe'

    $argsList = @(
        '/VERYSILENT',
        '/SUPPRESSMSGBOXES',
        '/NORESTART',
        ("/DIR=`"{0}`"" -f $InstallDir),
        ("/LOG=`"{0}`"" -f $InstallLog)
    )
    $proc = Start-Process -FilePath $Installer -ArgumentList $argsList -Wait -PassThru
    Assert-Equal -Actual $proc.ExitCode -Expected 0 -Label 'installer exit code'
    return ("installed to {0}" -f $InstallDir)
}

# ---- (b) Assert installed files and removal of legacy exe ------------------

Invoke-Check -Name 'Zyplus.exe present in install dir' -Body {
    Assert-True (Test-Path -LiteralPath $exePath -PathType Leaf) ("missing {0}" -f $exePath)
    return $exePath
}

Invoke-Check -Name 'zyplus.ico present in install dir' -Body {
    Assert-True (Test-Path -LiteralPath $icoPath -PathType Leaf) ("missing {0}" -f $icoPath)
    return $icoPath
}

Invoke-Check -Name 'unins000.exe present in install dir' -Body {
    Assert-True (Test-Path -LiteralPath $uninsPath -PathType Leaf) ("missing {0}" -f $uninsPath)
    return $uninsPath
}

Invoke-Check -Name 'Legacy zyplus-gpui.exe removed on upgrade' -Body {
    Assert-True (-not (Test-Path -LiteralPath $legacyExePath)) ("legacy file still exists: {0}" -f $legacyExePath)
    return 'removed'
}

# ---- (c) PE version resources and embedded icon ----------------------------

Invoke-Check -Name 'Zyplus.exe VersionInfo metadata' -Body {
    Assert-True (Test-Path -LiteralPath $exePath -PathType Leaf) ("missing {0}" -f $exePath)
    $vi = (Get-Item -LiteralPath $exePath).VersionInfo
    Assert-Equal -Actual $vi.ProductName -Expected 'Zyplus' -Label 'ProductName'
    Assert-Equal -Actual $vi.FileDescription -Expected 'Zyplus' -Label 'FileDescription'
    Assert-Equal -Actual $vi.CompanyName -Expected 'Fankrits' -Label 'CompanyName'
    Assert-Equal -Actual $vi.OriginalFilename -Expected 'Zyplus.exe' -Label 'OriginalFilename'
    Assert-True (-not [string]::IsNullOrWhiteSpace($vi.FileVersion)) 'FileVersion is empty'
    return ("FileVersion={0}" -f $vi.FileVersion)
}

Invoke-Check -Name 'Zyplus.exe ExtractAssociatedIcon returns icon' -Body {
    Assert-True (Test-Path -LiteralPath $exePath -PathType Leaf) ("missing {0}" -f $exePath)
    Add-Type -AssemblyName System.Drawing
    $icon = [System.Drawing.Icon]::ExtractAssociatedIcon($exePath)
    try {
        Assert-True ($null -ne $icon) 'ExtractAssociatedIcon returned null'
        return ("{0}x{1}" -f $icon.Width, $icon.Height)
    } finally {
        if ($null -ne $icon) {
            $icon.Dispose()
        }
    }
}

Invoke-Check -Name 'Zyplus.exe has embedded icon resource (ExtractIconEx >= 1, iconless PE == 0)' -Body {
    Assert-True (Test-Path -LiteralPath $exePath -PathType Leaf) ("missing {0}" -f $exePath)
    if (-not ('ZyplusIconProbe' -as [type])) {
        $csharp = @'
using System;
using System.Runtime.InteropServices;

public static class ZyplusIconProbe {
    [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
    public static extern uint ExtractIconEx(
        string lpszFile,
        int nIconIndex,
        IntPtr[] phiconLarge,
        IntPtr[] phiconSmall,
        uint nIcons
    );

    public static uint CountIcons(string path) {
        return ExtractIconEx(path, -1, null, null, 0);
    }
}
'@
        Add-Type -TypeDefinition $csharp
    }

    $zyplusCount = [ZyplusIconProbe]::CountIcons($exePath)
    Assert-True ($zyplusCount -ge 1) ("expected >= 1 icon in Zyplus.exe, got {0}" -f $zyplusCount)

    $candidates = @(
        (Join-Path $env:windir 'System32\more.com'),
        (Join-Path $env:windir 'System32\hostname.exe'),
        (Join-Path $env:windir 'System32\find.exe')
    )
    $iconlessPath = $null
    foreach ($cand in $candidates) {
        if (Test-Path -LiteralPath $cand -PathType Leaf) {
            $iconlessPath = $cand
            break
        }
    }
    Assert-True ($null -ne $iconlessPath) 'could not locate a System32 icon-less baseline executable'
    $baselineCount = [ZyplusIconProbe]::CountIcons($iconlessPath)
    Assert-Equal -Actual $baselineCount -Expected ([uint32]0) ("ExtractIconEx baseline ({0})" -f $iconlessPath)

    return ("Zyplus.exe={0}, baseline({1})={2}" -f $zyplusCount, (Split-Path -Leaf $iconlessPath), $baselineCount)
}

# ---- (d) Uninstall registry key --------------------------------------------

Invoke-Check -Name 'Uninstall registry key metadata' -Body {
    Assert-True (Test-Path -LiteralPath $uninstallRegKey) ("missing registry key {0}" -f $uninstallRegKey)
    $props = Get-ItemProperty -LiteralPath $uninstallRegKey
    Assert-Equal -Actual $props.DisplayName -Expected 'Zyplus' -Label 'DisplayName'
    Assert-Equal -Actual $props.Publisher -Expected 'Fankrits' -Label 'Publisher'

    $displayIconRaw = [string]$props.DisplayIcon
    Assert-True (-not [string]::IsNullOrWhiteSpace($displayIconRaw)) 'DisplayIcon is empty'
    $displayIconPath = ($displayIconRaw -replace ',\s*-?\d+\s*$', '').Trim().Trim('"')
    Assert-True ($displayIconPath.EndsWith('\Zyplus.exe', [System.StringComparison]::OrdinalIgnoreCase)) ("DisplayIcon does not end with \Zyplus.exe: {0}" -f $displayIconRaw)
    Assert-True (Test-Path -LiteralPath $displayIconPath -PathType Leaf) ("DisplayIcon target does not exist: {0}" -f $displayIconPath)

    if (-not [string]::IsNullOrWhiteSpace($ExpectedVersion)) {
        Assert-Equal -Actual ([string]$props.DisplayVersion) -Expected $ExpectedVersion -Label 'DisplayVersion'
    }
    return ("DisplayVersion={0}, DisplayIcon={1}" -f $props.DisplayVersion, $displayIconRaw)
}

# ---- (e) User PATH contains install dir (addtopath default on) -------------

Invoke-Check -Name 'HKCU Environment Path contains install dir' -Body {
    Assert-True (Test-UserPathContains -Dir $InstallDir) ("install dir not found in HKCU:\Environment\Path: {0}" -f $InstallDir)
    return $InstallDir
}

# ---- (f) HKCU Classes, App Paths, and Start-menu shortcut ------------------

Invoke-Check -Name 'Zyplus.File open command references Zyplus.exe (not zyplus-gpui)' -Body {
    $cmdKey = Join-Path $zyplusFileKey 'shell\open\command'
    Assert-True (Test-Path -LiteralPath $cmdKey) ("missing registry key {0}" -f $cmdKey)
    $cmd = Get-RegistryDefaultValue -RegistryPath $cmdKey
    Assert-True ($cmd -imatch 'Zyplus\.exe') ("open command does not mention Zyplus.exe: {0}" -f $cmd)
    Assert-True ($cmd -inotmatch 'zyplus-gpui') ("open command mentions legacy zyplus-gpui: {0}" -f $cmd)
    return $cmd
}

Invoke-Check -Name 'Directory\shell\Zyplus context menu registered' -Body {
    Assert-True (Test-Path -LiteralPath $dirShellKey) ("missing registry key {0}" -f $dirShellKey)
    $label = Get-RegistryDefaultValue -RegistryPath $dirShellKey
    Assert-Equal -Actual $label -Expected 'Open with Zyplus' -Label 'Directory\shell\Zyplus default'
    $props = Get-ItemProperty -LiteralPath $dirShellKey
    Assert-True ([string]$props.Icon -imatch 'Zyplus\.exe') ("Directory\shell\Zyplus Icon missing Zyplus.exe: {0}" -f $props.Icon)
    $cmdKey = Join-Path $dirShellKey 'command'
    Assert-True (Test-Path -LiteralPath $cmdKey) ("missing registry key {0}" -f $cmdKey)
    $cmd = Get-RegistryDefaultValue -RegistryPath $cmdKey
    Assert-True ($cmd -imatch 'Zyplus\.exe') ("Directory\shell\Zyplus command missing Zyplus.exe: {0}" -f $cmd)
    return $cmd
}

Invoke-Check -Name 'Directory\Background\shell\Zyplus context menu registered' -Body {
    Assert-True (Test-Path -LiteralPath $dirBgShellKey) ("missing registry key {0}" -f $dirBgShellKey)
    $label = Get-RegistryDefaultValue -RegistryPath $dirBgShellKey
    Assert-Equal -Actual $label -Expected 'Open with Zyplus' -Label 'Directory\Background\shell\Zyplus default'
    $props = Get-ItemProperty -LiteralPath $dirBgShellKey
    Assert-True ([string]$props.Icon -imatch 'Zyplus\.exe') ("Directory\Background\shell\Zyplus Icon missing Zyplus.exe: {0}" -f $props.Icon)
    $cmdKey = Join-Path $dirBgShellKey 'command'
    Assert-True (Test-Path -LiteralPath $cmdKey) ("missing registry key {0}" -f $cmdKey)
    $cmd = Get-RegistryDefaultValue -RegistryPath $cmdKey
    Assert-True ($cmd -imatch 'Zyplus\.exe') ("Directory\Background\shell\Zyplus command missing Zyplus.exe: {0}" -f $cmd)
    return $cmd
}

Invoke-Check -Name 'Applications\Zyplus.exe FriendlyAppName and SupportedTypes' -Body {
    Assert-True (Test-Path -LiteralPath $appsKey) ("missing registry key {0}" -f $appsKey)
    $props = Get-ItemProperty -LiteralPath $appsKey
    Assert-Equal -Actual ([string]$props.FriendlyAppName) -Expected 'Zyplus' -Label 'FriendlyAppName'
    $supportedKey = Join-Path $appsKey 'SupportedTypes'
    Assert-True (Test-Path -LiteralPath $supportedKey) ("missing registry key {0}" -f $supportedKey)
    $supportedItem = Get-Item -LiteralPath $supportedKey
    $valueNames = @($supportedItem.GetValueNames())
    $requiredExts = @('.md', '.markdown', '.mkd', '.mdown', '.txt', '.csv', '.tsv', '.json')
    $missing = @()
    foreach ($ext in $requiredExts) {
        if ($valueNames -notcontains $ext) {
            $missing += $ext
        }
    }
    Assert-True ($missing.Count -eq 0) ("SupportedTypes missing extensions: {0}" -f ($missing -join ', '))
    return ("FriendlyAppName=Zyplus, SupportedTypes={0}" -f $requiredExts.Count)
}

Invoke-Check -Name 'App Paths\Zyplus.exe key registered' -Body {
    Assert-True (Test-Path -LiteralPath $appPathsKey) ("missing registry key {0}" -f $appPathsKey)
    $val = Get-RegistryDefaultValue -RegistryPath $appPathsKey
    Assert-True ($val.EndsWith('\Zyplus.exe', [System.StringComparison]::OrdinalIgnoreCase)) ("App Paths default does not end with \Zyplus.exe: {0}" -f $val)
    return $val
}

Invoke-Check -Name 'Start-menu shortcut Zyplus.lnk points to Zyplus.exe with icon' -Body {
    Assert-True (Test-Path -LiteralPath $startMenuLnk -PathType Leaf) ("missing shortcut {0}" -f $startMenuLnk)
    $wshell = New-Object -ComObject WScript.Shell
    $lnk = $wshell.CreateShortcut($startMenuLnk)
    Assert-True ($lnk.TargetPath.EndsWith('\Zyplus.exe', [System.StringComparison]::OrdinalIgnoreCase)) ("TargetPath does not end with \Zyplus.exe: {0}" -f $lnk.TargetPath)
    $iconLoc = [string]$lnk.IconLocation
    Assert-True ((-not [string]::IsNullOrWhiteSpace($iconLoc)) -and ($iconLoc.Trim() -ne ',0')) ("IconLocation is empty: '{0}'" -f $iconLoc)
    return ("TargetPath={0}, IconLocation={1}" -f $lnk.TargetPath, $iconLoc)
}

# ---- (g) Launch installed app for 8s in isolated USERPROFILE ---------------

$smokeHome = Join-Path $LogDir 'smoke-home'
New-Item -ItemType Directory -Force -Path $smokeHome | Out-Null
$origUserProfile = $env:USERPROFILE
$script:appProc = $null

try {
    $env:USERPROFILE = $smokeHome
    Invoke-Check -Name 'Installed Zyplus.exe stays alive for 8s with module Zyplus.exe' -Body {
        Assert-True (Test-Path -LiteralPath $exePath -PathType Leaf) ("missing {0}" -f $exePath)
        $script:appProc = Start-Process -FilePath $exePath -PassThru `
            -RedirectStandardOutput $AppOutLog `
            -RedirectStandardError $AppErrLog
        Start-Sleep -Seconds 8
        $script:appProc.Refresh()
        if ($script:appProc.HasExited) {
            $errText = ''
            if (Test-Path -LiteralPath $AppErrLog) {
                $errText = (Get-Content -LiteralPath $AppErrLog -ErrorAction SilentlyContinue) -join ' | '
            }
            throw ("exited early with code {0}: {1}" -f $script:appProc.ExitCode, $errText)
        }
        $moduleName = $script:appProc.MainModule.ModuleName
        Assert-True ([string]::Equals($moduleName, 'Zyplus.exe', [System.StringComparison]::OrdinalIgnoreCase)) ("MainModule.ModuleName expected Zyplus.exe, got {0}" -f $moduleName)
        return ("PID={0}, MainModule={1}" -f $script:appProc.Id, $moduleName)
    }

    if (($null -ne $script:appProc) -and (-not $script:appProc.HasExited)) {
        $script:appProc.Refresh()
        $title = [string]$script:appProc.MainWindowTitle
        if ([string]::IsNullOrWhiteSpace($title)) {
            Add-CheckResult -Name 'Installed app MainWindowTitle' -Status 'WARN' -Detail 'empty (expected on headless runner)'
        } else {
            Add-CheckResult -Name 'Installed app MainWindowTitle' -Status 'PASS' -Detail $title
        }
    }
} finally {
    if ($null -ne $script:appProc) {
        try {
            if (-not $script:appProc.HasExited) {
                Stop-Process -Id $script:appProc.Id -Force -ErrorAction SilentlyContinue
                [void]$script:appProc.WaitForExit(5000)
            }
        } catch {
            # Best-effort shutdown so the executable is not locked during uninstall.
        }
    }
    $env:USERPROFILE = $origUserProfile
}

# ---- (h) Silent uninstall and verify clean removal -------------------------

Invoke-Check -Name 'Silent uninstall completes' -Body {
    Assert-True (Test-Path -LiteralPath $uninsPath -PathType Leaf) ("missing {0}" -f $uninsPath)
    $uArgs = @(
        '/VERYSILENT',
        '/SUPPRESSMSGBOXES',
        '/NORESTART',
        ("/LOG=`"{0}`"" -f $UninstallLog)
    )
    $uProc = Start-Process -FilePath $uninsPath -ArgumentList $uArgs -Wait -PassThru
    Assert-Equal -Actual $uProc.ExitCode -Expected 0 -Label 'uninstaller exit code'

    # The uninstaller copies itself away and returns immediately; poll up to 60s.
    $deadline = (Get-Date).AddSeconds(60)
    while ((Get-Date) -lt $deadline) {
        $stillPresent = (Test-Path -LiteralPath $exePath) -or
                        (Test-Path -LiteralPath $icoPath) -or
                        (Test-Path -LiteralPath $uninsPath) -or
                        (Test-Path -LiteralPath $uninstallRegKey) -or
                        (Test-UserPathContains -Dir $InstallDir) -or
                        (Test-Path -LiteralPath $dirShellKey) -or
                        (Test-Path -LiteralPath $dirBgShellKey) -or
                        (Test-Path -LiteralPath $zyplusFileKey)
        if (-not $stillPresent) {
            break
        }
        Start-Sleep -Milliseconds 250
    }
    return 'uninstaller returned 0'
}

Invoke-Check -Name 'Install dir files removed after uninstall' -Body {
    $leftovers = @()
    foreach ($f in @($exePath, $icoPath, $uninsPath)) {
        if (Test-Path -LiteralPath $f) {
            $leftovers += (Split-Path -Leaf $f)
        }
    }
    Assert-True ($leftovers.Count -eq 0) ("files still present: {0}" -f ($leftovers -join ', '))
    return 'clean'
}

Invoke-Check -Name 'Uninstall registry key removed after uninstall' -Body {
    Assert-True (-not (Test-Path -LiteralPath $uninstallRegKey)) ("key still exists: {0}" -f $uninstallRegKey)
    return 'removed'
}

Invoke-Check -Name 'HKCU Environment Path entry removed after uninstall' -Body {
    Assert-True (-not (Test-UserPathContains -Dir $InstallDir)) ("install dir still on user PATH: {0}" -f $InstallDir)
    return 'removed'
}

Invoke-Check -Name 'Directory\shell\Zyplus keys removed after uninstall' -Body {
    Assert-True (-not (Test-Path -LiteralPath $dirShellKey)) ("key still exists: {0}" -f $dirShellKey)
    Assert-True (-not (Test-Path -LiteralPath $dirBgShellKey)) ("key still exists: {0}" -f $dirBgShellKey)
    return 'removed'
}

Invoke-Check -Name 'Zyplus.File registry key removed after uninstall' -Body {
    Assert-True (-not (Test-Path -LiteralPath $zyplusFileKey)) ("key still exists: {0}" -f $zyplusFileKey)
    return 'removed'
}

# ---- Write JSON report and exit --------------------------------------------

$report = New-Object PSObject -Property ([ordered]@{
    installer        = $Installer
    install_dir      = $InstallDir
    expected_version = $ExpectedVersion
    passed           = $script:Passed
    failed           = $script:Failed
    warnings         = $script:Warnings
    ok               = ($script:Failed -eq 0)
    checks           = @($script:Checks)
})

$report | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $ReportPath -Encoding UTF8

Write-Host ("Summary: {0} passed, {1} failed, {2} warnings (report: {3})" -f $script:Passed, $script:Failed, $script:Warnings, $ReportPath)
if ($script:Failed -gt 0) {
    exit 1
}
exit 0
