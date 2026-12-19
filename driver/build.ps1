# Build MyDLM kernel drivers (x64 Release).
# Works with an installed WDK 10.0.26100.0 or self-provisions the matching
# Microsoft.Windows.WDK.x64 NuGet package into LOCALAPPDATA (no WDK setup needed).
# Needs Visual Studio C++ build tools (cl/link) and the Windows 10/11 SDK.
param(
    [ValidateSet('wfp', 'tdi', 'all')]
    [string]$Driver = 'all',
    [string]$WdkVersion = '10.0.26100.6584',
    [string]$WdkRoot = ''
)
$ErrorActionPreference = 'Stop'

$sdkVersion = '10.0.26100.0'
$sdkRoot = 'C:\Program Files (x86)\Windows Kits\10'
if (-not (Test-Path (Join-Path $sdkRoot "Include\$sdkVersion\um\windows.h"))) {
    throw "Windows SDK $sdkVersion not found under $sdkRoot"
}

$vswhere = 'C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe'
if (-not (Test-Path $vswhere)) { throw 'vswhere.exe not found. Install Visual Studio C++ build tools.' }
$vs = & $vswhere -latest -products * -property installationPath 2>$null | Select-Object -First 1
if (-not $vs) { throw 'Visual Studio installation not found.' }
$vcvars = Join-Path $vs 'VC\Auxiliary\Build\vcvarsall.bat'
if (-not (Test-Path $vcvars)) { throw "vcvarsall.bat not found under $vs" }

function Resolve-Wdk {
    param([string]$Root)
    $candidates = @()
    if ($Root) { $candidates += $Root }
    $candidates += (Join-Path $env:LOCALAPPDATA "MyDLM\wdk\$WdkVersion\c")
    $candidates += $sdkRoot
    foreach ($cand in $candidates) {
        if (Test-Path (Join-Path $cand "Include\$sdkVersion\km\wdm.h")) {
            $inf2cat = Get-ChildItem (Join-Path $cand 'bin') -Recurse -Filter Inf2Cat.exe -ErrorAction SilentlyContinue |
                Select-Object -First 1 -ExpandProperty FullName
            if (-not $inf2cat) {
                $inf2cat = Get-ChildItem (Join-Path $sdkRoot 'bin') -Recurse -Filter Inf2Cat.exe -ErrorAction SilentlyContinue |
                    Select-Object -First 1 -ExpandProperty FullName
            }
            if ($inf2cat) {
                return @{
                    Include = (Join-Path $cand 'Include')
                    Lib = (Join-Path $cand "Lib\$sdkVersion\km\x64")
                    Inf2Cat = $inf2cat
                }
            }
        }
    }
    return $null
}

$wdk = Resolve-Wdk -Root $WdkRoot
if (-not $wdk) {
    Write-Host "WDK $WdkVersion not installed; fetching Microsoft.Windows.WDK.x64 from NuGet..."
    $pkgDir = Join-Path $env:LOCALAPPDATA "MyDLM\wdk\$WdkVersion"
    $cDir = Join-Path $pkgDir 'c'
    $nupkg = Join-Path $env:TEMP "mydlm-wdk-$WdkVersion.nupkg"
    $url = "https://api.nuget.org/v3-flatcontainer/microsoft.windows.wdk.x64/$WdkVersion/microsoft.windows.wdk.x64.$WdkVersion.nupkg"
    if (-not (Test-Path $nupkg) -or (Get-Item $nupkg).Length -lt 100MB) {
        & curl.exe -L -sS --retry 3 --retry-all-errors --connect-timeout 30 -o $nupkg $url
        if ($LASTEXITCODE -ne 0) { throw "WDK download failed (exit $LASTEXITCODE)" }
    }
    $zip = Join-Path $env:TEMP "mydlm-wdk-$WdkVersion.zip"
    Copy-Item $nupkg $zip -Force
    $extract = Join-Path $env:TEMP "mydlm-wdk-$WdkVersion-extract"
    if (Test-Path $extract) { Remove-Item $extract -Recurse -Force }
    Expand-Archive -Path $zip -DestinationPath $extract -Force
    New-Item -ItemType Directory -Force -Path $pkgDir | Out-Null
    if (Test-Path $cDir) { Remove-Item $cDir -Recurse -Force }
    Move-Item (Join-Path $extract 'c') $cDir
    $wdk = Resolve-Wdk -Root ''
    if (-not $wdk) { throw 'WDK package extracted but km headers/Inf2Cat not found.' }
}

