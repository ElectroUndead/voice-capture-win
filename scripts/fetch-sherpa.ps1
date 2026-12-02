param(
    [string]$Destination = (Join-Path $PSScriptRoot '..\vendor\sherpa-onnx-win-x64'),
    [string]$Version = '2.0.3'
)
$ErrorActionPreference = 'Stop'

$asset = "sherpa-onnx-v$Version-win-x64-shared-MD-Release-no-tts.tar.bz2"
$url = "https://github.com/k2-fsa/sherpa-onnx/releases/download/v$Version/$asset"
$tmp = Join-Path $env:TEMP "sherpa-dl-$Version"

New-Item -ItemType Directory -Force $tmp | Out-Null
if (-not (Test-Path (Join-Path $tmp $asset))) {
    Write-Host "Downloading $asset ..."
    Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile (Join-Path $tmp $asset)
}
tar -xjf (Join-Path $tmp $asset) -C $tmp
$root = Join-Path $tmp "sherpa-onnx-v$Version-win-x64-shared-MD-Release-no-tts"

$libDst = Join-Path $Destination 'lib'
$incDst = Join-Path $Destination 'include\sherpa-onnx\c-api'
New-Item -ItemType Directory -Force $libDst, $incDst | Out-Null

foreach ($f in 'sherpa-onnx-c-api.dll', 'sherpa-onnx-c-api.lib', 'onnxruntime.dll',
               'onnxruntime.lib', 'onnxruntime_providers_shared.dll') {
    Copy-Item (Join-Path $root "lib\$f") (Join-Path $libDst $f) -Force
}
Copy-Item (Join-Path $root 'include\sherpa-onnx\c-api\c-api.h') (Join-Path $incDst 'c-api.h') -Force
Write-Host "sherpa-onnx $Version is in $Destination"
