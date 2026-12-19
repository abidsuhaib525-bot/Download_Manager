# Build the MyDLM automation type library (mydlm_com.tlb) with MIDL.
# Requires the Windows SDK (midl.exe) and MSVC cl.exe for preprocessing.
$ErrorActionPreference = 'Stop'

$midl = Get-ChildItem 'C:\Program Files (x86)\Windows Kits\10\bin' -Recurse -Filter midl.exe |
    Where-Object FullName -match '\\x64\\' | Select-Object -First 1 -ExpandProperty FullName
if (-not $midl) { throw 'midl.exe not found (Windows SDK).' }

$cl = Get-ChildItem 'C:\Program Files\Microsoft Visual Studio' -Recurse -Filter cl.exe -ErrorAction SilentlyContinue |
    Where-Object FullName -match 'Hostx64\\x64' | Select-Object -First 1 -ExpandProperty FullName
if (-not $cl) { throw 'cl.exe not found (Visual Studio C++ toolset).' }
$env:PATH = (Split-Path $cl -Parent) + ';' + $env:PATH

$verDir = Split-Path (Split-Path $midl -Parent) -Parent
$ver = Split-Path $verDir -Leaf
$incRoot = Join-Path 'C:\Program Files (x86)\Windows Kits\10\Include' $ver
if (-not (Test-Path (Join-Path $incRoot 'um\oaidl.idl'))) {
    throw "SDK headers not found under $incRoot"
}

$idlDir = Join-Path $PSScriptRoot 'idl'
Push-Location $idlDir
try {
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    & $midl /nologo /win64 /I (Join-Path $incRoot 'um') /I (Join-Path $incRoot 'shared') /tlb mydlm_com.tlb /out . mydlm_com.idl 2>&1 | Out-Host
    $code = $LASTEXITCODE
    $ErrorActionPreference = $prev
    if ($code -ne 0) { throw "midl failed with exit code $code" }
} finally {
    Pop-Location
}
Get-Item (Join-Path $idlDir 'mydlm_com.tlb') | Select-Object FullName, Length
