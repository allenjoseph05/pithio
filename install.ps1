# Install the latest pithio release (or $env:PITHIO_VERSION, e.g. v0.1.0) on Windows: irm https://raw.githubusercontent.com/allenjoseph05/pithio/main/install.ps1 | iex
$ErrorActionPreference = "Stop"

$repo = "allenjoseph05/pithio"
$name = "pithio-x86_64-pc-windows-msvc"
$dest = if ($env:PITHIO_INSTALL_DIR) { $env:PITHIO_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "pithio\bin" }
$base = if ($env:PITHIO_VERSION) { "https://github.com/$repo/releases/download/$($env:PITHIO_VERSION)" } else { "https://github.com/$repo/releases/latest/download" }
$archive = "$name.zip"
$url = "$base/$archive"
$issues = "https://github.com/$repo/issues"
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("pithio-" + [guid]::NewGuid())

try {
    New-Item -ItemType Directory -Force -Path $tmp | Out-Null
    $zip = Join-Path $tmp "pithio.zip"
    $sums = Join-Path $tmp "SHA256SUMS"
    Write-Host "Downloading $url"
    Invoke-WebRequest -Uri $url -OutFile $zip -UseBasicParsing

    try {
        Invoke-WebRequest -Uri "$base/SHA256SUMS" -OutFile $sums -UseBasicParsing
    } catch {
        throw "pithio: could not download $base/SHA256SUMS, so the download cannot be checked.`nNothing was installed. Releases older than SHA256SUMS cannot be installed with this script; please report it at $issues"
    }
    $expected = $null
    foreach ($line in Get-Content -LiteralPath $sums) {
        if ($line -match '^([0-9a-fA-F]{64}) [ *](.+)$' -and $Matches[2] -eq $archive) { $expected = $Matches[1].ToLower(); break }
    }
    if (-not $expected) {
        throw "pithio: SHA256SUMS has no checksum for $archive.`nNothing was installed. Please report it at $issues"
    }
    $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash.ToLower()
    if ($actual -ne $expected) {
        throw "pithio: checksum mismatch for $archive`n  expected $expected`n  got      $actual`nNothing was installed. Please try again, or report it at $issues"
    }
    Write-Host "Checksum verified."

    New-Item -ItemType Directory -Force -Path $dest | Out-Null
    Expand-Archive -Path $zip -DestinationPath $tmp -Force
    Copy-Item -Path (Join-Path $tmp "$name\pithio.exe") -Destination (Join-Path $dest "pithio.exe") -Force
} finally {
    Remove-Item -Recurse -Force -Path $tmp -ErrorAction SilentlyContinue
}

$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
$others = @(($userPath -split ";") | Where-Object { $_ -and ($_.TrimEnd("\") -ne $dest.TrimEnd("\")) })
$wanted = (@($dest) + $others) -join ";"
if ($wanted -ne $userPath) {
    [Environment]::SetEnvironmentVariable("Path", $wanted, "User")
    Write-Host "Put $dest first on your PATH (open a new terminal for other windows to see it)."
}
$env:Path = (@($dest) + @(($env:Path -split ";") | Where-Object { $_ -and ($_.TrimEnd("\") -ne $dest.TrimEnd("\")) })) -join ";"
Write-Host ("Installed " + (& (Join-Path $dest "pithio.exe") --version) + " to $dest")

$machinePath = [Environment]::GetEnvironmentVariable("Path", "Machine")
$first = $null
foreach ($dir in (($machinePath + ";" + $wanted) -split ";" | Where-Object { $_ })) {
    foreach ($file in "pithio.exe", "pithio.cmd", "pithio.bat", "pithio.ps1") {
        $candidate = Join-Path $dir $file
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { $first = $candidate; break }
    }
    if ($first) { break }
}
if ($first -and ((Split-Path -Parent $first).TrimEnd("\") -ne $dest.TrimEnd("\"))) {
    $lower = $first.ToLower()
    $fix = if ($lower -match "\\\.cargo\\") { "cargo uninstall pithio" }
           elseif ($lower -match "\\npm\\|node_modules") { "npm uninstall -g pithio" }
           elseif ($lower -match "python|\\scripts\\|pipx") { "pip uninstall pithio" }
           else { "delete or rename $first" }
    $other = try { & $first --version } catch { "unknown version" }
    Write-Host ""
    Write-Host "Warning: another pithio comes first, so typing 'pithio' would run it: $first ($other)." -ForegroundColor Yellow
    Write-Host "Remove it with: $fix   then open a new terminal." -ForegroundColor Yellow
    Write-Host ""
}
Write-Host "Next: pithio setup   (connects every coding agent on this computer; or one: pithio setup codex)"
