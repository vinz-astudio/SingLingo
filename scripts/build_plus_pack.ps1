param(
  [string]$RootDir = (Split-Path -Parent $PSScriptRoot)
)
$ErrorActionPreference = 'Stop'

$packDir = Join-Path $RootDir "addons\plus_pack"
$outZip = Join-Path $RootDir "SingLingo-Plus-Pack.zip"

if (!(Test-Path (Join-Path $packDir "plus_provider.py"))) {
  Write-Error "Missing $packDir\plus_provider.py"
  exit 1
}

if (Test-Path $outZip) {
  Remove-Item $outZip -Force
}

Compress-Archive -Path (Join-Path $packDir "*") -DestinationPath $outZip -CompressionLevel Optimal
Write-Host "Built $outZip ($((Get-Item $outZip).Length) bytes)"
