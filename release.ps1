# Builds a release: tests, build, known-vulnerability check, parts list, hashes.
# Usage: .\release.ps1 [-TargetDir C:\build\rustremote] [-SignThumbprint <certificate>]
# With -SignThumbprint, the programs and the installer are signed with that code
# signing certificate from your certificate store (needs the Windows SDK).
# The vulnerability check sends only public package names and versions to osv.dev.
# -SkipHardwareTests (for a PC without them): tests that need a graphics card
# or the Windows Remote Desktop control skip themselves.
param([string]$TargetDir = "C:\build\rustremote", [string]$SignThumbprint = "", [switch]$SkipHardwareTests)
$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot
$env:CARGO_TARGET_DIR = $TargetDir
if ($SkipHardwareTests) { $env:SKIP_HARDWARE_TESTS = "1" }
$cargo = (Get-Command cargo -ErrorAction SilentlyContinue)?.Source ?? "$env:USERPROFILE\.cargo\bin\cargo.exe"

# An installer left from an earlier run must not pass for this one if it fails.
Remove-Item LabCommander-*-x64.msi, RustRemote-*-x64.msi -ErrorAction SilentlyContinue

function Invoke-Cargo { & $cargo @args; if ($LASTEXITCODE) { throw "cargo $args failed" } }
Invoke-Cargo test --release --locked
Invoke-Cargo build --release --locked

# Only what ends up in the Windows programs, not packages for other systems.
$tree = & $cargo tree --locked --target x86_64-pc-windows-msvc -e normal --prefix none --format "{p}|{l}"
if ($LASTEXITCODE) { throw "cargo tree failed" }
$parts = $tree | ForEach-Object {
    if ($_ -match '^(\S+) v(\S+)( \(proc-macro\))?\|([^(]*)') {
        [pscustomobject]@{ name = $Matches[1]; version = $Matches[2]; license = $Matches[4].Trim() }
    }
} | Where-Object name -ne "rustremote" | Sort-Object name, version -Unique

# An empty list or a short answer would otherwise pass as "nothing vulnerable".
if (-not $parts) { throw "no packages found in cargo tree's output" }
$bad = 0
$body = @{ queries = @($parts | ForEach-Object { @{ package = @{ name = $_.name; ecosystem = "crates.io" }; version = $_.version } }) } | ConvertTo-Json -Depth 5
$res = Invoke-RestMethod "https://api.osv.dev/v1/querybatch" -Method Post -Body $body -ContentType "application/json"
if (@($res.results).Count -ne @($parts).Count) { throw "osv.dev didn't answer for every package" }
for ($i = 0; $i -lt $parts.Count; $i++) {
    foreach ($v in $res.results[$i].vulns) {
        $d = Invoke-RestMethod "https://api.osv.dev/v1/vulns/$($v.id)"
        $info = $d.affected[0].database_specific.informational
        if (-not $info) { $bad++ }
        "{0}: {1} {2}: {3} {4}" -f ($info ?? "VULNERABLE"), $parts[$i].name, $parts[$i].version, $v.id, $d.summary
    }
}
"$($parts.Count) packages checked, $bad with known vulnerabilities"

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
[ordered]@{
    bomFormat = "CycloneDX"; specVersion = "1.5"; version = 1
    metadata = @{ timestamp = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ"); component = @{ type = "application"; name = "rustremote"; version = $version } }
    components = @($parts | ForEach-Object {
        [ordered]@{ type = "library"; name = $_.name; version = $_.version; purl = "pkg:cargo/$($_.name)@$($_.version)"
            licenses = @(@{ expression = ($_.license -replace '/', ' OR ') }) }
    })
} | ConvertTo-Json -Depth 8 | Set-Content sbom.cdx.json

if ($bad) { throw "Known vulnerabilities found: update the packages above first (cargo update)." }
foreach ($exe in "rustremote.exe", "rustvnc.exe") { Copy-Item "$TargetDir\release\$exe" . -Force }
function Add-Signature([string[]]$files) {
    if (-not $SignThumbprint) { return }
    $tool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" | Sort-Object FullName | Select-Object -Last 1
    & $tool.FullName sign /sha1 $SignThumbprint /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 @files
    if ($LASTEXITCODE) { throw "signing failed" }
}
Add-Signature rustremote.exe, rustvnc.exe
& "$PSScriptRoot\deploy\build-msi.ps1" -Version $version
$msi = "LabCommander-$version-x64.msi"
Add-Signature $msi
# Versions up to 0.6.9 only find an update under the app's old name.
$old = "RustRemote-$version-x64.msi"
Copy-Item $msi $old
Get-FileHash $msi, $old, rustremote.exe, rustvnc.exe, sbom.cdx.json -Algorithm SHA256 |
    ForEach-Object { "$($_.Hash.ToLower())  $(Split-Path $_.Path -Leaf)" } | Set-Content SHA256SUMS.txt
"Release ready: $msi, $old, rustremote.exe, rustvnc.exe, sbom.cdx.json, SHA256SUMS.txt"