$projects = switch ($Driver) {
    'wfp' { @('wfp') }
    'tdi' { @('tdi') }
    default { @('wfp', 'tdi') }
}

$objRoot = Join-Path $env:TEMP ("mydlm-drv-obj-" + $PID)
New-Item -ItemType Directory -Force -Path $objRoot | Out-Null

$clFlags = 'cl /nologo /c /W4 /wd4201 /wd4324 /O2 /GS- /kernel /D_AMD64_ /DAMD64 /DWIN64 /D_WIN64 /DNT /D_KERNEL /D_WDM_DRIVER /DNDIS630=1 /DNDIS_WDM=1'
$includes = '/I"' + (Join-Path $wdk.Include ($sdkVersion + '\km')) + '" /I"' + (Join-Path $sdkRoot "Include\$sdkVersion\um") + '" /I"' + (Join-Path $sdkRoot "Include\$sdkVersion\shared") + '" /I"' + (Join-Path $sdkRoot "Include\$sdkVersion\ucrt") + '" /I"' + $PSScriptRoot + '\common"'
$libPaths = '/LIBPATH:"' + $wdk.Lib + '" /LIBPATH:"' + (Join-Path $sdkRoot "Lib\$sdkVersion\km\x64") + '" /LIBPATH:"' + (Join-Path $sdkRoot "Lib\$sdkVersion\um\x64") + '" /LIBPATH:"' + (Join-Path $sdkRoot "Lib\$sdkVersion\ucrt\x64") + '"'
$libs = '"' + (Join-Path $wdk.Lib 'ntoskrnl.lib') + '" "' + (Join-Path $wdk.Lib 'hal.lib') + '" "' + (Join-Path $wdk.Lib 'wdm.lib') + '" "' + (Join-Path $wdk.Lib 'wdmsec.lib') + '" "' + (Join-Path $wdk.Lib 'fwpkclnt.lib') + '" "' + (Join-Path $wdk.Lib 'tdi.lib') + '"'

foreach ($d in $projects) {
    $projDir = Join-Path $PSScriptRoot $d
    $base = "mydlm_$d"
    $src = Join-Path $projDir "$base.c"
    $obj = Join-Path $objRoot "$base.obj"
    $outDir = Join-Path $projDir 'bin\x64\Release'
    New-Item -ItemType Directory -Force -Path $outDir | Out-Null
    $sys = Join-Path $outDir "$base.sys"
    $inf = Join-Path $outDir "$base.inf"
    $cat = Join-Path $outDir "$base.cat"

    Write-Host "==> compiling $d"
    $cmd = '"' + $vcvars + '" x64 >nul && ' + $clFlags + ' ' + $includes + ' /Fo"' + $obj + '" "' + $src + '" 2>&1'
    $bat = Join-Path $objRoot "compile-$d.cmd"
    Set-Content -Path $bat -Value $cmd -Encoding ASCII
    & cmd.exe /c $bat
    if ($LASTEXITCODE -ne 0) { throw "compile failed: $d" }

    Write-Host "==> linking $d"
    $cmd = '"' + $vcvars + '" x64 >nul && link /nologo /DRIVER /SUBSYSTEM:NATIVE /ENTRY:DriverEntry /NODEFAULTLIB ' + $libPaths + ' /OUT:"' + $sys + '" "' + $obj + '" ' + $libs + ' 2>&1'
    $bat = Join-Path $objRoot "link-$d.cmd"
    Set-Content -Path $bat -Value $cmd -Encoding ASCII
    & cmd.exe /c $bat
    if ($LASTEXITCODE -ne 0) { throw "link failed: $d" }

    Copy-Item (Join-Path $projDir "$base.inf") $inf -Force
    Remove-Item $cat -ErrorAction SilentlyContinue
    Write-Host "==> cataloging $d"
    & $wdk.Inf2Cat /driver:$outDir /os:10_X64 | Out-Null
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path $cat)) { throw "Inf2Cat failed: $d (exit $LASTEXITCODE)" }
    Write-Host ("built " + $sys + " (" + (Get-Item $sys).Length + " bytes), " + $cat)
}

Remove-Item $objRoot -Recurse -Force -ErrorAction SilentlyContinue
Write-Host 'drivers built under driver\wfp\bin\x64\Release and driver\tdi\bin\x64\Release'
