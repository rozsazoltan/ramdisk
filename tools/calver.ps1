[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateSet('Prepare', 'ValidateTag')]
    [string] $Mode,

    [string] $Tag,

    [datetime] $UtcDate = [datetime]::UtcNow
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$manifestPath = Join-Path (Get-Location) 'Cargo.toml'
$lockPath = Join-Path (Get-Location) 'Cargo.lock'
if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf) -or
    -not (Test-Path -LiteralPath $lockPath -PathType Leaf)) {
    throw 'Cargo.toml and Cargo.lock must exist in the current directory.'
}

$manifest = [IO.File]::ReadAllText($manifestPath)
$lock = [IO.File]::ReadAllText($lockPath)
$manifestMatches = [regex]::Matches($manifest, '(?m)^version = "([^"]+)"\r?$')
$lockMatches = [regex]::Matches($lock, '(?ms)^\[\[package\]\]\s+name = "ramdisk"\s+version = "([^"]+)"')
if ($manifestMatches.Count -ne 1 -or $lockMatches.Count -ne 1) {
    throw 'Could not identify exactly one package version in Cargo.toml and Cargo.lock.'
}
$manifestVersion = $manifestMatches[0].Groups[1].Value
$lockVersion = $lockMatches[0].Groups[1].Value

if ($Mode -eq 'ValidateTag') {
    if ($Tag -cnotmatch '^v(20\d{2})\.(1[0-2]|[1-9])\.(0|[1-9]\d*)$' -or
        [int64]$Matches[3] -gt 65535) {
        throw "Tag is not canonical CalVer: $Tag"
    }
    $version = $Matches[1..3] -join '.'
    if ($manifestVersion -cne $version -or $lockVersion -cne $version) {
        throw "Cargo versions do not match tag $Tag."
    }
    Write-Output $version
    exit 0
}

if ($manifestVersion -cne $lockVersion -or
    $manifestVersion -cnotmatch '^20\d{2}\.(1[0-2]|[1-9])\.(0|[1-9]\d*)$') {
    throw 'Cargo.toml and Cargo.lock must contain the same canonical CalVer version.'
}

$date = $UtcDate.ToUniversalTime()
$year = $date.ToString('yyyy')
$month = [int]$date.Month
$prefix = "$year.$month."
$maximum = -1
$tags = & git tag --list "v$prefix*"
if ($LASTEXITCODE -ne 0) { throw 'git tag --list failed.' }
foreach ($existingTag in $tags) {
    if ($existingTag -cmatch "^v$([regex]::Escape($prefix))(0|[1-9]\d*)$") {
        $suffix = [int64]$Matches[1]
        if ($suffix -gt 65535) { throw "Tag patch exceeds Windows version limit: $existingTag" }
        if ($suffix -gt $maximum) { $maximum = $suffix }
    }
}
$version = "$prefix$($maximum + 1)"
if ($maximum -ge 65535) { throw "Next patch exceeds Windows version limit for $prefix" }
$updatedManifest = [regex]::Replace($manifest, '(?m)^version = "[^"]+"(\r?)$', "version = `"$version`"`${1}")
$updatedLock = [regex]::Replace($lock, '(?ms)(^\[\[package\]\]\s+name = "ramdisk"\s+version = ")[^"]+(")', "`${1}$version`$2")
[IO.File]::WriteAllText($manifestPath, $updatedManifest)
[IO.File]::WriteAllText($lockPath, $updatedLock)
Write-Output $version
