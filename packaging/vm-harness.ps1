# MyDLM fresh-VM acceptance harness.
# Installs into a per-user directory, runs parity checks, starts the engine,
# enqueues a download from a local HTTP probe through mydlm-protocol.exe,
# verifies bytes, then uninstalls and checks cleanup.
# Usage: powershell -NoProfile -ExecutionPolicy Bypass -File packaging\vm-harness.ps1 [-Dist <dir>] [-InstallDir <dir>] [-KeepInstalled] [-SkipUninstall]
param(
    [string]$Dist = '',
    [string]$InstallDir = '',
    [switch]$KeepInstalled,
    [switch]$SkipUninstall
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if ($Dist -eq '') { $Dist = Join-Path $root 'dist' }
if ($InstallDir -eq '') { $InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\MyDLM' }
$setup = Join-Path $Dist 'mydlm-setup.exe'
if (-not (Test-Path $setup)) { throw "missing $setup; run packaging\build.ps1 first" }

$work = Join-Path $env:TEMP ('mydlm-vm-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work | Out-Null
$dl = Join-Path $work 'downloads'
$st = Join-Path $work 'state'
New-Item -ItemType Directory -Path $dl, $st | Out-Null

$results = New-Object System.Collections.ArrayList
$engine = $null
$job = $null
$failed = $false

function Record([string]$name, [bool]$ok, [string]$detail) {
    [void]$results.Add([pscustomobject]@{ step = $name; ok = $ok; detail = $detail })
    if ($ok) { Write-Output "PASS $name" } else { Write-Output "FAIL $name :: $detail"; $script:failed = $true }
}

try {
    # 1. Install
    $out = & $setup install --source $Dist --install-dir $InstallDir --allow-overwrite 2>&1 | Out-String
    Record 'install' ($LASTEXITCODE -eq 0) $out.Trim()

    $installedSetup = Join-Path $InstallDir 'mydlm-setup.exe'
    $enginePath = Join-Path $InstallDir 'mydlm-engine.exe'
    $protocolPath = Join-Path $InstallDir 'mydlm-protocol.exe'
    $updaterPath = Join-Path $InstallDir 'mydlm-updater.exe'

    # 2. Verify files + registry
    $verifyOut = & $installedSetup verify --install-dir $InstallDir --json 2>&1 | Out-String
    Record 'verify' ($LASTEXITCODE -eq 0) $verifyOut.Trim()

    # 3. Parity checklist
    $parityOut = & $installedSetup parity --install-dir $InstallDir --json 2>&1 | Out-String
    Record 'parity' ($LASTEXITCODE -eq 0) $parityOut.Trim()

    # 4. Probe server on a loopback port
    $probe = Join-Path $work 'probe.bin'
    $data = New-Object byte[] 262144
    $rng = New-Object System.Random(20261219)
    $rng.NextBytes($data)
    [System.IO.File]::WriteAllBytes($probe, $data)
    $probeHash = (Get-FileHash -Algorithm SHA256 -Path $probe).Hash

    $port = 0
    for ($attempt = 0; $attempt -lt 20 -and $port -eq 0; $attempt++) {
        $cand = Get-Random -Minimum 20000 -Maximum 45000
        $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, $cand)
        try {
            $listener.Start()
            $port = $cand
        } catch {
            $port = 0
        } finally {
            try { $listener.Stop() } catch { }
        }
    }
    if ($port -eq 0) { throw 'could not find a free loopback port' }

    $job = Start-Job -ArgumentList $port, $probe -ScriptBlock {
        param($port, $probePath)
        $CRLF = [string][char]13 + [char]10
        $bytes = [System.IO.File]::ReadAllBytes($probePath)
        $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, $port)
        $listener.Start()
        $deadline = (Get-Date).AddSeconds(90)
        try {
            while ((Get-Date) -lt $deadline) {
                if (-not $listener.Pending()) { Start-Sleep -Milliseconds 25; continue }
                $client = $listener.AcceptTcpClient()
                try {
                    $stream = $client.GetStream()
                    $reader = New-Object System.IO.StreamReader($stream, [System.Text.Encoding]::ASCII, $false, 1024, $true)
                    $requestLine = $reader.ReadLine()
                    if ($null -eq $requestLine) { continue }
                    $parts = $requestLine.Split(' ')
                    $method = $parts[0]
                    $rangeStart = -1
                    $rangeEnd = -1
                    while ($true) {
                        $h = $reader.ReadLine()
                        if ([string]::IsNullOrEmpty($h)) { break }
                        if ($h -match '^Range:\s*bytes=(\d+)-(\d*)') {
                            $rangeStart = [int64]$Matches[1]
                            if ($Matches[2] -ne '') { $rangeEnd = [int64]$Matches[2] }
                        }
                    }
                    $total = $bytes.Length
                    $start = 0
                    $end = $total - 1
                    $status = '200 OK'
                    if ($rangeStart -ge 0) {
                        $start = $rangeStart
                        if ($rangeEnd -ge 0 -and $rangeEnd -lt $end) { $end = $rangeEnd }
                        $status = '206 Partial Content'
                    }
                    $len = $end - $start + 1
                    $head = 'HTTP/1.1 ' + $status + $CRLF
                    $head += 'Content-Type: application/octet-stream' + $CRLF
                    $head += 'Accept-Ranges: bytes' + $CRLF
                    $head += ('Content-Length: ' + $len) + $CRLF
                    if ($status -eq '206 Partial Content') {
                        $head += ('Content-Range: bytes ' + $start + '-' + $end + '/' + $total) + $CRLF
                    }
                    $head += 'Connection: close' + $CRLF + $CRLF
                    $headBytes = [System.Text.Encoding]::ASCII.GetBytes($head)
                    $stream.Write($headBytes, 0, $headBytes.Length)
                    if ($method -ne 'HEAD' -and $len -gt 0) {
                        $stream.Write($bytes, [int]$start, [int]$len)
                    }
                    $stream.Flush()
                } finally {
                    $client.Close()
                }
            }
        } finally {
            $listener.Stop()
        }
    }

    # 5. Start engine
    $engine = Start-Process -FilePath $enginePath -ArgumentList @('--download-dir', $dl, '--state-dir', $st) -PassThru -WindowStyle Hidden
    $ready = $false
    for ($i = 0; $i -lt 60; $i++) {
        $pipe = [System.IO.Pipes.NamedPipeClientStream]::new('.', 'mydlm-engine', [System.IO.Pipes.PipeDirection]::InOut)
        try {
            $pipe.Connect(100)
            $ready = $true
            $pipe.Dispose()
            break
        } catch {
            $pipe.Dispose()
            Start-Sleep -Milliseconds 100
        }
    }
    Record 'engine-start' $ready ('pid=' + $engine.Id + ' pipe=mydlm-engine')

    Start-Sleep -Milliseconds 500

    # 6. Enqueue through protocol handler
    $url = 'http://127.0.0.1:' + $port + '/probe.bin'
    $protoOut = & $protocolPath $url 2>&1 | Out-String
    Record 'enqueue-protocol' ($LASTEXITCODE -eq 0 -and $protoOut -match '"ok":\s*true') $protoOut.Trim()

    # 7. Wait for downloaded bytes
    $destFile = Join-Path $dl 'probe.bin'
    $done = $false
    $deadline = (Get-Date).AddSeconds(45)
    while ((Get-Date) -lt $deadline) {
        if (Test-Path $destFile) {
            try {
                $got = (Get-FileHash -Algorithm SHA256 -Path $destFile).Hash
                if ($got -eq $probeHash) { $done = $true; break }
            } catch { }
        }
        Start-Sleep -Milliseconds 250
    }
    $actualHash = if (Test-Path $destFile) { (Get-FileHash -Algorithm SHA256 -Path $destFile).Hash } else { 'missing' }
    Record 'download-bytes' $done ('sha256 expected=' + $probeHash + ' actual=' + $actualHash)

    # 8. Update checker smoke (CLI present)
    Record 'updater-present' (Test-Path $updaterPath) ('updater binary at ' + $updaterPath)

    # 9. Uninstall + clean check
    if (-not $SkipUninstall) {
        if ($engine -and -not $engine.HasExited) { Stop-Process -Id $engine.Id -Force -ErrorAction SilentlyContinue }
        Start-Sleep -Milliseconds 300
        $unOut = & $installedSetup uninstall --install-dir $InstallDir 2>&1 | Out-String
        $clean = -not (Test-Path $InstallDir)
        Record 'uninstall' (($LASTEXITCODE -eq 0) -and $clean) $unOut.Trim()
        $post = & $setup verify --install-dir $InstallDir --json 2>&1 | Out-String
        Record 'post-uninstall-clean' ($LASTEXITCODE -ne 0) $post.Trim()
    } elseif ($KeepInstalled) {
        Write-Output ('kept installed at ' + $InstallDir)
    }
} catch {
    Record 'harness-exception' $false ($_ | Out-String)
} finally {
    if ($job) {
        Stop-Job -Job $job -ErrorAction SilentlyContinue
        Remove-Job -Job $job -Force -ErrorAction SilentlyContinue
    }
    if ($engine -and -not $engine.HasExited -and -not $KeepInstalled) {
        Stop-Process -Id $engine.Id -Force -ErrorAction SilentlyContinue
    }
    if (Test-Path $work) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }
}

$summary = [pscustomobject]@{
    product = 'MyDLM'
    passed  = (-not $failed)
    steps   = $results
}
$summary | ConvertTo-Json -Depth 6
if ($failed) { exit 1 }
exit 0
