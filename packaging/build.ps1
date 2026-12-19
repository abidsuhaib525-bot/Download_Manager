# MyDLM release build + dist staging + optional single-EXE (IExpress) bundle.
# Usage: powershell -NoProfile -ExecutionPolicy Bypass -File packaging\build.ps1 [-Bundle] [-SkipBuild]
param(
    [switch]$Bundle,
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    $version = '1.0.0'
    if (-not $SkipBuild) {
        cargo build --release -p mydlm-app -p mydlm-engine -p mydlm-host -p mydlm-broker -p mydlm-bridge -p mydlm-shellext -p mydlm-setup -p mydlm-updater
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed: $LASTEXITCODE" }
    }

    $release = Join-Path $root 'target\release'
    $dist = Join-Path $root 'dist'
    if (Test-Path $dist) { Remove-Item $dist -Recurse -Force }
    New-Item -ItemType Directory -Path $dist | Out-Null

    $bins = @(
        'mydlm-app.exe',
        'mydlm-engine.exe',
        'mydlm-host.exe',
        'mydlm-broker.exe',
        'mydlm-protocol.exe',
        'mydlm_shellext.dll',
        'mydlm_bridge.dll',
        'mydlm-setup.exe',
        'mydlm-updater.exe'
    )
    foreach ($b in $bins) {
        $src = Join-Path $release $b
        if (-not (Test-Path $src)) { throw "missing release artifact: $src" }
        Copy-Item $src (Join-Path $dist $b) -Force
    }

    foreach ($pair in @(@('extension', 'extensions\chrome'), @('extension-firefox', 'extensions\firefox'))) {
        $from = Join-Path $root $pair[0]
        $to = Join-Path $dist $pair[1]
        New-Item -ItemType Directory -Path $to -Force | Out-Null
        # Recurse so shared/ helpers (shared/links.js, shared/quality.js) get staged too;
        # Chrome refuses the unpacked extension if a manifest-referenced file is missing.
        Get-ChildItem $from -Recurse -File |
            Where-Object { $_.Name -ne 'README.md' -and $_.FullName -notmatch '\\tests\\' } |
            ForEach-Object {
                $rel = $_.FullName.Substring($from.Length).TrimStart('\\')
                $destPath = Join-Path $to $rel
                New-Item -ItemType Directory -Path (Split-Path $destPath) -Force | Out-Null
                Copy-Item $_.FullName $destPath -Force
            }
    }

    # Signed CRX for auto-install into Chrome/Edge (same key as manifest -> stable id).
    python (Join-Path $PSScriptRoot 'pack_extension.py') --out (Join-Path $dist 'mydlm-chrome.crx')
    if ($LASTEXITCODE -ne 0) { throw "extension CRX pack failed: $LASTEXITCODE" }

    $distInfo = [ordered]@{
        product = 'MyDLM'
        version = $version
        built   = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
        files   = (Get-ChildItem $dist -Recurse -File | Measure-Object).Count
    }
    $distInfo | ConvertTo-Json | Set-Content (Join-Path $dist 'build.json') -Encoding UTF8
    Write-Output "dist staged: $dist ($($distInfo.files) files)"

    if ($Bundle) {
        $bundleDir = Join-Path $PSScriptRoot 'bundle'
        if (Test-Path $bundleDir) { Remove-Item $bundleDir -Recurse -Force }
        New-Item -ItemType Directory -Path $bundleDir | Out-Null

        $zip = Join-Path $bundleDir 'payload.zip'
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [System.IO.Compression.ZipFile]::CreateFromDirectory(
            $dist, $zip, [System.IO.Compression.CompressionLevel]::Optimal, $false)
        Copy-Item (Join-Path $dist 'mydlm-setup.exe') (Join-Path $bundleDir 'mydlm-setup.exe') -Force
        Copy-Item (Join-Path $PSScriptRoot 'install.cmd') (Join-Path $bundleDir 'install.cmd') -Force
        Copy-Item (Join-Path $PSScriptRoot 'uninstall.cmd') (Join-Path $bundleDir 'uninstall.cmd') -Force

        $target = Join-Path $PSScriptRoot 'MyDLM-Setup.exe'
        $fso = New-Object -ComObject Scripting.FileSystemObject
        $shortBundle = $fso.GetFolder($bundleDir).ShortPath
        $shortTarget = $fso.GetFolder($PSScriptRoot).ShortPath + '\MyDLM-Setup.exe'
        $sedPath = Join-Path $shortBundle 'setup.sed'
        $sed = @"
[Version]
Class=IEXPRESS
SEDVersion=3
[Options]
PackagePurpose=InstallApp
ShowInstallProgramWindow=1
HideExtractAnimation=0
UseLongFileName=1
InsideCompressed=0
CAB_FixedSize=0
CAB_ResvCodeSigning=0
RebootMode=N
InstallPrompt=%InstallPrompt%
DisplayLicense=%DisplayLicense%
FinishMessage=%FinishMessage%
TargetName=%TargetName%
FriendlyName=%FriendlyName%
AppLaunched=%AppLaunched%
PostInstallCmd=%PostInstallCmd%
AdminQuietInstCmd=%AdminQuietInstCmd%
UserQuietInstCmd=%UserQuietInstCmd%
SourceFiles=SourceFiles
[Strings]
InstallPrompt=
DisplayLicense=
FinishMessage=MyDLM installed.
TargetName=$shortTarget
FriendlyName=MyDLM Setup $version
AppLaunched=cmd.exe /c install.cmd
PostInstallCmd=<None>
AdminQuietInstCmd=cmd.exe /c install.cmd
UserQuietInstCmd=cmd.exe /c install.cmd
FILE0="mydlm-setup.exe"
FILE1="payload.zip"
FILE2="install.cmd"
FILE3="uninstall.cmd"
[SourceFiles]
SourceFiles0=$shortBundle\
[SourceFiles0]
%FILE0%=
%FILE1%=
%FILE2%=
%FILE3%=
"@
        $sed = [regex]::Replace($sed, "\r?\n", "`r`n")
        [System.IO.File]::WriteAllText($sedPath, $sed, [System.Text.Encoding]::ASCII)
        $iexpress = Join-Path $env:SystemRoot 'System32\iexpress.exe'
        if (Test-Path $iexpress) {
            $p = Start-Process -FilePath $iexpress -ArgumentList @('/N', '/Q', $sedPath) -Wait -PassThru -NoNewWindow
            if ($p.ExitCode -ne 0) { throw "iexpress failed: $($p.ExitCode)" }
            if (-not (Test-Path $target)) { throw "bundle missing: $target" }
            Write-Output "bundle: $target"
        } else {
            Write-Output "iexpress not found; bundle staged in $bundleDir (run on a Windows host to emit EXE)"
        }
    }
} finally {
    Pop-Location
}
