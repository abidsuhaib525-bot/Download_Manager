# Test-sign built MyDLM drivers for a VM. Run in an elevated prompt on the VM.
# Creates (once) a self-signed test certificate, signs the .sys/.cat, trusts the
# cert, and enables test signing (reboot required for bcdedit change to apply).
param(
    [string]$CertSubject = 'CN=MyDLM Test Signing',
    [switch]$SkipTestSigning
)
$ErrorActionPreference = 'Stop'

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $isAdmin) { throw 'Run elevated on the test VM.' }

$signtool = Get-ChildItem 'C:\Program Files (x86)\Windows Kits\10\bin' -Recurse -Filter signtool.exe |
    Where-Object FullName -match '\\x64\\' | Select-Object -First 1 -ExpandProperty FullName
if (-not $signtool) { throw 'signtool.exe not found (Windows SDK).' }

$cert = Get-ChildItem Cert:\CurrentUser\My | Where-Object { $_.Subject -eq $CertSubject -and $_.HasPrivateKey } |
    Select-Object -First 1
if (-not $cert) {
    $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $CertSubject -CertStoreLocation Cert:\CurrentUser\My -KeyExportPolicy Exportable -KeyUsage DigitalSignature -KeyLength 2048 -HashAlgorithm SHA256 -NotAfter (Get-Date).AddYears(3)
}
$cerPath = Join-Path $env:TEMP 'mydlm-test-signing.cer'
Export-Certificate -Cert $cert -FilePath $cerPath -Force | Out-Null
Import-Certificate -CertStoreLocation Cert:\LocalMachine\Root -FilePath $cerPath | Out-Null
Import-Certificate -CertStoreLocation Cert:\LocalMachine\TrustedPublisher -FilePath $cerPath | Out-Null

$targets = Get-ChildItem $PSScriptRoot -Recurse -Include mydlm_wfp.sys, mydlm_wfp.cat, mydlm_tdi.sys, mydlm_tdi.cat -ErrorAction SilentlyContinue |
    Where-Object FullName -notmatch '\\obj\\'
if (-not $targets) { throw 'No built driver files found. Run driver\build.ps1 first.' }

foreach ($f in $targets) {
    & $signtool sign /fd SHA256 /v /s My /sha1 $cert.Thumbprint $f.FullName
    if ($LASTEXITCODE -ne 0) { throw "signing failed: $($f.FullName)" }
}

if (-not $SkipTestSigning) {
    bcdedit /set testsigning on | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'bcdedit /set testsigning on failed' }
    Write-Host 'Test signing enabled. Reboot the VM before loading the drivers.'
}
