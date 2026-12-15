# SkyQuell - Windows tweaks worker.
# Runs elevated, started by skyquell.exe. Never run directly.
# Log lines: @@START|id   @@OK|id   @@FAIL|id|message   @@SKIP|id|message   @@DONE
param(
    [string]$Ids = '',
    [switch]$Undo,
    [switch]$Restore,
    [string]$LogFile = ''
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$Utf8 = New-Object System.Text.UTF8Encoding($false)

function Say([string]$m) {
    if ($LogFile) { try { [IO.File]::AppendAllText($LogFile, $m + "`r`n", $Utf8) } catch {} }
}
# Sends command output to the log, skipping blank lines and progress bars.
filter Out-Log {
    $s = ("$_" -replace "`0", '').Trim()
    if ($s -match '[A-Za-z0-9]' -and $s -notmatch "[$([char]0x2588)$([char]0x2592)]") { Say $s }
}

# ------------------------------------------------------------ helpers
function Hex([string]$h) { [BitConverter]::ToInt32([BitConverter]::GetBytes([Convert]::ToUInt32($h, 16)), 0) }
function Reg {
    param([string]$Path, [string]$Name, $Value, [string]$Type = 'DWord')
    if (-not (Test-Path -LiteralPath $Path)) { New-Item -Path $Path -Force | Out-Null }
    New-ItemProperty -LiteralPath $Path -Name $Name -Value $Value -PropertyType $Type -Force | Out-Null
}
function Unreg([string]$Path, [string]$Name) { Remove-ItemProperty -LiteralPath $Path -Name $Name -Force -ErrorAction SilentlyContinue }
function Run { $exe = $args[0]; $rest = @($args | Select-Object -Skip 1); & $exe @rest 2>&1 | Out-Null }
function Svc-Disable([string[]]$names) { foreach ($n in $names) { Run sc.exe stop $n; Run sc.exe config $n start= disabled } }
function Svc-Mode([string]$n, [string]$mode) { Run sc.exe config $n start= $mode }
function Tasks([string[]]$list, [bool]$on) {
    foreach ($task in $list) { if ($on) { Run schtasks.exe /change /tn $task /enable } else { Run schtasks.exe /change /tn $task /disable } }
}
function Winget([string]$verb, [string]$id) {
    if (-not (Get-Command winget.exe -ErrorAction SilentlyContinue)) { throw 'winget is missing. Install "App Installer" from the Microsoft Store.' }
    if ($verb -eq 'install') {
        winget install -e --id $id --silent --accept-package-agreements --accept-source-agreements --disable-interactivity 2>&1 | Out-Log
    } else {
        winget uninstall -e --id $id --silent --disable-interactivity 2>&1 | Out-Log
    }
    if ($LASTEXITCODE -ne 0) { throw "winget stopped with code $LASTEXITCODE" }
}
function New-RestorePoint {
    Reg 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\SystemRestore' SystemRestorePointCreationFrequency 0
    Enable-ComputerRestore -Drive "$env:SystemDrive\"
    Checkpoint-Computer -Description 'SkyQuell tweaks' -RestorePointType MODIFY_SETTINGS
}
function Clear-Standby {
    if (-not ('PxMem.Api' -as [type])) {
        Add-Type -Namespace PxMem -Name Api -MemberDefinition @'
[DllImport("ntdll.dll")] public static extern int NtSetSystemInformation(int cls, IntPtr info, int len);
[DllImport("advapi32.dll", SetLastError=true)] public static extern bool OpenProcessToken(IntPtr h, uint acc, out IntPtr tok);
[DllImport("advapi32.dll", SetLastError=true, CharSet=CharSet.Unicode)] public static extern bool LookupPrivilegeValue(string sys, string name, out long luid);
[DllImport("advapi32.dll", SetLastError=true)] public static extern bool AdjustTokenPrivileges(IntPtr tok, bool all, ref Priv p, int len, IntPtr prev, IntPtr retLen);
[StructLayout(LayoutKind.Sequential, Pack=1)] public struct Priv { public int Count; public long Luid; public int Attr; }
'@
    }
    $before = (Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory
    $tok = [IntPtr]::Zero
    [void][PxMem.Api]::OpenProcessToken([Diagnostics.Process]::GetCurrentProcess().Handle, 0x28, [ref]$tok)
    $luid = [long]0
    [void][PxMem.Api]::LookupPrivilegeValue($null, 'SeProfileSingleProcessPrivilege', [ref]$luid)
    $p = New-Object 'PxMem.Api+Priv'; $p.Count = 1; $p.Luid = $luid; $p.Attr = 2
    [void][PxMem.Api]::AdjustTokenPrivileges($tok, $false, [ref]$p, 0, [IntPtr]::Zero, [IntPtr]::Zero)
    # 2 = empty working sets, 3 = flush modified list, 4 = purge standby list
    foreach ($cmd in 2, 3, 4) {
        $buf = [Runtime.InteropServices.Marshal]::AllocHGlobal(4)
        [Runtime.InteropServices.Marshal]::WriteInt32($buf, $cmd)
        [void][PxMem.Api]::NtSetSystemInformation(80, $buf, 4)
        [Runtime.InteropServices.Marshal]::FreeHGlobal($buf)
    }
    Start-Sleep -Milliseconds 400
    $after = (Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory
    Say ("freed about {0} MB" -f [math]::Max(0, [math]::Round(($after - $before) / 1024)))
}

$Adv  = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced'
$Pers = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize'
$Dwm  = 'HKCU:\Software\Microsoft\Windows\DWM'
$Desk = 'HKCU:\Control Panel\Desktop'
$MM   = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Multimedia\SystemProfile'
$Cdm  = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager'
$GuidRx = '([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})'
$TelemetryTasks = @(
    '\Microsoft\Windows\Application Experience\Microsoft Compatibility Appraiser',
    '\Microsoft\Windows\Application Experience\ProgramDataUpdater',
    '\Microsoft\Windows\Customer Experience Improvement Program\Consolidator',
    '\Microsoft\Windows\Customer Experience Improvement Program\UsbCeip',
    '\Microsoft\Windows\DiskDiagnostic\Microsoft-Windows-DiskDiagnosticDataCollector')
$CdmValues = 'SilentInstalledAppsEnabled', 'SystemPaneSuggestionsEnabled', 'SoftLandingEnabled', 'RotatingLockScreenOverlayEnabled',
    'PreInstalledAppsEnabled', 'OemPreInstalledAppsEnabled', 'SubscribedContent-338388Enabled', 'SubscribedContent-338389Enabled',
    'SubscribedContent-353694Enabled', 'SubscribedContent-353696Enabled'
$Bloat = 'Microsoft.BingNews', 'Microsoft.BingWeather', 'Microsoft.GetHelp', 'Microsoft.Getstarted',
    'Microsoft.MicrosoftSolitaireCollection', 'Microsoft.WindowsFeedbackHub', 'Microsoft.MixedReality.Portal',
    'Microsoft.SkypeApp', 'Clipchamp.Clipchamp', 'MicrosoftTeams', 'MSTeams', 'Microsoft.People',
    'Microsoft.MicrosoftOfficeHub', 'Microsoft.WindowsMaps', 'Microsoft.549981C3F5F10'
$DesktopIcons = '{20D04FE0-3AEA-1069-A2D8-08002B30309D}', '{59031a47-3f72-44a7-89c5-5595fe6b30ee}', '{5399E694-6CE5-4D6C-8FCE-1D8870FDCBA0}'
$Apps = @{
    'app.brave' = 'Brave.Brave'; 'app.firefox' = 'Mozilla.Firefox'; 'app.chrome' = 'Google.Chrome'
    'app.7zip' = '7zip.7zip'; 'app.vlc' = 'VideoLAN.VLC'; 'app.npp' = 'Notepad++.Notepad++'
    'app.vscode' = 'Microsoft.VisualStudioCode'; 'app.git' = 'Git.Git'; 'app.powertoys' = 'Microsoft.PowerToys'
    'app.everything' = 'voidtools.Everything'; 'app.sharex' = 'ShareX.ShareX'; 'app.steam' = 'Valve.Steam'
    'app.epic' = 'EpicGames.EpicGamesLauncher'; 'app.discord' = 'Discord.Discord'
    'app.hwinfo' = 'REALiX.HWiNFO'; 'app.afterburner' = 'Guru3D.Afterburner'
}

# ------------------------------------------------------------ tweaks
# PowerShell names ignore case: never name another variable $tweaks.
$Tweaks = @{}
function Def([string]$id, [scriptblock]$Apply, [scriptblock]$Revert = $null) { $Tweaks[$id] = @{ Apply = $Apply; Undo = $Revert } }

# Performance
Def 'perf.plan' {
    $list = powercfg -list | Out-String
    $g = $null
    if ($list -match "$GuidRx\s+\(Ultimate Performance\)") { $g = $Matches[1] }
    else { $o = powercfg -duplicatescheme e9a42b02-d5df-448d-aa00-03f14749eb61 2>&1 | Out-String; if ($o -match $GuidRx) { $g = $Matches[1] } }
    if ($g) { Run powercfg -setactive $g } else { Run powercfg -setactive SCHEME_MIN }
} { Run powercfg -setactive SCHEME_BALANCED }

Def 'perf.powersave' {
    Run powercfg -setacvalueindex SCHEME_CURRENT 2a737441-1930-4402-8d77-b2bebba308a3 48e6b7a6-50f5-4782-a5d4-53bb8f07e226 0
    Run powercfg -setacvalueindex SCHEME_CURRENT SUB_PCIEXPRESS ASPM 0
    Run powercfg -setacvalueindex SCHEME_CURRENT SUB_PROCESSOR CPMINCORES 100
    Run powercfg -setactive SCHEME_CURRENT
} {
    Run powercfg -setacvalueindex SCHEME_CURRENT 2a737441-1930-4402-8d77-b2bebba308a3 48e6b7a6-50f5-4782-a5d4-53bb8f07e226 1
    Run powercfg -setacvalueindex SCHEME_CURRENT SUB_PCIEXPRESS ASPM 1
    Run powercfg -setacvalueindex SCHEME_CURRENT SUB_PROCESSOR CPMINCORES 0
    Run powercfg -setactive SCHEME_CURRENT
}

Def 'perf.hibernate' { Run powercfg -h off } { Run powercfg -h on }

Def 'perf.visual' {
    Reg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\VisualEffects' VisualFXSetting 2
    Reg $Desk UserPreferencesMask ([byte[]](0x90, 0x12, 0x03, 0x80, 0x10, 0x00, 0x00, 0x00)) 'Binary'
    Reg $Desk MenuShowDelay '0' 'String'
    Reg $Desk FontSmoothing '2' 'String'
    Reg $Desk DragFullWindows '1' 'String'
    Reg "$Desk\WindowMetrics" MinAnimate '0' 'String'
    Reg $Adv TaskbarAnimations 0; Reg $Adv ListviewAlphaSelect 0; Reg $Adv ListviewShadow 0
    Reg $Dwm EnableAeroPeek 0
} {
    Reg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\VisualEffects' VisualFXSetting 0
    Reg $Desk UserPreferencesMask ([byte[]](0x9E, 0x1E, 0x07, 0x80, 0x12, 0x00, 0x00, 0x00)) 'Binary'
    Reg $Desk MenuShowDelay '400' 'String'
    Reg "$Desk\WindowMetrics" MinAnimate '1' 'String'
    Reg $Adv TaskbarAnimations 1; Reg $Adv ListviewAlphaSelect 1; Reg $Adv ListviewShadow 1
    Reg $Dwm EnableAeroPeek 1
}

Def 'perf.transparency' { Reg $Pers EnableTransparency 0 } { Reg $Pers EnableTransparency 1 }

Def 'perf.shutdown' {
    Reg 'HKLM:\SYSTEM\CurrentControlSet\Control' WaitToKillServiceTimeout '2000' 'String'
    Reg $Desk WaitToKillAppTimeout '5000' 'String'
    Reg $Desk HungAppTimeout '3000' 'String'
    Reg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\Serialize' StartupDelayInMSec 0
} {
    Reg 'HKLM:\SYSTEM\CurrentControlSet\Control' WaitToKillServiceTimeout '5000' 'String'
    Reg $Desk WaitToKillAppTimeout '20000' 'String'
    Reg $Desk HungAppTimeout '5000' 'String'
    Unreg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\Serialize' StartupDelayInMSec
}

Def 'perf.priority' { Reg 'HKLM:\SYSTEM\CurrentControlSet\Control\PriorityControl' Win32PrioritySeparation 38 } {
    Reg 'HKLM:\SYSTEM\CurrentControlSet\Control\PriorityControl' Win32PrioritySeparation 2 }

Def 'perf.lastaccess' { Run fsutil behavior set disablelastaccess 1 } { Run fsutil behavior set disablelastaccess 2 }

Def 'perf.defender' {
    Set-MpPreference -EnableLowCpuPriority $true -ScanAvgCPULoadFactor 20 -ThrottleForScheduledScanOnly $false -DisableCpuThrottleOnIdleScans $false
} {
    Set-MpPreference -EnableLowCpuPriority $false -ScanAvgCPULoadFactor 50 -ThrottleForScheduledScanOnly $true -DisableCpuThrottleOnIdleScans $true
}

# Gaming
Def 'game.mode' {
    $gb = 'HKCU:\Software\Microsoft\GameBar'; $gc = 'HKCU:\System\GameConfigStore'
    Reg $gb AutoGameModeEnabled 1; Reg $gb AllowAutoGameMode 1; Reg $gb ShowStartupPanel 0; Reg $gb UseNexusForGameBarEnabled 0
    Reg $gc GameDVR_Enabled 0; Reg $gc GameDVR_FSEBehaviorMode 2; Reg $gc GameDVR_HonorUserFSEBehaviorMode 1; Reg $gc GameDVR_DXGIHonorFSEWindowsCompatible 1
    Reg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\GameDVR' AppCaptureEnabled 0
    Reg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\GameDVR' AllowGameDVR 0
} {
    $gb = 'HKCU:\Software\Microsoft\GameBar'; $gc = 'HKCU:\System\GameConfigStore'
    Reg $gb ShowStartupPanel 1; Reg $gb UseNexusForGameBarEnabled 1
    Reg $gc GameDVR_Enabled 1; Reg $gc GameDVR_FSEBehaviorMode 0
    Unreg $gc GameDVR_HonorUserFSEBehaviorMode; Unreg $gc GameDVR_DXGIHonorFSEWindowsCompatible
    Reg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\GameDVR' AppCaptureEnabled 1
    Unreg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\GameDVR' AllowGameDVR
}

Def 'game.hags' { Reg 'HKLM:\SYSTEM\CurrentControlSet\Control\GraphicsDrivers' HwSchMode 2 } {
    Unreg 'HKLM:\SYSTEM\CurrentControlSet\Control\GraphicsDrivers' HwSchMode }

Def 'game.mmcss' {
    Reg $MM SystemResponsiveness 0; Reg $MM NetworkThrottlingIndex (Hex 'FFFFFFFF')
    Reg "$MM\Tasks\Games" 'GPU Priority' 8; Reg "$MM\Tasks\Games" Priority 6
    Reg "$MM\Tasks\Games" 'Scheduling Category' 'High' 'String'; Reg "$MM\Tasks\Games" 'SFIO Priority' 'High' 'String'
} {
    Reg $MM SystemResponsiveness 20; Reg $MM NetworkThrottlingIndex 10
    Reg "$MM\Tasks\Games" 'GPU Priority' 8; Reg "$MM\Tasks\Games" Priority 2
    Reg "$MM\Tasks\Games" 'Scheduling Category' 'Medium' 'String'; Reg "$MM\Tasks\Games" 'SFIO Priority' 'Normal' 'String'
}

Def 'game.mouse' {
    Reg 'HKCU:\Control Panel\Mouse' MouseSpeed '0' 'String'; Reg 'HKCU:\Control Panel\Mouse' MouseThreshold1 '0' 'String'; Reg 'HKCU:\Control Panel\Mouse' MouseThreshold2 '0' 'String'
} {
    Reg 'HKCU:\Control Panel\Mouse' MouseSpeed '1' 'String'; Reg 'HKCU:\Control Panel\Mouse' MouseThreshold1 '6' 'String'; Reg 'HKCU:\Control Panel\Mouse' MouseThreshold2 '10' 'String'
}

Def 'game.sticky' {
    Reg 'HKCU:\Control Panel\Accessibility\StickyKeys' Flags '506' 'String'
    Reg 'HKCU:\Control Panel\Accessibility\ToggleKeys' Flags '58' 'String'
    Reg 'HKCU:\Control Panel\Accessibility\Keyboard Response' Flags '122' 'String'
} {
    Reg 'HKCU:\Control Panel\Accessibility\StickyKeys' Flags '510' 'String'
    Reg 'HKCU:\Control Panel\Accessibility\ToggleKeys' Flags '62' 'String'
    Reg 'HKCU:\Control Panel\Accessibility\Keyboard Response' Flags '126' 'String'
}

Def 'game.hvci' { Reg 'HKLM:\SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity' Enabled 0 } {
    Reg 'HKLM:\SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity' Enabled 1 }

Def 'game.vmp' { Disable-WindowsOptionalFeature -Online -FeatureName VirtualMachinePlatform -NoRestart | Out-Null } {
    Enable-WindowsOptionalFeature -Online -FeatureName VirtualMachinePlatform -NoRestart | Out-Null }

# Network
Def 'net.tcp' {
    Run netsh int tcp set global autotuninglevel=normal; Run netsh int tcp set global rss=enabled
    Run netsh int tcp set global ecncapability=disabled; Run netsh int tcp set global timestamps=disabled
    Run netsh int tcp set heuristics disabled
} { Run netsh int tcp set global autotuninglevel=normal; Run netsh int tcp set heuristics enabled }

Def 'net.nagle' {
    Get-ChildItem 'HKLM:\SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces' | ForEach-Object {
        New-ItemProperty -LiteralPath $_.PSPath -Name TcpAckFrequency -Value 1 -PropertyType DWord -Force | Out-Null
        New-ItemProperty -LiteralPath $_.PSPath -Name TCPNoDelay -Value 1 -PropertyType DWord -Force | Out-Null
    }
} {
    Get-ChildItem 'HKLM:\SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces' | ForEach-Object {
        Remove-ItemProperty -LiteralPath $_.PSPath -Name TcpAckFrequency -ErrorAction SilentlyContinue
        Remove-ItemProperty -LiteralPath $_.PSPath -Name TCPNoDelay -ErrorAction SilentlyContinue
    }
}

function Set-Dns([string[]]$servers) {
    Get-NetAdapter | Where-Object Status -eq 'Up' | ForEach-Object {
        if ($servers) { Set-DnsClientServerAddress -InterfaceIndex $_.ifIndex -ServerAddresses $servers }
        else { Set-DnsClientServerAddress -InterfaceIndex $_.ifIndex -ResetServerAddresses }
    }
    Clear-DnsClientCache
}
Def 'net.dns_cf' { Set-Dns @('1.1.1.1', '1.0.0.1') } { Set-Dns $null }
Def 'net.dns_google' { Set-Dns @('8.8.8.8', '8.8.4.4') } { Set-Dns $null }

Def 'net.adapter_power' {
    Get-NetAdapter -Physical | ForEach-Object { Disable-NetAdapterPowerManagement -Name $_.Name -NoRestart -ErrorAction SilentlyContinue }
} {
    Get-NetAdapter -Physical | ForEach-Object { Enable-NetAdapterPowerManagement -Name $_.Name -NoRestart -ErrorAction SilentlyContinue }
}

Def 'net.qos' { Reg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\Psched' NonBestEffortLimit 0 } {
    Unreg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\Psched' NonBestEffortLimit }

Def 'net.p2p' { Reg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\DeliveryOptimization' DODownloadMode 0 } {
    Unreg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\DeliveryOptimization' DODownloadMode }

Def 'net.dns_quad9' { Set-Dns @('9.9.9.9', '149.112.112.112') } { Set-Dns $null }
Def 'net.dns_opendns' { Set-Dns @('208.67.222.222', '208.67.220.220') } { Set-Dns $null }
Def 'net.dns_adguard' { Set-Dns @('94.140.14.14', '94.140.15.15') } { Set-Dns $null }

$AdapterProps = 'Interrupt Moderation', 'Energy Efficient Ethernet', 'Energy-Efficient Ethernet', 'Green Ethernet', 'Flow Control'
Def 'net.adapter_latency' {
    Get-NetAdapter -Physical | Where-Object Status -eq 'Up' | ForEach-Object {
        foreach ($p in $AdapterProps) {
            $prop = Get-NetAdapterAdvancedProperty -Name $_.Name -DisplayName $p -ErrorAction SilentlyContinue
            if ($prop) {
                $off = $prop.ValidDisplayValues | Where-Object { $_ -match '^(Disabled|Off)$' } | Select-Object -First 1
                if ($off) { Set-NetAdapterAdvancedProperty -Name $_.Name -DisplayName $p -DisplayValue $off -NoRestart -ErrorAction SilentlyContinue; Say "$($_.Name): $p off" }
            }
        }
    }
} {
    Get-NetAdapter -Physical | ForEach-Object {
        foreach ($p in $AdapterProps) { Reset-NetAdapterAdvancedProperty -Name $_.Name -DisplayName $p -NoRestart -ErrorAction SilentlyContinue }
    }
}

# Latency (from timer-resolution and input-lag tools)
Def 'lat.globaltimer' { Reg 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\kernel' GlobalTimerResolutionRequests 1 } {
    Unreg 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\kernel' GlobalTimerResolutionRequests }

Def 'lat.dynamictick' { Run bcdedit /set disabledynamictick yes } { Run bcdedit /deletevalue disabledynamictick }

Def 'lat.mpo' { Reg 'HKLM:\SOFTWARE\Microsoft\Windows\Dwm' OverlayTestMode 5 } { Unreg 'HKLM:\SOFTWARE\Microsoft\Windows\Dwm' OverlayTestMode }

Def 'lat.throttling' { Reg 'HKLM:\SYSTEM\CurrentControlSet\Control\Power\PowerThrottling' PowerThrottlingOff 1 } {
    Unreg 'HKLM:\SYSTEM\CurrentControlSet\Control\Power\PowerThrottling' PowerThrottlingOff }

Def 'lat.inputbuffer' {
    Reg 'HKLM:\SYSTEM\CurrentControlSet\Services\mouclass\Parameters' MouseDataQueueSize 20
    Reg 'HKLM:\SYSTEM\CurrentControlSet\Services\kbdclass\Parameters' KeyboardDataQueueSize 20
} {
    Reg 'HKLM:\SYSTEM\CurrentControlSet\Services\mouclass\Parameters' MouseDataQueueSize 100
    Reg 'HKLM:\SYSTEM\CurrentControlSet\Services\kbdclass\Parameters' KeyboardDataQueueSize 100
}

$MsiBackup = 'HKLM:\SOFTWARE\PxtooCleaner\MsiBackup'
Def 'lat.msi' {
    Get-PnpDevice -PresentOnly -Class Display, Net -ErrorAction SilentlyContinue | Where-Object InstanceId -like 'PCI\*' | ForEach-Object {
        $k = "HKLM:\SYSTEM\CurrentControlSet\Enum\$($_.InstanceId)\Device Parameters\Interrupt Management\MessageSignaledInterruptProperties"
        $old = (Get-ItemProperty -LiteralPath $k -Name MSISupported -ErrorAction SilentlyContinue).MSISupported
        if ($null -eq $old) { $old = -1 }
        $name = $_.InstanceId -replace '\\', '#'
        if ($null -eq (Get-ItemProperty -LiteralPath $MsiBackup -Name $name -ErrorAction SilentlyContinue)) { Reg $MsiBackup $name ([int]$old) }
        Reg $k MSISupported 1
        Say "MSI mode on: $($_.FriendlyName)"
    }
} {
    if (Test-Path -LiteralPath $MsiBackup) {
        $b = Get-ItemProperty -LiteralPath $MsiBackup
        foreach ($p in $b.PSObject.Properties | Where-Object { $_.Name -notlike 'PS*' }) {
            $k = "HKLM:\SYSTEM\CurrentControlSet\Enum\$($p.Name -replace '#', '\')\Device Parameters\Interrupt Management\MessageSignaledInterruptProperties"
            if ([int]$p.Value -eq -1) { Unreg $k MSISupported } else { Reg $k MSISupported ([int]$p.Value) }
        }
        Remove-Item -LiteralPath $MsiBackup -Recurse -Force
    }
}

Def 'net.flush' { Run ipconfig /flushdns; Say 'DNS cache cleared' }

Def 'net.reset' { Run netsh winsock reset; Run netsh int ip reset; Run ipconfig /flushdns; Say 'done - restart your PC to finish' }

# Memory
Def 'ram.standby' { Clear-Standby }

Def 'ram.sysmain' {
    Svc-Disable 'SysMain'
    $pf = 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters'
    Reg $pf EnablePrefetcher 0; Reg $pf EnableSuperfetch 0
} {
    $pf = 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters'
    Svc-Mode 'SysMain' 'auto'; Run sc.exe start SysMain
    Reg $pf EnablePrefetcher 3; Reg $pf EnableSuperfetch 3
}

Def 'ram.search' { Svc-Disable 'WSearch' } { Svc-Mode 'WSearch' 'delayed-auto'; Run sc.exe start WSearch }

Def 'ram.svchost' { Reg 'HKLM:\SYSTEM\CurrentControlSet\Control' SvcHostSplitThresholdInKB 67108864 } {
    Unreg 'HKLM:\SYSTEM\CurrentControlSet\Control' SvcHostSplitThresholdInKB }

Def 'ram.browser' {
    $e = 'HKLM:\SOFTWARE\Policies\Microsoft\Edge'; $c = 'HKLM:\SOFTWARE\Policies\Google\Chrome'
    Reg $e SleepingTabsEnabled 1; Reg $e SleepingTabsTimeout 300; Reg $e EfficiencyModeEnabled 1
    Reg $c HighEfficiencyModeEnabled 1; Reg $c MemorySaverModeSavings 1
} {
    $e = 'HKLM:\SOFTWARE\Policies\Microsoft\Edge'; $c = 'HKLM:\SOFTWARE\Policies\Google\Chrome'
    Unreg $e SleepingTabsEnabled; Unreg $e SleepingTabsTimeout; Unreg $e EfficiencyModeEnabled
    Unreg $c HighEfficiencyModeEnabled; Unreg $c MemorySaverModeSavings
}

Def 'ram.spooler' { Svc-Disable 'Spooler' } { Svc-Mode 'Spooler' 'auto'; Run sc.exe start Spooler }
Def 'ram.bt' { Svc-Disable 'bthserv', 'TabletInputService' } { Svc-Mode 'bthserv' 'demand'; Svc-Mode 'TabletInputService' 'demand' }
Def 'ram.cdp' { Svc-Disable 'CDPSvc' } { Svc-Mode 'CDPSvc' 'delayed-auto' }
Def 'ram.geo' { Svc-Disable 'lfsvc' } { Svc-Mode 'lfsvc' 'demand' }
Def 'ram.xbox' { Svc-Disable 'XblAuthManager', 'XblGameSave', 'XboxNetApiSvc', 'XboxGipSvc' } {
    foreach ($s in 'XblAuthManager', 'XblGameSave', 'XboxNetApiSvc', 'XboxGipSvc') { Svc-Mode $s 'demand' } }

# Privacy & debloat
Def 'priv.telemetry' {
    Reg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\DataCollection' AllowTelemetry 0
    Svc-Disable 'DiagTrack', 'dmwappushservice'
    Tasks $TelemetryTasks $false
} {
    Unreg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\DataCollection' AllowTelemetry
    Svc-Mode 'DiagTrack' 'auto'; Svc-Mode 'dmwappushservice' 'demand'
    Tasks $TelemetryTasks $true
}

Def 'priv.ads' {
    Reg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\CloudContent' DisableWindowsConsumerFeatures 1
    Reg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\AdvertisingInfo' Enabled 0
    foreach ($v in $CdmValues) { Reg $Cdm $v 0 }
} {
    Unreg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\CloudContent' DisableWindowsConsumerFeatures
    Reg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\AdvertisingInfo' Enabled 1
    foreach ($v in $CdmValues) { Reg $Cdm $v 1 }
}

Def 'priv.bing' {
    Reg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Search' BingSearchEnabled 0
    Reg 'HKCU:\Software\Policies\Microsoft\Windows\Explorer' DisableSearchBoxSuggestions 1
} {
    Reg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Search' BingSearchEnabled 1
    Unreg 'HKCU:\Software\Policies\Microsoft\Windows\Explorer' DisableSearchBoxSuggestions
}

Def 'priv.highlights' { Reg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\SearchSettings' IsDynamicSearchBoxEnabled 0 } {
    Reg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\SearchSettings' IsDynamicSearchBoxEnabled 1 }

Def 'priv.copilot' {
    Reg 'HKCU:\Software\Policies\Microsoft\Windows\WindowsCopilot' TurnOffWindowsCopilot 1
    Reg 'HKLM:\SOFTWARE\Policies\Microsoft\Dsh' AllowNewsAndInterests 0
} {
    Unreg 'HKCU:\Software\Policies\Microsoft\Windows\WindowsCopilot' TurnOffWindowsCopilot
    Unreg 'HKLM:\SOFTWARE\Policies\Microsoft\Dsh' AllowNewsAndInterests
}

Def 'priv.bgapps' { Reg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\BackgroundAccessApplications' GlobalUserDisabled 1 } {
    Reg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\BackgroundAccessApplications' GlobalUserDisabled 0 }

Def 'priv.activity' {
    $p = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\System'
    Reg $p EnableActivityFeed 0; Reg $p PublishUserActivities 0; Reg $p UploadUserActivities 0
    Reg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsAI' DisableAIDataAnalysis 1
} {
    $p = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\System'
    Unreg $p EnableActivityFeed; Unreg $p PublishUserActivities; Unreg $p UploadUserActivities
    Unreg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsAI' DisableAIDataAnalysis
}

Def 'priv.wer' { Reg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\Windows Error Reporting' Disabled 1; Svc-Disable 'WerSvc' } {
    Unreg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\Windows Error Reporting' Disabled; Svc-Mode 'WerSvc' 'demand' }

Def 'priv.edge' {
    Reg 'HKLM:\SOFTWARE\Policies\Microsoft\Edge' StartupBoostEnabled 0; Reg 'HKLM:\SOFTWARE\Policies\Microsoft\Edge' BackgroundModeEnabled 0
} {
    Unreg 'HKLM:\SOFTWARE\Policies\Microsoft\Edge' StartupBoostEnabled; Unreg 'HKLM:\SOFTWARE\Policies\Microsoft\Edge' BackgroundModeEnabled
}

Def 'priv.bloat' {
    foreach ($a in $Bloat) {
        Get-AppxPackage -AllUsers -Name $a -ErrorAction SilentlyContinue | Remove-AppxPackage -AllUsers -ErrorAction SilentlyContinue
        Get-AppxProvisionedPackage -Online -ErrorAction SilentlyContinue | Where-Object DisplayName -eq $a |
            Remove-AppxProvisionedPackage -Online -ErrorAction SilentlyContinue | Out-Null
    }
} { Say 'removed apps can be installed again from the Microsoft Store' }

Def 'priv.onedrive' {
    Stop-Process -Name OneDrive -Force -ErrorAction SilentlyContinue
    $p = "$env:SystemRoot\SysWOW64\OneDriveSetup.exe"
    if (-not (Test-Path $p)) { $p = "$env:SystemRoot\System32\OneDriveSetup.exe" }
    if (-not (Test-Path $p)) { throw 'OneDrive setup not found (already removed?)' }
    Start-Process $p -ArgumentList '/uninstall' -Wait
} { Winget 'install' 'Microsoft.OneDrive' }

Def 'priv.smb1' { Set-SmbServerConfiguration -EnableSMB1Protocol $false -Force -Confirm:$false } {
    Set-SmbServerConfiguration -EnableSMB1Protocol $true -Force -Confirm:$false }

Def 'priv.remote' { Reg 'HKLM:\SYSTEM\CurrentControlSet\Control\Remote Assistance' fAllowToGetHelp 0 } {
    Reg 'HKLM:\SYSTEM\CurrentControlSet\Control\Remote Assistance' fAllowToGetHelp 1 }

# Services & updates
Def 'svc.unneeded' { Svc-Disable 'MapsBroker', 'RetailDemo', 'Fax', 'WMPNetworkSvc', 'PhoneSvc', 'WpcMonSvc', 'SEMgrSvc', 'ScDeviceEnum' } {
    Svc-Mode 'MapsBroker' 'delayed-auto'
    foreach ($s in 'RetailDemo', 'Fax', 'WMPNetworkSvc', 'PhoneSvc', 'WpcMonSvc', 'SEMgrSvc', 'ScDeviceEnum') { Svc-Mode $s 'demand' }
}

Def 'svc.autoreboot' { Reg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU' NoAutoRebootWithLoggedOnUsers 1 } {
    Unreg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU' NoAutoRebootWithLoggedOnUsers }

Def 'svc.gpudrivers' {
    Reg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate' ExcludeWUDriversInQualityUpdate 1
    Reg 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\DriverSearching' SearchOrderConfig 0
} {
    Unreg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate' ExcludeWUDriversInQualityUpdate
    Reg 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\DriverSearching' SearchOrderConfig 1
}

# Look & feel
Def 'look.dark' { Reg $Pers AppsUseLightTheme 0; Reg $Pers SystemUsesLightTheme 0 } { Reg $Pers AppsUseLightTheme 1; Reg $Pers SystemUsesLightTheme 1 }

Def 'look.accent' {
    $acc = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\Accent'
    Reg $Dwm AccentColor (Hex 'FFF7A6B9'); Reg $Dwm ColorizationColor (Hex 'C4B9A6F7'); Reg $Dwm ColorizationAfterglow (Hex 'C4B9A6F7')
    Reg $Dwm ColorPrevalence 1; Reg $Pers ColorPrevalence 1
    Reg $acc AccentColorMenu (Hex 'FFF7A6B9'); Reg $acc StartColorMenu (Hex 'FFF7A6B9')
} {
    $acc = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\Accent'
    Reg $Dwm AccentColor (Hex 'FFD77800'); Reg $Dwm ColorizationColor (Hex 'C40078D7'); Reg $Dwm ColorizationAfterglow (Hex 'C40078D7')
    Reg $Dwm ColorPrevalence 0; Reg $Pers ColorPrevalence 0
    Reg $acc AccentColorMenu (Hex 'FFD77800'); Reg $acc StartColorMenu (Hex 'FFD77800')
}

Def 'look.files' { Reg $Adv HideFileExt 0; Reg $Adv Hidden 1 } { Reg $Adv HideFileExt 1; Reg $Adv Hidden 2 }
Def 'look.explorer' { Reg $Adv LaunchTo 1; Reg $Adv UseCompactMode 1 } { Reg $Adv LaunchTo 2; Reg $Adv UseCompactMode 0 }

Def 'look.menu' {
    $k = 'HKCU:\Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}\InprocServer32'
    New-Item -Path $k -Force | Out-Null
    Set-ItemProperty -Path $k -Name '(default)' -Value ''
} { Remove-Item -LiteralPath 'HKCU:\Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}' -Recurse -Force -ErrorAction SilentlyContinue }

Def 'look.taskbar' {
    foreach ($n in 'TaskbarAl', 'ShowTaskViewButton', 'TaskbarDa', 'TaskbarMn') { try { Reg $Adv $n 0 } catch {} }
    Reg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Search' SearchboxTaskbarMode 1
} {
    foreach ($n in 'TaskbarAl', 'ShowTaskViewButton', 'TaskbarDa', 'TaskbarMn') { try { Reg $Adv $n 1 } catch {} }
    Reg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Search' SearchboxTaskbarMode 2
}

Def 'look.desktop' {
    foreach ($g in $DesktopIcons) { Reg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\HideDesktopIcons\NewStartPanel' $g 0 }
} {
    foreach ($g in $DesktopIcons) { Reg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\HideDesktopIcons\NewStartPanel' $g 1 }
}

Def 'look.cleartype' { Reg $Desk FontSmoothing '2' 'String'; Reg $Desk FontSmoothingType 2 } { Reg $Desk FontSmoothingType 1 }

# Maintenance
Def 'tool.restore' { New-RestorePoint; Say 'restore point created' }
Def 'tool.reserved' { dism.exe /Online /Set-ReservedStorageState /State:Disabled 2>&1 | Out-Log } {
    dism.exe /Online /Set-ReservedStorageState /State:Enabled 2>&1 | Out-Log }
Def 'tool.dism' { dism.exe /Online /Cleanup-Image /StartComponentCleanup 2>&1 | Out-Log }
Def 'tool.repair' { dism.exe /Online /Cleanup-Image /RestoreHealth 2>&1 | Out-Log; sfc.exe /scannow 2>&1 | Out-Log }
Def 'tool.trim' {
    Get-Volume | Where-Object { $_.DriveType -eq 'Fixed' -and $_.DriveLetter } | ForEach-Object {
        Say "optimizing $($_.DriveLetter): ..."
        Optimize-Volume -DriveLetter $_.DriveLetter -Verbose 4>&1 | Out-Log
    }
}
Def 'tool.explorer' {
    Stop-Process -Name explorer -Force -ErrorAction SilentlyContinue
    Start-Sleep -Seconds 1
    if (-not (Get-Process explorer -ErrorAction SilentlyContinue)) { Start-Process explorer.exe }
}
Def 'tool.sysinfo' {
    Say ('OS  : ' + (Get-CimInstance Win32_OperatingSystem).Caption)
    Say ('CPU : ' + (Get-CimInstance Win32_Processor | Select-Object -First 1).Name.Trim())
    Say ('GPU : ' + ((Get-CimInstance Win32_VideoController | ForEach-Object Name) -join ' | '))
    Say ('RAM : ' + [math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB, 1) + ' GB')
    Get-PhysicalDisk | ForEach-Object { Say ('DISK: {0} [{1}] {2} GB' -f $_.FriendlyName, $_.MediaType, [math]::Round($_.Size / 1GB)) }
}

# Apps (winget)
foreach ($k in $Apps.Keys) {
    $wid = $Apps[$k]
    Def $k ([scriptblock]::Create("Winget 'install' '$wid'")) ([scriptblock]::Create("Winget 'uninstall' '$wid'"))
}

# ------------------------------------------------------------ run
if ($Restore) {
    Say '@@START|restore'
    try { New-RestorePoint; Say '@@OK|restore' } catch { Say ('@@FAIL|restore|' + $_.Exception.Message) }
}
foreach ($id in ($Ids -split ',' | Where-Object { $_ })) {
    Say "@@START|$id"
    $entry = $Tweaks[$id]
    if (-not $entry) { Say "@@FAIL|$id|unknown tweak"; continue }
    $sb = if ($Undo) { $entry.Undo } else { $entry.Apply }
    if (-not $sb) { Say "@@SKIP|$id|nothing to undo"; continue }
    try { & $sb; Say "@@OK|$id" }
    catch { Say ("@@FAIL|$id|" + ($_.Exception.Message -replace '[\r\n]+', ' ')) }
}
Say '@@DONE'
