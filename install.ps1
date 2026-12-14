$ErrorActionPreference = "Stop"

$Repo = if ($env:FCG_REPO) { $env:FCG_REPO } else { "TechDev009/fast-code-graph" }
$Version = if ($env:FCG_VERSION) { $env:FCG_VERSION } else { "latest" }
$InstallDir = if ($env:FCG_INSTALL_DIR) { $env:FCG_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "fcg\bin" }

[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

if ($Repo -notmatch '^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$') {
    throw "Invalid FCG_REPO format: $Repo"
}
if ($Version -notmatch '^[A-Za-z0-9._-]+$') {
    throw "Invalid FCG_VERSION format: $Version"
}

$Target = "x86_64-pc-windows-msvc"
$Asset = "fcg-$Target.zip"

$BaseUrl = if ($Version -eq "latest") {
    "https://github.com/$Repo/releases/latest/download"
} else {
    "https://github.com/$Repo/releases/download/$Version"
}

$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("fcg-install-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null

try {
    $ArchivePath = Join-Path $TmpDir $Asset
    $SumsPath = Join-Path $TmpDir "SHA256SUMS.txt"

    Write-Host "Downloading $Asset from $BaseUrl..."
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/$Asset" -OutFile $ArchivePath
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath

    $ExpectedLine = Get-Content $SumsPath | Where-Object { $_ -match "(\s|\*)$([regex]::Escape($Asset))$" } | Select-Object -First 1
    if (-not $ExpectedLine) {
        throw "Checksum entry for $Asset not found in SHA256SUMS.txt"
    }
    $Expected = ($ExpectedLine -split '\s+')[0].ToLowerInvariant()
    $Actual = (Get-FileHash -Algorithm SHA256 -Path $ArchivePath).Hash.ToLowerInvariant()

    if ($Expected -ne $Actual) {
        throw "SHA-256 mismatch! expected=$Expected actual=$Actual"
    }

    Expand-Archive -Path $ArchivePath -DestinationPath $TmpDir -Force
    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null

    $DestExe = Join-Path $InstallDir "fcg.exe"
    Copy-Item -Path (Join-Path $TmpDir "fcg.exe") -Destination $DestExe -Force

    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $PathEntries = if ([string]::IsNullOrEmpty($UserPath)) { @() } else { $UserPath -split ';' | ForEach-Object { $_.Trim().TrimEnd('\') } }
    $NormInstallDir = $InstallDir.Trim().TrimEnd('\')
    if (-not ($PathEntries | Where-Object { $_ -ieq $NormInstallDir })) {
        $NewPath = if ([string]::IsNullOrEmpty($UserPath)) { $InstallDir } else { "$UserPath;$InstallDir" }
        [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
        Write-Host "Added $InstallDir to your user PATH (restart your terminal to pick it up)."
    }

    Write-Host "Installed fcg to $DestExe"
}
finally {
    Remove-Item -Path $TmpDir -Recurse -Force -ErrorAction SilentlyContinue
}
