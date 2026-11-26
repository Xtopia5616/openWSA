$M0BootPattern = '^\[\s*\d+\.\d+\]\s+init: processing action \(sys\.boot_completed=1\) from '

function New-M0RunDirectory([string]$Base) {
    $name = '{0:yyyyMMdd-HHmmss}-{1}' -f [DateTime]::Now, ([guid]::NewGuid().ToString('N'))
    (New-Item -ItemType Directory -Path (Join-Path $Base $name)).FullName
}

function ConvertTo-M0ArgumentLine([string[]]$Arguments) {
    ($Arguments | ForEach-Object {
        '"' + ($_ -replace '(\\*)"', '$1$1\"' -replace '(\\+)$', '$1$1') + '"'
    }) -join ' '
}

function Start-M0Process([string]$File, [string[]]$Arguments, [string]$Prefix, [switch]$Hidden,
                         [string]$WorkingDirectory) {
    $options = @{
        FilePath = $File
        RedirectStandardOutput = "$Prefix.out.log"
        RedirectStandardError = "$Prefix.err.log"
        PassThru = $true
    }
    if ($Arguments.Count) { $options.ArgumentList = ConvertTo-M0ArgumentLine $Arguments }
    if ($WorkingDirectory) { $options.WorkingDirectory = $WorkingDirectory }
    if ($Hidden) { $options.WindowStyle = 'Hidden' } else { $options.NoNewWindow = $true }
    Start-Process @options
}

function New-M0LogReader([string]$Path) {
    [pscustomobject]@{ Path = $Path; Reader = $null; Tail = '' }
}

function Read-M0Log($Log) {
    if (-not $Log.Reader) {
        if (-not [IO.File]::Exists($Log.Path)) { return }
        $stream = [IO.File]::Open($Log.Path, 'Open', 'Read', 'ReadWrite, Delete')
        $Log.Reader = [IO.StreamReader]::new($stream, [Text.UTF8Encoding]::new($false))
    }
    $chunk = $Log.Reader.ReadToEnd()
    if ($chunk.Length -eq 0) { return }
    $lines = ($Log.Tail + $chunk).Split("`n")
    $Log.Tail = $lines[-1]
    for ($i = 0; $i -lt $lines.Count - 1; $i++) { $lines[$i].TrimEnd("`r") }
}

function Get-M0ProcessSample([Diagnostics.Process]$Root) {
    if ($Root.HasExited) { return }
    $rows = @(Get-CimInstance Win32_Process -Property ProcessId,ParentProcessId,CreationDate)
    $ids = [System.Collections.Generic.HashSet[uint32]]::new()
    [void]$ids.Add($Root.Id)
    $rootStart = $Root.StartTime.AddMilliseconds(-2)
    do {
        $previous = $ids.Count
        foreach ($row in $rows) {
            if ($ids.Contains($row.ParentProcessId) -and $row.CreationDate -ge $rootStart) {
                [void]$ids.Add($row.ProcessId)
            }
        }
    } while ($ids.Count -ne $previous)
    if ($Root.HasExited) { return }

    $times = @{}
    $workingSet = 0L
    foreach ($id in $ids) {
        $child = $null
        try {
            $child = if ($id -eq $Root.Id) { $Root } else { [Diagnostics.Process]::GetProcessById($id) }
            $child.Refresh()
            if ($child.HasExited) { return }
            $created = $child.StartTime
            $row = $rows.Where({ $_.ProcessId -eq $id }, 'First')
            if ($id -ne $Root.Id -and [math]::Abs(($created - $row[0].CreationDate).TotalMilliseconds) -gt 2) { return }
            $times["$id/$($created.Ticks)"] = $child.TotalProcessorTime.TotalSeconds
            $workingSet += $child.WorkingSet64
        } catch [ArgumentException], [InvalidOperationException], [ComponentModel.Win32Exception] {
            return
        } finally {
            if ($child -and $child -ne $Root) { $child.Dispose() }
        }
    }
    [pscustomobject]@{ Times = $times; WorkingSet = $workingSet }
}

function Get-M0CpuDelta($Previous, $Current) {
    if (-not $Previous -or -not $Current -or $Previous.Times.Count -ne $Current.Times.Count) { return }
    $delta = 0.0
    foreach ($key in $Previous.Times.Keys) {
        if (-not $Current.Times.ContainsKey($key) -or $Current.Times[$key] -lt $Previous.Times[$key]) { return }
        $delta += $Current.Times[$key] - $Previous.Times[$key]
    }
    $delta
}

