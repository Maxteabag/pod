$ErrorActionPreference = 'Stop'
$target = $env:POD_UPDATE_TARGET
$backup = "$target.old"
$staging = $env:POD_UPDATE_STAGING
$parent = [IO.Path]::GetDirectoryName($target)
$candidate = [IO.Path]::Combine($parent, ".pod-update-$([Guid]::NewGuid()).exe")
$swapped = $false
$exited = $false

try {
    $desktop = Get-Process -Id ([int]$env:POD_UPDATE_PID) -ErrorAction SilentlyContinue
    if ($null -ne $desktop -and !$desktop.WaitForExit(15000)) {
        throw 'Desktop did not exit before the update deadline'
    }
    $exited = $true
    if ([IO.File]::Exists($backup)) {
        throw "Desktop rollback path already exists: $backup"
    }
    [IO.File]::Copy($env:POD_UPDATE_SOURCE, $candidate, $false)
    # Replace on the same volume, with a backup of the previous executable.
    [IO.File]::Replace($candidate, $target, $backup)
    $swapped = $true
    Start-Process -FilePath $target -WorkingDirectory $parent
    $swapped = $false
    Remove-Item -LiteralPath $backup -Force -ErrorAction SilentlyContinue
} catch {
    [Console]::Error.WriteLine($_.ToString())
    if ($swapped) {
        [IO.File]::Replace($backup, $target, $candidate)
    } elseif (![IO.File]::Exists($target) -and [IO.File]::Exists($backup)) {
        [IO.File]::Move($backup, $target)
    }
    if ($exited -and [IO.File]::Exists($target)) {
        Start-Process -FilePath $target -WorkingDirectory $parent
    }
    exit 1
} finally {
    Remove-Item -LiteralPath $candidate -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $staging -Recurse -Force -ErrorAction SilentlyContinue
}
