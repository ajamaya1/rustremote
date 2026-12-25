# Builds LabCommander-<version>-x64.msi from the two programs, with nothing but
# what Windows has built in (Windows Installer and makecab). release.ps1 runs this.
#
# The package installs for all users into Program Files, adds a Start menu
# shortcut and an Installed apps entry, replaces older versions, and rolls back
# if something fails. Each user's vault (%APPDATA%\RustRemote) is never touched.
#
# The app was called RustRemote up to 0.6.9. The folder in Program Files and
# rustremote.exe keep that name: those versions start the new one from there
# after an update, and taskbar pins, firewall and App Control rules point there.
param([Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version, [string]$OutDir = (Split-Path $PSScriptRoot))
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$name = (Select-String -Path (Join-Path $root 'src\name.rs') -Pattern 'NAME: &str = "(\w+)"').Matches[0].Groups[1].Value
$msi = Join-Path $OutDir "$name-$Version-x64.msi"
$work = Join-Path ([IO.Path]::GetTempPath()) "rr-msi-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory $work | Out-Null
Remove-Item $msi -ErrorAction SilentlyContinue

# These identify the product across versions: never change them.
$upgradeCode = '{6C0B3F0E-5E0B-4C55-9C53-0D6A3E5B7A41}'
$files = @(
    @{ id = 'rustremote.exe'; short = 'RUSTREMO.EXE'; component = 'App'; guid = '{B1D6A1F4-3C1E-4B0E-8E55-62C1B0A7D9E2}' }
    @{ id = 'rustvnc.exe'; short = 'RUSTVNC.EXE'; component = 'VncTool'; guid = '{2F7C9D50-8A47-4D3B-9B1F-7E0C4D52A6B8}' }
)

try {
    # The programs, compressed. Names in the cabinet are the File table's keys.
    $ddf = @('.OPTION EXPLICIT', '.Set CabinetNameTemplate=app.cab', ".Set DiskDirectory1=$work", '.Set MaxDiskSize=0', '.Set Cabinet=on', '.Set Compress=on',
        '.Set CompressionType=LZX', '.Set CompressionMemory=21', ".Set RptFileName=$work\app.rpt", ".Set InfFileName=$work\app.inf")
    $ddf += $files | ForEach-Object { "`"$root\$($_.id)`" $($_.id)" }
    Set-Content "$work\app.ddf" $ddf -Encoding ascii
    & "$env:SystemRoot\System32\makecab.exe" /F "$work\app.ddf" | Out-Null
    if ($LASTEXITCODE) { throw 'makecab failed' }

    $installer = New-Object -ComObject WindowsInstaller.Installer
    function Invoke-Com($o, [string]$name, [object[]]$a = @(), [string]$kind = 'InvokeMethod') { 
        # PowerShell wraps values in its own objects, which COM doesn't accept.
        $plain = [object[]]@($a | ForEach-Object { if ($_ -is [psobject]) { $_.PSObject.BaseObject } else { $_ } })
        try { $r = $o.GetType().InvokeMember($name, $kind, $null, $o, $plain) } catch { throw "${name}: $($_.Exception.InnerException.Message)" }
        , $r
    }
    $db = (Invoke-Com $installer 'OpenDatabase' @($msi, 3)) # 3 = create
    function Invoke-Sql([string]$sql, $record = $null) {
        $v = (Invoke-Com $db 'OpenView' @($sql))
        try { if ($null -ne $record) { [void](Invoke-Com $v 'Execute' @($record)) } else { [void](Invoke-Com $v 'Execute') } } catch { throw "$sql : $_" }
        [void](Invoke-Com $v 'Close')
    }
    function Add-Row([string]$table, [System.Collections.Specialized.OrderedDictionary]$row) {
        $rec = (Invoke-Com $installer 'CreateRecord' @($row.Count))
        $i = 0
        foreach ($val in $row.Values) {
            $i++
            if ($val -is [IO.FileInfo]) { [void](Invoke-Com $rec 'SetStream' @($i, $val.FullName)) }
            elseif ($val -is [int]) { [void](Invoke-Com $rec 'IntegerData' @($i, $val) 'SetProperty') }
            elseif ($null -ne $val) { [void](Invoke-Com $rec 'StringData' @($i, [string]$val) 'SetProperty') }
        }
        $cols = ($row.Keys | ForEach-Object { "``$_``" }) -join ', '
        Invoke-Sql "INSERT INTO ``$table`` ($cols) VALUES ($((@('?') * $row.Count) -join ', '))" $rec
    }

    foreach ($t in @(
            '`Property` (`Property` CHAR(72) NOT NULL, `Value` LONGCHAR NOT NULL LOCALIZABLE PRIMARY KEY `Property`)'
            '`Directory` (`Directory` CHAR(72) NOT NULL, `Directory_Parent` CHAR(72), `DefaultDir` CHAR(255) NOT NULL LOCALIZABLE PRIMARY KEY `Directory`)'
            '`Component` (`Component` CHAR(72) NOT NULL, `ComponentId` CHAR(38), `Directory_` CHAR(72) NOT NULL, `Attributes` SHORT NOT NULL, `Condition` CHAR(255), `KeyPath` CHAR(72) PRIMARY KEY `Component`)'
            '`Feature` (`Feature` CHAR(38) NOT NULL, `Feature_Parent` CHAR(38), `Title` CHAR(64) LOCALIZABLE, `Description` CHAR(255) LOCALIZABLE, `Display` SHORT, `Level` SHORT NOT NULL, `Directory_` CHAR(72), `Attributes` SHORT NOT NULL PRIMARY KEY `Feature`)'
            '`FeatureComponents` (`Feature_` CHAR(38) NOT NULL, `Component_` CHAR(72) NOT NULL PRIMARY KEY `Feature_`, `Component_`)'
            '`File` (`File` CHAR(72) NOT NULL, `Component_` CHAR(72) NOT NULL, `FileName` CHAR(255) NOT NULL LOCALIZABLE, `FileSize` LONG NOT NULL, `Version` CHAR(72), `Language` CHAR(20), `Attributes` SHORT, `Sequence` LONG NOT NULL PRIMARY KEY `File`)'
            '`Media` (`DiskId` SHORT NOT NULL, `LastSequence` LONG NOT NULL, `DiskPrompt` CHAR(64) LOCALIZABLE, `Cabinet` CHAR(255), `VolumeLabel` CHAR(32), `Source` CHAR(72) PRIMARY KEY `DiskId`)'
            '`Icon` (`Name` CHAR(72) NOT NULL, `Data` OBJECT NOT NULL PRIMARY KEY `Name`)'
            '`Shortcut` (`Shortcut` CHAR(72) NOT NULL, `Directory_` CHAR(72) NOT NULL, `Name` CHAR(128) NOT NULL LOCALIZABLE, `Component_` CHAR(72) NOT NULL, `Target` CHAR(72) NOT NULL, `Arguments` CHAR(255), `Description` CHAR(255) LOCALIZABLE, `Hotkey` SHORT, `Icon_` CHAR(72), `IconIndex` SHORT, `ShowCmd` SHORT, `WkDir` CHAR(72) PRIMARY KEY `Shortcut`)'
            '`Upgrade` (`UpgradeCode` CHAR(38) NOT NULL, `VersionMin` CHAR(20), `VersionMax` CHAR(20), `Language` CHAR(255), `Attributes` LONG NOT NULL, `Remove` CHAR(255), `ActionProperty` CHAR(72) NOT NULL PRIMARY KEY `UpgradeCode`, `VersionMin`, `VersionMax`, `Language`, `Attributes`)'
            '`LaunchCondition` (`Condition` CHAR(255) NOT NULL, `Description` CHAR(255) NOT NULL LOCALIZABLE PRIMARY KEY `Condition`)'
            '`CustomAction` (`Action` CHAR(72) NOT NULL, `Type` SHORT NOT NULL, `Source` CHAR(72), `Target` CHAR(255) PRIMARY KEY `Action`)'
            '`InstallExecuteSequence` (`Action` CHAR(72) NOT NULL, `Condition` CHAR(255), `Sequence` SHORT PRIMARY KEY `Action`)'
            '`InstallUISequence` (`Action` CHAR(72) NOT NULL, `Condition` CHAR(255), `Sequence` SHORT PRIMARY KEY `Action`)'
            '`AdminExecuteSequence` (`Action` CHAR(72) NOT NULL, `Condition` CHAR(255), `Sequence` SHORT PRIMARY KEY `Action`)'
        )) { Invoke-Sql "CREATE TABLE $t" }

    ([ordered]@{
        ProductCode = "{$([guid]::NewGuid().ToString().ToUpper())}"; ProductName = $name; ProductVersion = $Version; ProductLanguage = '1033'
        Manufacturer = $name; UpgradeCode = $upgradeCode; ALLUSERS = '1'; ARPPRODUCTICON = 'app.ico'; ARPNOMODIFY = '1'
        ARPCOMMENTS = 'RDP, VNC, SSH and Windows 365 connections'; SecureCustomProperties = 'NEWERFOUND;OLDERFOUND'
        MSIRESTARTMANAGERCONTROL = 'DisableShutdown' # never closes someone's open sessions
    }).GetEnumerator() | ForEach-Object { Add-Row Property ([ordered]@{ Property = $_.Key; Value = $_.Value }) }

    Add-Row Directory ([ordered]@{ Directory = 'TARGETDIR'; Directory_Parent = $null; DefaultDir = 'SourceDir' })
    Add-Row Directory ([ordered]@{ Directory = 'ProgramFiles64Folder'; Directory_Parent = 'TARGETDIR'; DefaultDir = '.' })
    Add-Row Directory ([ordered]@{ Directory = 'INSTALLFOLDER'; Directory_Parent = 'ProgramFiles64Folder'; DefaultDir = 'RUSTREMO|RustRemote' })
    Add-Row Directory ([ordered]@{ Directory = 'ProgramMenuFolder'; Directory_Parent = 'TARGETDIR'; DefaultDir = '.' })
    Add-Row Feature ([ordered]@{ Feature = 'Main'; Title = $name; Display = 1; Level = 1; Directory_ = 'INSTALLFOLDER'; Attributes = 8 })
    $n = 0
    foreach ($f in $files) {
        $n++
        $info = Get-Item (Join-Path $root $f.id)
        $vi = $info.VersionInfo
        Add-Row Component ([ordered]@{ Component = $f.component; ComponentId = $f.guid; Directory_ = 'INSTALLFOLDER'; Attributes = 256; KeyPath = $f.id })
        Add-Row FeatureComponents ([ordered]@{ Feature_ = 'Main'; Component_ = $f.component })
        Add-Row File ([ordered]@{ File = $f.id; Component_ = $f.component; FileName = "$($f.short)|$($f.id)"; FileSize = [int]$info.Length
                Version = "$($vi.FileMajorPart).$($vi.FileMinorPart).$($vi.FileBuildPart).$($vi.FilePrivatePart)"; Language = '1033'; Attributes = 512; Sequence = $n })
    }
    Add-Row Media ([ordered]@{ DiskId = 1; LastSequence = $n; Cabinet = '#app.cab' })
    Add-Row _Streams ([ordered]@{ Name = 'app.cab'; Data = (Get-Item "$work\app.cab") })
    Add-Row Icon ([ordered]@{ Name = 'app.ico'; Data = (Get-Item "$root\assets\icon.ico") })
    Add-Row Shortcut ([ordered]@{ Shortcut = 'StartMenu'; Directory_ = 'ProgramMenuFolder'; Name = "$($name.Substring(0, 8).ToUpper())|$name"; Component_ = 'App'; Target = '[#rustremote.exe]'
            Description = 'RDP, VNC, SSH and Windows 365 connections'; Icon_ = 'app.ico'; IconIndex = 0; ShowCmd = 1; WkDir = 'INSTALLFOLDER' })
    # 256 + 512: the version limits are included, so the same version can be repaired by a rebuilt package.
    Add-Row Upgrade ([ordered]@{ UpgradeCode = $upgradeCode; VersionMin = '0.0.0'; VersionMax = $Version; Language = $null; Attributes = 768; ActionProperty = 'OLDERFOUND' })
    Add-Row Upgrade ([ordered]@{ UpgradeCode = $upgradeCode; VersionMin = $Version; VersionMax = $null; Language = $null; Attributes = 2; ActionProperty = 'NEWERFOUND' })
    Add-Row LaunchCondition ([ordered]@{ Condition = 'VersionNT64 AND VersionNT >= 603'; Description = "$name needs 64-bit Windows 10 or later." })
    Add-Row CustomAction ([ordered]@{ Action = 'NewerInstalled'; Type = 19; Source = $null; Target = "A newer version of $name is already installed." })

    $seq = { param($table, $rows) $rows.GetEnumerator() | ForEach-Object { Add-Row $table ([ordered]@{ Action = $_.Key; Condition = $(if ($_.Key -eq 'NewerInstalled') { 'NEWERFOUND AND NOT Installed' }); Sequence = [int]$_.Value }) } }
    & $seq InstallExecuteSequence ([ordered]@{ FindRelatedProducts = 25; NewerInstalled = 26; LaunchConditions = 100; ValidateProductID = 700; CostInitialize = 800; FileCost = 900; CostFinalize = 1000
            MigrateFeatureStates = 1200; InstallValidate = 1400; InstallInitialize = 1500; RemoveExistingProducts = 1510; ProcessComponents = 1600; UnpublishFeatures = 1800
            RemoveShortcuts = 3200; RemoveFiles = 3500; InstallFiles = 4000; CreateShortcuts = 4500; RegisterUser = 6000; RegisterProduct = 6100; PublishFeatures = 6300
            PublishProduct = 6400; InstallFinalize = 6600 })
    & $seq InstallUISequence ([ordered]@{ FindRelatedProducts = 25; NewerInstalled = 26; LaunchConditions = 100; ValidateProductID = 700; CostInitialize = 800; FileCost = 900; CostFinalize = 1000; MigrateFeatureStates = 1200; ExecuteAction = 1300 })
    & $seq AdminExecuteSequence ([ordered]@{ CostInitialize = 800; FileCost = 900; CostFinalize = 1000; InstallValidate = 1400; InstallInitialize = 1500; InstallAdminPackage = 3900; InstallFiles = 4000; InstallFinalize = 6600 })

    $si = (Invoke-Com $db 'SummaryInformation' @(20) 'GetProperty')
    $set = { param($id, $val) [void](Invoke-Com $si 'Property' @($id, $val) 'SetProperty') }
    & $set 1 1252
    & $set 2 'Installation Database'
    & $set 3 "$name $Version"
    & $set 4 $name
    & $set 5 'Installer'
    & $set 6 'Silent install: msiexec /i <this file> /qn'
    & $set 7 'x64;1033'
    & $set 9 "{$([guid]::NewGuid().ToString().ToUpper())}"
    & $set 14 500 # needs Windows Installer 5
    & $set 15 2   # compressed, long file names, asks for admin rights
    & $set 18 $name
    & $set 19 2
    [void](Invoke-Com $si 'Persist')
    [void](Invoke-Com $db 'Commit')
} finally {
    foreach ($o in $si, $db, $installer) { if ($null -ne $o) { [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($o) } }
    $si = $db = $installer = $null
    [GC]::Collect(); [GC]::WaitForPendingFinalizers()
    Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
}
"Built $(Split-Path $msi -Leaf) ($([math]::Round((Get-Item $msi).Length / 1MB, 1)) MB)"
