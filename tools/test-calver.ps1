$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$root = (Get-Location).Path
$script = Join-Path $root 'tools/calver.ps1'
$temp = Join-Path ([IO.Path]::GetTempPath()) "ramdisk-calver-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Path $temp | Out-Null
try {
    $stableFileVersion = & $script -Mode WindowsVersion -Version '2026.12.12'
    if ($LASTEXITCODE -ne 0 -or $stableFileVersion -ne '2026.12.12.0') { throw "Stable Windows version wrong: $stableFileVersion" }
    $prereleaseFileVersion = & $script -Mode WindowsVersion -Version '2026.12.12-rc.1'
    if ($LASTEXITCODE -ne 0 -or $prereleaseFileVersion -ne '2026.12.12.1') { throw "Prerelease Windows version wrong: $prereleaseFileVersion" }
    foreach ($badVersion in @('2026.12.12-rc.0', '2026.12.12-rc.01', '2026.12.12-beta.1', '2026.12.65536', '2026.12.12-rc.65536')) {
        $failed = $false
        try { & $script -Mode WindowsVersion -Version $badVersion *> $null } catch { $failed = $true }
        if (-not $failed) { throw "Accepted malformed Windows version: $badVersion" }
    }

    Push-Location $temp
    try {
        & git init --quiet
        if ($LASTEXITCODE -ne 0) { throw 'git init failed.' }
        & git config user.name CalVer
        & git config user.email calver@example.invalid
        if ($LASTEXITCODE -ne 0) { throw 'git config failed.' }
        & git -c core.editor=true commit --allow-empty -m init --quiet
        if ($LASTEXITCODE -ne 0) { throw 'git commit failed.' }
        [IO.File]::WriteAllText((Join-Path $temp 'Cargo.toml'), "[package]`nname = `"ramdisk`"`nversion = `"2026.12.0`"`n")
        [IO.File]::WriteAllText((Join-Path $temp 'Cargo.lock'), "[[package]]`nname = `"ramdisk`"`nversion = `"2026.12.0`"`n")
        $first = & $script -Mode Prepare -UtcDate ([datetime]'2026-01-03T00:00:00Z')
        if ($LASTEXITCODE -ne 0 -or $first -ne '2026.1.0') { throw "First-month result wrong: $first" }
        & git -c core.editor=true tag -a v2026.1.0 -m test
        & git -c core.editor=true tag -a 2026.1.99 -m test
        & git -c core.editor=true tag -a v2026.1.2 -m test
        & git -c core.editor=true tag -a v2026.01.99 -m test
        & git -c core.editor=true tag -a v2025.1.99 -m test
        if ($LASTEXITCODE -ne 0) { throw 'git tag failed.' }
        $next = & $script -Mode Prepare -UtcDate ([datetime]'2026-01-04T00:00:00Z')
        if ($LASTEXITCODE -ne 0 -or $next -ne '2026.1.3') { throw "Repeated-tag result wrong: $next" }
        $invalid = @('v2026.01.5', 'v2026.13.0', 'v2026.1.05', 'v2026.1.5-extra', 'v2026.1.5-rc.0', 'v2026.1.5-rc.01', 'v2026.1.5-rc', 'v2026.1.5-beta.1', 'v2026.1.65536', 'v2026.1.5-rc.65536')
        foreach ($tag in $invalid) {
            $failed = $false
            try { & $script -Mode ValidateTag -Tag $tag *> $null } catch { $failed = $true }
            if (-not $failed) { throw "Accepted malformed tag: $tag" }
        }
        $valid = & $script -Mode ValidateTag -Tag v2026.1.3
        if ($LASTEXITCODE -ne 0 -or $valid -ne '2026.1.3') { throw "Tag validation failed: $valid" }
        & git -c core.editor=true tag -a v2026.12.0 -m test
        if ($LASTEXITCODE -ne 0) { throw 'git tag failed.' }
        [IO.File]::WriteAllText((Join-Path $temp 'Cargo.toml'), "[package]`r`nname = `"ramdisk`"`r`nversion = `"2026.12.0`"`r`n")
        [IO.File]::WriteAllText((Join-Path $temp 'Cargo.lock'), "[[package]]`r`nname = `"ramdisk`"`r`nversion = `"2026.12.0`"`r`n")
        $crlf = & $script -Mode Prepare -UtcDate ([datetime]'2026-12-13T00:00:00Z')
        if ($LASTEXITCODE -ne 0 -or $crlf -ne '2026.12.1') { throw "CRLF result wrong: $crlf" }
        foreach ($file in 'Cargo.toml', 'Cargo.lock') {
            $text = [IO.File]::ReadAllText((Join-Path $temp $file))
            if (-not $text.Contains("version = `"2026.12.1`"`r`n")) { throw "$file was not updated with CRLF preserved." }
        }
        & git -c core.editor=true tag -a v2026.12.1 -m test
        if ($LASTEXITCODE -ne 0) { throw 'git tag failed.' }
        $prerelease = & $script -Mode Prepare -Prerelease -UtcDate ([datetime]'2026-12-14T00:00:00Z')
        if ($LASTEXITCODE -ne 0 -or $prerelease -ne '2026.12.2-rc.1') { throw "Prerelease result wrong: $prerelease" }
        foreach ($file in 'Cargo.toml', 'Cargo.lock') {
            $text = [IO.File]::ReadAllText((Join-Path $temp $file))
            if (-not $text.Contains("version = `"2026.12.2-rc.1`"`r`n")) { throw "$file was not updated with prerelease and CRLF preserved." }
        }
        $validPrerelease = & $script -Mode ValidateTag -Tag v2026.12.2-rc.1
        if ($LASTEXITCODE -ne 0 -or $validPrerelease -ne '2026.12.2-rc.1') { throw "Prerelease tag validation failed: $validPrerelease" }
        & git -c core.editor=true tag -a v2026.12.2-rc.1 -m test
        if ($LASTEXITCODE -ne 0) { throw 'git tag failed.' }
        $secondPrerelease = & $script -Mode Prepare -Prerelease -UtcDate ([datetime]'2026-12-14T00:00:00Z')
        if ($LASTEXITCODE -ne 0 -or $secondPrerelease -ne '2026.12.2-rc.2') { throw "Second prerelease result wrong: $secondPrerelease" }
        & git -c core.editor=true tag -a v2026.12.2-rc.2 -m test
        if ($LASTEXITCODE -ne 0) { throw 'git tag failed.' }
        $thirdPrerelease = & $script -Mode Prepare -Prerelease -UtcDate ([datetime]'2026-12-14T00:00:00Z')
        if ($LASTEXITCODE -ne 0 -or $thirdPrerelease -ne '2026.12.2-rc.3') { throw "Third prerelease result wrong: $thirdPrerelease" }
        & git -c core.editor=true tag -a v2026.12.2-rc.3 -m test
        if ($LASTEXITCODE -ne 0) { throw 'git tag failed.' }
        $stableAfterPrerelease = & $script -Mode Prepare -UtcDate ([datetime]'2026-12-15T00:00:00Z')
        if ($LASTEXITCODE -ne 0 -or $stableAfterPrerelease -ne '2026.12.3') { throw "Stable-after-prerelease result wrong: $stableAfterPrerelease" }
        & git -c core.editor=true tag -a v2026.12.3 -m test
        if ($LASTEXITCODE -ne 0) { throw 'git tag failed.' }
        $prereleaseAfterStable = & $script -Mode Prepare -Prerelease -UtcDate ([datetime]'2026-12-15T00:00:00Z')
        if ($LASTEXITCODE -ne 0 -or $prereleaseAfterStable -ne '2026.12.4-rc.1') { throw "Prerelease-after-stable result wrong: $prereleaseAfterStable" }
    } finally {
        Pop-Location
    }
    Write-Output 'CalVer tests passed.'
} finally {
    Remove-Item -LiteralPath $temp -Recurse -Force
}
