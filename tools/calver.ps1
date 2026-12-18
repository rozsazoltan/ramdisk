[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateSet('Prepare', 'ValidateTag', 'WindowsVersion')]
    [string] $Mode,

    [string] $Tag,

    [string] $Version,

    [switch] $Prerelease,

    [datetime] $UtcDate = [datetime]::UtcNow
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$canonicalPattern = '^(?<year>20\d{2})\.(?<month>[1-9]|1[0-2])\.(?<patch>0|[1-9]\d*)(?:-rc\.(?<rc>[1-9]\d*))?$'

if ($Mode -eq 'WindowsVersion') {
    if ($Version -cnotmatch $canonicalPattern) {
        throw "Version is not canonical CalVer with optional -rc.N modifier: $Version"
    }
    $versionMatch = [regex]::Match($Version, $canonicalPattern)
    if ([int64]$versionMatch.Groups['patch'].Value -gt 65535 -or
        ($versionMatch.Groups['rc'].Success -and [int64]$versionMatch.Groups['rc'].Value -gt 65535)) {
        throw "Version exceeds Windows file version bounds: $Version"
    }
    $build = if ($versionMatch.Groups['rc'].Success) { $versionMatch.Groups['rc'].Value } else { '0' }
    Write-Output "$($versionMatch.Groups['year'].Value).$($versionMatch.Groups['month'].Value).$($versionMatch.Groups['patch'].Value).$build"
    exit 0
}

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
    $tagMatch = [regex]::Match($Tag, '^v(?<year>20\d{2})\.(?<month>1[0-2]|[1-9])\.(?<patch>0|[1-9]\d*)(?:-rc\.(?<rc>[1-9]\d*))?$')
    if (-not $tagMatch.Success -or
        [int64]$tagMatch.Groups['patch'].Value -gt 65535 -or
        ($tagMatch.Groups['rc'].Success -and [int64]$tagMatch.Groups['rc'].Value -gt 65535)) {
        throw "Tag is not canonical CalVer with optional -rc.N modifier: $Tag"
    }
    $version = $Tag.Substring(1)
    if ($manifestVersion -cne $version -or $lockVersion -cne $version) {
        throw "Cargo versions do not match tag $Tag."
    }
    Write-Output $version
    exit 0
}

if ($manifestVersion -cne $lockVersion -or $manifestVersion -cnotmatch $canonicalPattern) {
    throw 'Cargo.toml and Cargo.lock must contain the same canonical CalVer version.'
}

$date = $UtcDate.ToUniversalTime()
$year = $date.ToString('yyyy')
$month = [int]$date.Month
$prefix = "$year.$month."
$maximum = -1
$maximumRc = 0
$maximumStable = $false
$tags = & git tag --list "v$prefix*"
if ($LASTEXITCODE -ne 0) { throw 'git tag --list failed.' }
$existingPattern = "^v$([regex]::Escape($prefix))(0|[1-9]\d*)(?:-rc\.([1-9]\d*))?$"
foreach ($existingTag in $tags) {
    $existingMatch = [regex]::Match($existingTag, $existingPattern)
    if ($existingMatch.Success) {
        $rc = if ($existingMatch.Groups[2].Success) { [int64]$existingMatch.Groups[2].Value } else { [int64]0 }
        if ([int64]$existingMatch.Groups[1].Value -gt 65535 -or $rc -gt 65535) {
            throw "Tag exceeds Windows version limit: $existingTag"
        }
        $patch = [int64]$existingMatch.Groups[1].Value
        if ($patch -gt $maximum) {
            $maximum = $patch
            $maximumRc = $rc
            $maximumStable = -not $existingMatch.Groups[2].Success
        } elseif ($patch -eq $maximum) {
            if ($existingMatch.Groups[2].Success) {
                if ($rc -gt $maximumRc) { $maximumRc = $rc }
            } else {
                $maximumStable = $true
            }
        }
    }
}
if ($Prerelease -and $maximum -ge 0 -and -not $maximumStable -and $maximumRc -gt 0) {
    $targetPatch = $maximum
    $nextRc = $maximumRc + 1
} else {
    $targetPatch = $maximum + 1
    $nextRc = 1
}
if ($targetPatch -gt 65535) { throw "Next patch exceeds Windows version limit for $prefix" }
if ($nextRc -gt 65535) { throw "Next release candidate exceeds Windows version limit for $prefix$targetPatch" }
$version = if ($Prerelease) { "$prefix$targetPatch-rc.$nextRc" } else { "$prefix$targetPatch" }
$updatedManifest = [regex]::Replace($manifest, '(?m)^version = "[^"]+"(\r?)$', "version = `"$version`"`${1}")
$updatedLock = [regex]::Replace($lock, '(?ms)(^\[\[package\]\]\s+name = "ramdisk"\s+version = ")[^"]+(")', "`${1}$version`$2")
[IO.File]::WriteAllText($manifestPath, $updatedManifest)
[IO.File]::WriteAllText($lockPath, $updatedLock)
Write-Output $version
