# Install a prebuilt lazyhand binary from GitHub Releases.
# While this repository is private, set GITHUB_TOKEN to a token that can read releases.
$ErrorActionPreference = 'Stop'

$Repo = 'itaywol/lazyhand'
if ($env:LAZYHAND_INSTALL_DIR) {
    $InstallDir = $env:LAZYHAND_INSTALL_DIR
} else {
    $InstallDir = Join-Path $env:USERPROFILE '.local\bin'
}

switch ($env:PROCESSOR_ARCHITECTURE) {
    'AMD64' { $Cpu = 'x86_64' }
    'ARM64' { throw 'unsupported architecture: ARM64' }
    default { throw "unsupported architecture: $($env:PROCESSOR_ARCHITECTURE)" }
}

$Target = "$Cpu-pc-windows-msvc"
$Headers = @{ 'User-Agent' = 'lazyhand-install' }
if ($env:GITHUB_TOKEN) {
    $Headers.Authorization = "Bearer $env:GITHUB_TOKEN"
}

if ($env:LAZYHAND_VERSION) {
    $Tag = $env:LAZYHAND_VERSION
    if ($Tag -notmatch '^v') { $Tag = "v$Tag" }
} else {
    $release = Invoke-RestMethod -Headers $Headers -Uri "https://api.github.com/repos/$Repo/releases/latest"
    $Tag = $release.tag_name
    if (-not $Tag) { throw 'could not find the latest release. If the repository is private, set GITHUB_TOKEN.' }
}

$Asset = "lazyhand-$Tag-$Target.zip"
$Base = "https://github.com/$Repo/releases/download/$Tag"
$Work = Join-Path ([System.IO.Path]::GetTempPath()) ("lazyhand-install-" + [guid]::NewGuid().ToString('n'))
New-Item -ItemType Directory -Path $Work | Out-Null

try {
    Invoke-WebRequest -Headers $Headers -Uri "$Base/$Asset" -OutFile (Join-Path $Work $Asset) -UseBasicParsing
    Invoke-WebRequest -Headers $Headers -Uri "$Base/SHA256SUMS" -OutFile (Join-Path $Work 'SHA256SUMS') -UseBasicParsing

    $expected = $null
    foreach ($line in Get-Content (Join-Path $Work 'SHA256SUMS')) {
        $parts = $line -split '\s+', 2
        if ($parts.Length -eq 2 -and $parts[1] -eq $Asset) { $expected = $parts[0].ToLower(); break }
    }
    if (-not $expected) { throw "SHA256SUMS has no entry for $Asset" }

    $actual = (Get-FileHash -Algorithm SHA256 (Join-Path $Work $Asset)).Hash.ToLower()
    if ($actual -ne $expected) { throw "checksum mismatch for $Asset" }

    Expand-Archive -Path (Join-Path $Work $Asset) -DestinationPath (Join-Path $Work 'out') -Force
    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Copy-Item (Join-Path $Work 'out\lazyhand.exe') (Join-Path $InstallDir 'lazyhand.exe') -Force
} finally {
    Remove-Item -Recurse -Force $Work
}

Write-Host "Installed $(Join-Path $InstallDir 'lazyhand.exe')"
& (Join-Path $InstallDir 'lazyhand.exe') --version
Write-Host ""
Write-Host "lazyhand init my-workflows && cd my-workflows && lazyhand run"
