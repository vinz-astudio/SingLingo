param(
  [Parameter(Mandatory=$true)][string]$InstDir,
  [Parameter(Mandatory=$true)][ValidateSet("lang","ai4b","writemode")][string]$Mode,
  [string]$AiMode = "off"
)
$ErrorActionPreference = "Continue"

function Resolve-Python {
  $localPy = Join-Path $InstDir "python\python.exe"
  if (Test-Path $localPy) { return $localPy }
  $sysPy = Get-Command python -ErrorAction SilentlyContinue
  if ($sysPy) { return $sysPy.Source }
  $pyDir = Join-Path $InstDir "python"
  New-Item -ItemType Directory -Force -Path $pyDir | Out-Null
  $zip = Join-Path $env:TEMP "singlingo-py311-embed.zip"
  Write-Host "Downloading portable Python 3.11 runtime..."
  Invoke-WebRequest -Uri "https://www.python.org/ftp/python/3.11.9/python-3.11.9-embed-amd64.zip" -OutFile $zip
  Expand-Archive -Path $zip -DestinationPath $pyDir -Force
  $pth = Get-ChildItem (Join-Path $pyDir "python*._pth") | Select-Object -First 1
  if ($pth) {
    (Get-Content $pth.FullName) -replace "#import site", "import site" | Set-Content $pth.FullName
  }
  $gp = Join-Path $env:TEMP "get-pip.py"
  Invoke-WebRequest -Uri "https://bootstrap.pypa.io/get-pip.py" -OutFile $gp
  & $localPy $gp
  return $localPy
}

if ($Mode -eq "writemode") {
  $settingsPath = Join-Path $InstDir "media\settings.json"
  $obj = @{}
  if (Test-Path $settingsPath) {
    try { $obj = Get-Content $settingsPath -Raw | ConvertFrom-Json -AsHashtable } catch { $obj = @{} }
  }
  $obj["ai_mode"] = $AiMode
  $json = $obj | ConvertTo-Json -Depth 6
  [System.IO.File]::WriteAllText($settingsPath, $json, [System.Text.UTF8Encoding]::new($false))
  exit 0
}

$pyExe = Resolve-Python
if ($Mode -eq "lang") {
  & $pyExe -m pip install -r (Join-Path $InstDir "requirements.txt")
  & $pyExe -m spacy download en_core_web_sm
} elseif ($Mode -eq "ai4b") {
  & $pyExe -m pip install "transformers>=4.51"
  & $pyExe (Join-Path $InstDir "backend\setup_singo_model.py")
}
