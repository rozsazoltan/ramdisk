[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string] $Version
)

$ErrorActionPreference = 'Stop'

$fileVersion = & (Join-Path $PSScriptRoot 'calver.ps1') -Mode WindowsVersion -Version $Version
if ($fileVersion -isnot [string] -or
    $fileVersion -cnotmatch '^(?<year>\d{4})\.(?<month>[1-9]|1[0-2])\.(?<patch>0|[1-9]\d*)\.(?<build>0|[1-9]\d*)$') {
    throw "Version must use UTC CalVer YYYY.M.PATCH or YYYY.M.PATCH-rc.N: $Version"
}
$year = [int]$Matches.year
if ($year -lt 2000 -or $year -gt 2099) {
    throw "Version exceeds Windows installer version bounds: $Version"
}

$executable = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\target\release\ramdisk.exe'))
if (-not (Test-Path -LiteralPath $executable -PathType Leaf)) {
    throw "Release executable not found: $executable"
}
$icon = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\assets\logo.ico'))
if (-not (Test-Path -LiteralPath $icon -PathType Leaf)) {
    throw "Application icon not found: $icon"
}
$reportedVersion = (& $executable --version | Out-String).Trim()
if ($LASTEXITCODE -ne 0 -or $reportedVersion -ne "ramdisk $Version") {
    throw "Executable version mismatch; expected 'ramdisk $Version', got '$reportedVersion'."
}

$compiler = (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
if (-not $compiler) {
    foreach ($candidate in @(
        (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe'),
        (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe')
    )) {
        if ($candidate -and (Test-Path -LiteralPath $candidate -PathType Leaf)) {
            $compiler = $candidate
            break
        }
    }
}
if (-not $compiler) {
    throw 'Inno Setup 6 compiler ISCC.exe not found in PATH or Program Files.'
}

$output = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\dist\ramdisk-windows-x64-setup.exe'))
$outputDirectory = Split-Path -Parent $output
if (-not (Test-Path -LiteralPath $outputDirectory -PathType Container)) {
    New-Item -ItemType Directory -Path $outputDirectory | Out-Null
}
if (Test-Path -LiteralPath $output) {
    throw "Output already exists; refusing to overwrite: $output"
}

$iss = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\installer\ramdisk.iss'))
& $compiler "/DMyAppVersion=$Version" "/DMyFileVersion=$fileVersion" "/DExecutablePath=$executable" "/DMyIconPath=$icon" "/DOutputDirectory=$outputDirectory" $iss
if ($LASTEXITCODE -ne 0) {
    throw "Inno Setup compilation failed with exit code $LASTEXITCODE."
}
if (-not (Test-Path -LiteralPath $output -PathType Leaf)) {
    throw "Inno Setup reported success but artifact is missing: $output"
}
Write-Output $output
