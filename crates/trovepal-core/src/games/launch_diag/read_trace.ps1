# Embedded in the helper. Only return process metadata, never command lines.
$ErrorActionPreference = 'Stop'
$names = $env:TROVEPAL_TRACE_NAMES.Split(';')
$events = [Collections.Generic.List[object]]::new()
$tracked = @{}
$total = 0
Get-WinEvent -Path $env:TROVEPAL_TRACE_PATH -Oldest | ForEach-Object {
    if ($_.ProviderName -ne 'Microsoft-Windows-Kernel-Process' -or $_.Id -notin 1,2) { return }
    $total++
    $fields = @{}
    foreach ($item in ([xml]$_.ToXml()).Event.EventData.Data) {
        $fields[$item.Name] = $item.'#text'
    }
    # The header PID may identify the creator, not the new process.
    $id = [uint32]$fields.ProcessID
    $key = "$id/$($fields.CreateTime)"
    $name = [IO.Path]::GetFileName($fields.ImageName)
    $start = $_.Id -eq 1
    if (!$start -and $tracked.ContainsKey($key)) {
        # Stop events can carry a truncated image name.
        $name = $tracked[$key]
    }
    if ($name -notin $names) { return }
    if ($start) { $tracked[$key] = $name }
    $events.Add(@{
        time = $_.TimeCreated.ToString('yyyy-MM-ddTHH:mm:ss.fffffffzzz')
        name = $name
        pid = $id
        start = $start
        created = $fields.CreateTime
        parent = $(if ($fields.ParentProcessID) { [uint32]$fields.ParentProcessID } else { $null })
        session = $(if ($fields.SessionID) { [uint32]$fields.SessionID } else { $null })
        code = $(if ($fields.ExitCode) { [uint32]$fields.ExitCode } else { $null })
    })
}
$json = @{total=$total; events=$events.ToArray()} | ConvertTo-Json -Depth 4 -Compress
[IO.File]::WriteAllText($env:TROVEPAL_TRACE_OUTPUT, $json)
