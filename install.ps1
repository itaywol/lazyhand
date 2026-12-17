# Install a prebuilt lazyhand binary from GitHub Releases.
# Set GITHUB_TOKEN when installing from a private repo or to avoid GitHub API rate limits.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

if ($PSVersionTable.PSVersion.Major -lt 6) {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
}

$Repo = 'itaywol/lazyhand'
if ($env:LAZYHAND_INSTALL_DIR) {
    $InstallDir = $env:LAZYHAND_INSTALL_DIR.TrimEnd('\', '/')
} else {
    $InstallDir = Join-Path $env:USERPROFILE '.local\bin'
}

switch ($env:PROCESSOR_ARCHITECTURE) {
    'AMD64' { $Cpu = 'x86_64' }
    'ARM64' { throw 'unsupported architecture: ARM64' }
    default { throw "unsupported architecture: $($env:PROCESSOR_ARCHITECTURE)" }
}

$Target = "$Cpu-pc-windows-msvc"

function Test-TargetAsset {
    param([string]$Name, [string]$TagName, [string]$AssetTarget)
    $prefix = "lazyhand-$TagName-$AssetTarget."
    return $Name.StartsWith($prefix)
}

function Get-ReleaseTargets {
    param($Release, [string]$TagName)
    $prefix = "lazyhand-$TagName-"
    $targets = New-Object System.Collections.Generic.List[string]
    foreach ($asset in @($Release.assets)) {
        if ($null -eq $asset -or [string]::IsNullOrEmpty($asset.name)) { continue }
        $name = [string]$asset.name
        if (-not $name.StartsWith($prefix)) { continue }
        $rest = $name.Substring($prefix.Length)
        if ($rest.EndsWith('.tar.gz')) {
            $targets.Add($rest.Substring(0, $rest.Length - 7))
        } elseif ($rest.EndsWith('.zip')) {
            $targets.Add($rest.Substring(0, $rest.Length - 4))
        }
    }
    return $targets
}

function Fail-Resolve {
    param([int]$Status, [string]$TagName)
    if (-not $env:GITHUB_TOKEN -and ($Status -eq 401 -or $Status -eq 404)) {
        throw "could not resolve lazyhand version (HTTP $Status). The repository may be private; set GITHUB_TOKEN."
    }
    if ($Status -eq 403) {
        throw 'could not resolve lazyhand version (HTTP 403 rate limit).'
    }
    if ($env:LAZYHAND_VERSION -and $Status -eq 404) {
        throw "no release found for $TagName (HTTP 404)."
    }
    if ($Status -eq 0) {
        throw 'could not resolve lazyhand version (HTTP 000). Could not reach GitHub.'
    }
    throw "could not resolve lazyhand version (HTTP $Status)."
}

function Invoke-GitHubApi {
    param([string]$Uri)
    $headers = @{
        'User-Agent' = 'lazyhand-install'
        'Accept'     = 'application/vnd.github+json'
    }
    if ($env:GITHUB_TOKEN) {
        $headers['Authorization'] = "Bearer $($env:GITHUB_TOKEN)"
    }
    try {
        $response = Invoke-WebRequest -Headers $headers -Uri $Uri -UseBasicParsing
        $json = $null
        if ($response.Content) {
            $json = $response.Content | ConvertFrom-Json
        }
        return [pscustomobject]@{ Status = [int]$response.StatusCode; Json = $json }
    } catch {
        $status = 0
        $resp = $_.Exception.Response
        if (-not $resp -and $_.Exception.InnerException) {
            $resp = $_.Exception.InnerException.Response
        }
        if ($resp -and $null -ne $resp.StatusCode) {
            $status = [int]$resp.StatusCode
        } elseif ($_.Exception.StatusCode) {
            try { $status = [int]$_.Exception.StatusCode } catch { $status = 0 }
        }
        return [pscustomobject]@{ Status = $status; Json = $null }
    }
}

function Save-BrowserAsset {
    param([string]$Uri, [string]$Dest, [switch]$WithToken)
    $headers = @{ 'User-Agent' = 'lazyhand-install' }
    if ($WithToken) {
        $headers['Authorization'] = "Bearer $($env:GITHUB_TOKEN)"
    }
    Invoke-WebRequest -Headers $headers -Uri $Uri -OutFile $Dest -UseBasicParsing
}

function Save-ApiAsset {
    param([string]$Uri, [string]$Dest, [string]$Token)
    Add-Type -AssemblyName System.Net.Http
    $handler = New-Object System.Net.Http.HttpClientHandler
    $handler.AllowAutoRedirect = $false
    $client = New-Object System.Net.Http.HttpClient($handler)
    $next = $null
    try {
        $client.Timeout = [TimeSpan]::FromMinutes(5)
        [void]$client.DefaultRequestHeaders.TryAddWithoutValidation('User-Agent', 'lazyhand-install')
        [void]$client.DefaultRequestHeaders.TryAddWithoutValidation('Accept', 'application/octet-stream')
        [void]$client.DefaultRequestHeaders.TryAddWithoutValidation('Authorization', "Bearer $Token")
        $response = $client.GetAsync($Uri).GetAwaiter().GetResult()
        try {
            $code = [int]$response.StatusCode
            if ($code -ge 300 -and $code -lt 400) {
                $next = [string]$response.Headers.Location
                if (-not $next) { throw "asset download failed (HTTP $code)" }
            } elseif (-not $response.IsSuccessStatusCode) {
                throw "asset download failed (HTTP $code)"
            } else {
                $stream = [System.IO.File]::Create($Dest)
                try { $null = $response.Content.CopyToAsync($stream).GetAwaiter().GetResult() }
                finally { $stream.Dispose() }
                return
            }
        } finally {
            $response.Dispose()
        }
    } finally {
        $client.Dispose()
    }

    $client2 = New-Object System.Net.Http.HttpClient
    try {
        $client2.Timeout = [TimeSpan]::FromMinutes(5)
        [void]$client2.DefaultRequestHeaders.TryAddWithoutValidation('User-Agent', 'lazyhand-install')
        $response2 = $client2.GetAsync($next).GetAwaiter().GetResult()
        try {
            if (-not $response2.IsSuccessStatusCode) {
                throw "asset download failed (HTTP $([int]$response2.StatusCode))"
            }
            $stream = [System.IO.File]::Create($Dest)
            try { $null = $response2.Content.CopyToAsync($stream).GetAwaiter().GetResult() }
            finally { $stream.Dispose() }
        } finally {
            $response2.Dispose()
        }
    } finally {
        $client2.Dispose()
    }
}

function Save-ReleaseFile {
    param($Asset, [string]$Dest)
    $name = [string]$Asset.name
    if ($env:GITHUB_TOKEN) {
        $saved = $false
        if ($Asset.browser_download_url) {
            try {
                Save-BrowserAsset -Uri ([string]$Asset.browser_download_url) -Dest $Dest -WithToken
                $saved = $true
            } catch {
                if (Test-Path -LiteralPath $Dest) {
                    Remove-Item -LiteralPath $Dest -Force
                }
            }
        }
        if (-not $saved) {
            if (-not $Asset.url) { throw "failed to download $name" }
            try {
                Save-ApiAsset -Uri ([string]$Asset.url) -Dest $Dest -Token $env:GITHUB_TOKEN
            } catch {
                if (Test-Path -LiteralPath $Dest) {
                    Remove-Item -LiteralPath $Dest -Force
                }
                throw "failed to download $name"
            }
        }
        return
    }
    try {
        Save-BrowserAsset -Uri ([string]$Asset.browser_download_url) -Dest $Dest
    } catch {
        if (Test-Path -LiteralPath $Dest) {
            Remove-Item -LiteralPath $Dest -Force
        }
        throw "failed to download $name"
    }
}

function Find-NamedAsset {
    param($Release, [string]$Name)
    foreach ($asset in @($Release.assets)) {
        if ($null -ne $asset -and [string]$asset.name -eq $Name) { return $asset }
    }
    return $null
}

if ($env:LAZYHAND_VERSION) {
    $Tag = [string]$env:LAZYHAND_VERSION
    if ($Tag -notmatch '^v') { $Tag = "v$Tag" }
    $encoded = [uri]::EscapeDataString($Tag)
    $fetched = Invoke-GitHubApi "https://api.github.com/repos/$Repo/releases/tags/$encoded"
    if ($fetched.Status -ne 200 -or $null -eq $fetched.Json) {
        Fail-Resolve -Status $fetched.Status -TagName $Tag
    }
    $Release = $fetched.Json
    if ($Release.tag_name) { $Tag = [string]$Release.tag_name }
} else {
    $latest = Invoke-GitHubApi "https://api.github.com/repos/$Repo/releases/latest"
    $Release = $null
    if ($latest.Status -eq 200 -and $latest.Json -and $latest.Json.tag_name) {
        $Release = $latest.Json
        $Tag = [string]$Release.tag_name
    } elseif ($latest.Status -ne 404) {
        Fail-Resolve -Status $latest.Status -TagName ''
    }
    if ($null -eq $Release) {
        $list = Invoke-GitHubApi "https://api.github.com/repos/$Repo/releases?per_page=30"
        if ($list.Status -ne 200) {
            Fail-Resolve -Status $list.Status -TagName ''
        }
        $items = @()
        if ($null -ne $list.Json) { $items = @($list.Json) }
        foreach ($item in $items) {
            if ($null -eq $item -or $item.draft) { continue }
            $tagName = [string]$item.tag_name
            if (-not $tagName) { continue }
            foreach ($asset in @($item.assets)) {
                if ($null -eq $asset) { continue }
                if (Test-TargetAsset -Name ([string]$asset.name) -TagName $tagName -AssetTarget $Target) {
                    $Release = $item
                    $Tag = $tagName
                    break
                }
            }
            if ($null -ne $Release) { break }
        }
        if ($null -eq $Release) { throw 'no releases found.' }
        Write-Host "No stable release yet; installing prerelease $Tag"
    }
}

$assetPrefix = "lazyhand-$Tag-$Target."
$Binary = $null
foreach ($asset in @($Release.assets)) {
    if ($null -eq $asset) { continue }
    if (([string]$asset.name).StartsWith($assetPrefix)) {
        $Binary = $asset
        break
    }
}
if ($null -eq $Binary) {
    $available = @(Get-ReleaseTargets -Release $Release -TagName $Tag)
    $shown = if ($available.Count -gt 0) { $available -join ', ' } else { '(none)' }
    throw "no lazyhand asset for $Tag (target $Target). available targets: $shown"
}
$Sums = Find-NamedAsset -Release $Release -Name 'SHA256SUMS'
if ($null -eq $Sums) { throw "no SHA256SUMS asset for $Tag" }

$Work = Join-Path ([System.IO.Path]::GetTempPath()) ("lazyhand-install-" + [guid]::NewGuid().ToString('n'))
New-Item -ItemType Directory -Path $Work | Out-Null
try {
    $assetPath = Join-Path $Work ([string]$Binary.name)
    $sumsPath = Join-Path $Work 'SHA256SUMS'
    Save-ReleaseFile -Asset $Binary -Dest $assetPath
    Save-ReleaseFile -Asset $Sums -Dest $sumsPath

    $expected = $null
    foreach ($line in Get-Content -Path $sumsPath) {
        $trimmed = $line.TrimEnd("`r")
        $parts = $trimmed -split '\s+', 2
        if ($parts.Length -eq 2 -and $parts[1] -eq [string]$Binary.name) {
            $expected = $parts[0].ToLower()
            break
        }
    }
    if (-not $expected) { throw "SHA256SUMS has no entry for $($Binary.name)" }

    $actual = (Get-FileHash -Algorithm SHA256 -Path $assetPath).Hash.ToLower()
    if ($actual -ne $expected) { throw "checksum mismatch for $($Binary.name)" }

    $out = Join-Path $Work 'out'
    New-Item -ItemType Directory -Path $out | Out-Null
    # The published .zip asset is a tar archive. tar.exe detects the format and also extracts a real zip.
    $tarCmd = $null
    if ($env:SystemRoot) {
        $systemTar = Join-Path $env:SystemRoot 'System32\tar.exe'
        if (Test-Path -LiteralPath $systemTar) { $tarCmd = $systemTar }
    }
    if (-not $tarCmd) {
        $found = Get-Command tar.exe -ErrorAction SilentlyContinue
        if ($found) { $tarCmd = $found.Source }
    }
    if (-not $tarCmd) { throw 'tar.exe is required to extract the lazyhand archive' }
    & $tarCmd -xf $assetPath -C $out
    if ($LASTEXITCODE -ne 0) { throw "failed to extract $($Binary.name)" }
    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Copy-Item (Join-Path $out 'lazyhand.exe') (Join-Path $InstallDir 'lazyhand.exe') -Force
} finally {
    if (Test-Path -LiteralPath $Work) {
        Remove-Item -LiteralPath $Work -Recurse -Force
    }
}

$installed = Join-Path $InstallDir 'lazyhand.exe'
Write-Host "Installed $installed"
& $installed --version

$onPath = $false
foreach ($entry in ($env:Path -split ';')) {
    if ([string]::IsNullOrWhiteSpace($entry)) { continue }
    if ($entry.TrimEnd('\', '/') -ieq $InstallDir) { $onPath = $true }
}
if (-not $onPath) {
    $shownDir = $InstallDir.Replace("'", "''")
    Write-Host ''
    Write-Host "$InstallDir is not on PATH."
    Write-Host 'Add it for your user, then open a new terminal:'
    Write-Host "  [Environment]::SetEnvironmentVariable('Path', [Environment]::GetEnvironmentVariable('Path', 'User') + ';$shownDir', 'User')"
}

Write-Host ''
Write-Host 'Next:'
Write-Host '  lazyhand init'
Write-Host '  lazyhand new my-workflows'
Write-Host '  cd my-workflows'
Write-Host '  lazyhand run "check git status"'
