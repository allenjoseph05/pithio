# Install the latest pithio release (or $env:PITHIO_VERSION, e.g. v0.1.0) on Windows: irm https://raw.githubusercontent.com/allenjoseph05/pithio/main/install.ps1 | iex
$ErrorActionPreference = "Stop"

$repo = "allenjoseph05/pithio"
$name = "pithio-x86_64-pc-windows-msvc"
$dest = if ($env:PITHIO_INSTALL_DIR) { $env:PITHIO_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "pithio\bin" }
$url = if ($env:PITHIO_VERSION) { "https://github.com/$repo/releases/download/$($env:PITHIO_VERSION)/$name.zip" } else { "https://github.com/$repo/releases/latest/download/$name.zip" }
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("pithio-" + [guid]::NewGuid())

try {
    New-Item -ItemType Directory -Force -Path $tmp, $dest | Out-Null
    Write-Host "Downloading $url"
    Invoke-WebRequest -Uri $url -OutFile (Join-Path $tmp "pithio.zip") -UseBasicParsing
    Expand-Archive -Path (Join-Path $tmp "pithio.zip") -DestinationPath $tmp -Force
    Copy-Item -Path (Join-Path $tmp "$name\pithio.exe") -Destination (Join-Path $dest "pithio.exe") -Force
} finally {
    Remove-Item -Recurse -Force -Path $tmp -ErrorAction SilentlyContinue
}

$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
if (-not (($userPath -split ";") -contains $dest)) {
    [Environment]::SetEnvironmentVariable("Path", (($userPath.TrimEnd(";"), $dest) -join ";").TrimStart(";"), "User")
    $env:Path = "$env:Path;$dest"
    Write-Host "Added $dest to your PATH (open a new terminal for other windows to see it)."
}
Write-Host ("Installed " + (& (Join-Path $dest "pithio.exe") --version) + " to $dest")
Write-Host "Next: pithio setup   (connects every coding agent on this computer; or one: pithio setup codex)"
