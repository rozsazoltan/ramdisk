[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string] $Destination,
    [switch] $WinFsp,
    [switch] $MemFs
)

$ErrorActionPreference = 'Stop'

if (-not ($WinFsp -or $MemFs)) {
    throw 'Select at least one payload: -WinFsp or -MemFs.'
}

$payloads = @(
    @{
        Selected = $WinFsp
        Uri = 'https://github.com/winfsp/winfsp/releases/download/v2.2/winfsp-2.2.26323.msi'
        Sha256 = '36ce01f9eedbbe6842b7fb4bedc79d7d4f71983e8aceb6877b46a07b331c7e19'
    }
    @{
        Selected = $MemFs
        Uri = 'https://github.com/Ceiridge/WinFsp-MemFs-Extended/releases/download/v3.5/Memefs-Installer.exe'
        Sha256 = 'a952c06a7ad9fabccd9917be8265da42e32be12c4c3a2e8408fe44f343425605'
    }
)

$destinationPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Destination)
$parent = Split-Path -Parent $destinationPath
if (-not $parent -or -not (Test-Path -LiteralPath $parent -PathType Container)) {
    throw "Destination must be a new directory within an existing directory: $Destination"
}
if (Test-Path -LiteralPath $destinationPath) {
    throw "Destination already exists: $destinationPath"
}

$staging = Join-Path $parent ".ramdisk-stage-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Path $staging | Out-Null
try {
    foreach ($payload in $payloads) {
        if (-not $payload.Selected) { continue }
        $name = Split-Path -Leaf ([uri] $payload.Uri).AbsolutePath
        $file = Join-Path $staging $name
        Invoke-WebRequest -Uri $payload.Uri -OutFile $file -UseBasicParsing -TimeoutSec 120
        if ((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ne $payload.Sha256) {
            throw "SHA-256 mismatch: $name"
        }
    }

    [IO.Directory]::Move($staging, $destinationPath)
    Write-Output $destinationPath
} finally {
    if (Test-Path -LiteralPath $staging -PathType Container) {
        Remove-Item -LiteralPath $staging -Recurse -Force
    }
}