function Watch-M0Run($Process, $Clock, $Log, [string]$BootPattern, [int]$BootTimeout,
                     [int]$IdleDelay, [int]$SampleSeconds, $Driver = $null) {
    $result = [ordered]@{
        boot_seconds = $null
        boot_line = $null
        idle_window_seconds = $null
        idle_cpu_percent_one_core = $null
        idle_cpu_percent_machine = $null
        peak_working_set_mib = $null
        status = 'boot_timeout'
    }
    $previous = $null
    $sampleStart = $null
    $accumulated = 0.0
    $nextSample = 0
    $peak = 0L
    while ($true) {
        $now = $Clock.Elapsed.TotalSeconds
        foreach ($line in (Read-M0Log $Log)) {
            if ($null -eq $result.boot_seconds -and $line -match $BootPattern) {
                $result.boot_seconds = $Clock.Elapsed.TotalSeconds
                $result.boot_line = $line
            }
        }
        if ($Process.HasExited) { $result.status = 'vmm_exited'; break }
        if ($Driver -and $Driver.HasExited -and $Driver.ExitCode -ne 0) {
            $result.status = 'console_failed'
            break
        }
        if ($null -eq $result.boot_seconds -and $BootTimeout -gt 0 -and $now -ge $BootTimeout) { break }
        if ($null -ne $result.boot_seconds -and $SampleSeconds -eq 0) {
            $result.status = 'ok'
            break
        }
        if ($now -ge $nextSample -and $SampleSeconds -gt 0) {
            $sample = Get-M0ProcessSample $Process
            $sampleTime = $Clock.Elapsed.TotalSeconds
            $nextSample = $sampleTime + 1
            if ($sample) { $peak = [math]::Max($peak, $sample.WorkingSet) }
            if ($null -ne $result.boot_seconds -and $sampleTime -ge ($result.boot_seconds + $IdleDelay)) {
                $delta = Get-M0CpuDelta $previous $sample
                if ($null -eq $delta) {
                    $sampleStart = if ($sample) { $sampleTime }
                    $accumulated = 0.0
                } else {
                    $accumulated += $delta
                }
                if ($null -ne $sampleStart -and ($sampleTime - $sampleStart) -ge $SampleSeconds) {
                    $result.idle_window_seconds = $sampleTime - $sampleStart
                    $cpu = 100 * $accumulated / $result.idle_window_seconds
                    $result.idle_cpu_percent_one_core = [math]::Round($cpu, 2)
                    $result.idle_cpu_percent_machine = [math]::Round($cpu / [Environment]::ProcessorCount, 2)
                    $result.status = 'ok'
                    break
                }
                $previous = $sample
                if ($sampleTime -ge ($result.boot_seconds + $IdleDelay + 2 * $SampleSeconds + 10)) {
                    $result.status = 'idle_sample_unstable'
                    break
                }
            }
        }
        Start-Sleep -Milliseconds 100
    }
    if ($peak -gt 0) { $result.peak_working_set_mib = [math]::Round($peak / 1MB, 1) }
    $result
}

function Read-M0ExitStats([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return }
    $exits = [ordered]@{}
    $serial = [ordered]@{}
    $section = ''
    $direction = ''
    foreach ($line in [IO.File]::ReadLines($Path)) {
        switch -Regex ($line) {
            '^Port IO:$' { $section = 'io'; continue }
            '^Vm Exits:$' { $section = 'exits'; continue }
            '^\S.*:$' { $section = ''; continue }
        }
        if ($section -eq 'io') {
            if ($line -match '^Device Name\s+Device Id\s+Address Range\s+(Read|Write)\s+') {
                $direction = $Matches[1].ToLowerInvariant()
            } elseif ($direction -and $line -match '^serial\s+0x[0-9a-f]+\s+0x3f8-0x400\s+(\d+)\s+(\S+)') {
                $serial[$direction] = @{ count = [long]$Matches[1]; duration = $Matches[2] }
            }
        } elseif ($section -eq 'exits' -and $line -match '^(\w+)\s+(\d+)\s+(\S+)\s*$') {
            $exits[$Matches[1]] = @{ count = [long]$Matches[2]; duration = $Matches[3] }
        }
    }
    if ($exits.Count) { [ordered]@{ vm_exits = $exits; serial_8250 = $serial } }
}

function Stop-M0ProcessTree([Diagnostics.Process]$Process) {
    if ($Process -and -not $Process.HasExited) {
        try { $Process.Kill($true) } catch [InvalidOperationException] {
            if (-not $Process.HasExited) { throw }
        }
        [void]$Process.WaitForExit(5000)
    }
}
