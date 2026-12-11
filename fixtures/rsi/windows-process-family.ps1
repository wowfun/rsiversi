param([string]$RootIds, [uint32]$BrowserRoot, [int]$Samples)
$ErrorActionPreference = 'Stop'

function Measure-ProcessFamily($Rows, [uint32[]]$Roots, [uint32]$BrowserRoot) {
    $byId = @{}
    foreach ($row in $Rows) {
        if ($row.IDProcess) { $byId[[uint32]$row.IDProcess] = $row }
    }

    # Explicit Host roots retain their own accounting even below a browser root.
    $owned = [System.Collections.Generic.Dictionary[uint32,bool]]::new()
    foreach ($root in $Roots) {
        if (!$byId.ContainsKey($root)) { throw "Process root $root missing from private working sets" }
        $owned[$root] = $root -eq $BrowserRoot
    }
    do {
        $previous = $owned.Count
        foreach ($row in $byId.Values) {
            $parent = [uint32]$row.CreatingProcessID
            if (!$owned.ContainsKey($row.IDProcess) -and $owned.ContainsKey($parent) -and
                $row.ElapsedTime -ge $byId[$parent].ElapsedTime) {
                $owned[$row.IDProcess] = $owned[$parent]
            }
        }
    } while ($owned.Count -gt $previous)

    [int64]$total = 0
    [int64]$browser = 0
    foreach ($id in $owned.Keys) {
        $bytes = $byId[$id].WorkingSetPrivate
        $total += $bytes
        if ($owned[$id]) { $browser += $bytes }
    }
    [pscustomobject]@{bytes=$total; browser_bytes=$browser; processes=$owned.Count}
}

if ($MyInvocation.InvocationName -ne '.') {
    [uint32[]]$roots = $RootIds -split ','
    for ($i = 0; $i -lt $Samples; $i++) {
        $rows = Get-CimInstance Win32_PerfRawData_PerfProc_Process -Property IDProcess,CreatingProcessID,ElapsedTime,WorkingSetPrivate
        Measure-ProcessFamily $rows $roots $BrowserRoot | ConvertTo-Json -Compress
        if ($i + 1 -lt $Samples) { Start-Sleep -Milliseconds 500 }
    }
}
