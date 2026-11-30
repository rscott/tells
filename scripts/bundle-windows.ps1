# Build Tells for Windows into a self-contained folder (and optionally a zip).
#
#   scripts\bundle-windows.ps1                              # no models
#   scripts\bundle-windows.ps1 -Models work2,msg3 -Default work2
#   scripts\bundle-windows.ps1 -Models work2 -ModelsRoot ml -Zip
#
# Output: target\Tells\ with tells.exe, tells-host.exe, ChromeExtension\
# and Models\<name>\ for each model asked for. Running tells.exe from that
# folder copies the models (never over an existing version) and the
# extension into %LOCALAPPDATA%\Tells and registers the Chrome/Edge
# native-messaging host for the current user. Nothing needs admin rights.
#
# -ModelsRoot is a folder holding model version folders (each with
# model.safetensors and tells.json): by default %LOCALAPPDATA%\Tells\models.
# -Default writes Models\models.json choosing that version for slides and
# other apps (only used when the user has no models.json yet).
# -BinDir takes tells.exe and tells-host.exe from there instead of building.

param(
    [string[]]$Models = @(),
    [string]$ModelsRoot = "$env:LOCALAPPDATA\Tells\models",
    [string]$Default = "",
    [string]$BinDir = "",
    [string]$Out = "target\Tells",
    [switch]$Zip
)
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

if (-not $BinDir) {
    cargo build --release -p tells
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
    $BinDir = "target\release"
}

if (Test-Path $Out) { Remove-Item -Recurse -Force $Out }
New-Item -ItemType Directory -Force $Out | Out-Null
Copy-Item "$BinDir\tells.exe" $Out
Copy-Item "$BinDir\tells-host.exe" $Out
Copy-Item -Recurse "extensions\chrome" "$Out\ChromeExtension"
Copy-Item "LICENSE", "MODEL_LICENSE.md" $Out

$included = @()
foreach ($n in ($Models -join ",").Split(",", [StringSplitOptions]::RemoveEmptyEntries)) {
    $n = $n.Trim()
    $src = Join-Path $ModelsRoot $n
    if (-not (Test-Path "$src\model.safetensors") -or -not (Test-Path "$src\tells.json")) {
        throw "no model named $n in $ModelsRoot"
    }
    $dst = "$Out\Models\$n"
    New-Item -ItemType Directory -Force $dst | Out-Null
    # Model files only (the export folder may hold training leftovers).
    foreach ($f in "model.safetensors", "tells.json", "config.json", "tokenizer.json", "tokenizer_config.json", "special_tokens_map.json", "vocab.txt") {
        if (Test-Path "$src\$f") {
            Copy-Item "$src\$f" $dst
            # Keep modification times: the app orders versions by them.
            (Get-Item "$dst\$f").LastWriteTime = (Get-Item "$src\$f").LastWriteTime
        }
    }
    $included += $n
}
if ($Default) {
    if ($included -notcontains $Default) { throw "-Default $Default is not among -Models" }
    $sel = @{ slide = $Default; message = $Default } | ConvertTo-Json -Compress
    [IO.File]::WriteAllText((Join-Path (Resolve-Path "$Out\Models") "models.json"), "$sel`n")
}

if ($Zip) {
    $z = "target\Tells-windows.zip"
    if (Test-Path $z) { Remove-Item $z }
    Compress-Archive -Path "$Out\*" -DestinationPath $z
    Write-Host "zipped $z"
}
Write-Host "built $Out (models: $(if ($included) { $included -join ', ' } else { 'none' }))"
