# Authenticode signing hook for MyDLM artifacts.
# Usage:
#   powershell -File packaging\sign.ps1 -Dir dist -Pfx cert.pfx -PfxPassword secret
#   powershell -File packaging\sign.ps1 -Dir dist -Thumbprint ABC123...
#   powershell -File packaging\sign.ps1 -Dir dist -TestCert
param(
    [string]$Dir = 'dist',
    [string]$Pfx = '',
    [string]$PfxPassword = '',
    [string]$Thumbprint = '',
    [string]$Timestamp = 'http://timestamp.digicert.com',
    [switch]$TestCert,
    [switch]$VerifyOnly
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not [System.IO.Path]::IsPathRooted($Dir)) { $Dir = Join-Path $root $Dir }
$setup = Join-Path $Dir 'mydlm-setup.exe'
if (-not (Test-Path $setup)) { throw "missing $setup (run packaging\build.ps1 first)" }

$signtool = Get-Command signtool.exe -ErrorAction SilentlyContinue
if (-not $signtool) {
    $cand = Get-ChildItem 'C:\Program Files (x86)\Windows Kits\10\bin' -Recurse -Filter signtool.exe -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match '\\x64\\' } |
        Sort-Object FullName -Descending |
        Select-Object -First 1
    if ($cand) { $signtool = $cand.FullName }
}
if ($signtool -and $signtool -isnot [string]) { $signtool = $signtool.Source }

if ($TestCert) {
    $subject = 'CN=MyDLM Local Test Signing'
    $cert = Get-ChildItem Cert:\CurrentUser\My |
        Where-Object { $_.Subject -eq $subject } | Select-Object -First 1
    if (-not $cert) {
        $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $subject -CertStoreLocation Cert:\CurrentUser\My -KeyUsage DigitalSignature -NotAfter (Get-Date).AddYears(2)
    }
    $Thumbprint = $cert.Thumbprint
    foreach ($storeName in @('TrustedPublisher', 'Root')) {
        $store = New-Object System.Security.Cryptography.X509Certificates.X509Store($storeName, 'CurrentUser')
        $store.Open('ReadWrite')
        if (-not ($store.Certificates | Where-Object { $_.Thumbprint -eq $Thumbprint })) {
            $store.Add([System.Security.Cryptography.X509Certificates.X509Certificate2]::new($cert.RawData))
        }
        $store.Close()
    }
    Write-Output "test cert thumbprint: $Thumbprint"
}

$targets = @('mydlm-app.exe','mydlm-engine.exe','mydlm-host.exe','mydlm-broker.exe','mydlm-protocol.exe',
             'mydlm_shellext.dll','mydlm_bridge.dll','mydlm-setup.exe','mydlm-updater.exe')
$failed = 0
foreach ($name in $targets) {
    $path = Join-Path $Dir $name
    if (-not (Test-Path $path)) { Write-Output "skip missing: $name"; continue }
    $kind = if ($name.EndsWith('.dll')) { 'dll' } else { 'exe' }
    if ($VerifyOnly) {
        $argJson = & $setup verify-args --path $path --kind $kind
    } elseif ($Pfx -ne '') {
        $argJson = & $setup sign-args --path $path --kind $kind --pfx $Pfx --timestamp $Timestamp
    } elseif ($Thumbprint -ne '') {
        $argJson = & $setup sign-args --path $path --kind $kind --thumbprint $Thumbprint --timestamp $Timestamp
    } else {
        Write-Output "no signing credential supplied; args preview:"
        $argJson = & $setup sign-args --path $path --kind $kind --timestamp $Timestamp
        Write-Output "  $argJson"
        continue
    }
    if (-not $signtool) {
        Write-Output "signtool.exe not found; would run: $argJson"
        continue
    }
    $argsList = @($argJson | ConvertFrom-Json)
    if ($VerifyOnly) {
        & $signtool @argsList
        if ($LASTEXITCODE -ne 0) { $failed++ }
    } else {
        if ($Pfx -ne '' -and $PfxPassword -ne '') {
            $idx = [Array]::IndexOf($argsList, $Pfx) + 1
            $argsList = @($argsList[0..($idx-1)] + @('/p', $PfxPassword) + $argsList[$idx..($argsList.Count-1)])
        }
        & $signtool @argsList
        if ($LASTEXITCODE -ne 0) { $failed++ }
    }
}
if ($failed -gt 0) { throw "$failed artifact(s) failed signing/verification" }
Write-Output 'signing hook complete'
