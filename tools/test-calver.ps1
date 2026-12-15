$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$root = (Get-Location).Path
$script = Join-Path $root 'tools/calver.ps1'
$temp = Join-Path ([IO.Path]::GetTempPath()) "ramdisk-calver-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Path $temp | Out-Null
try {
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
        $invalid = @('v2026.01.5', 'v2026.13.0', 'v2026.1.05', 'v2026.1.5-extra')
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
    } finally {
        Pop-Location
    }
    Write-Output 'CalVer tests passed.'
} finally {
    Remove-Item -LiteralPath $temp -Recurse -Force
}
