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

    # The checksums ship with the release, so they only catch corruption. The attestation proves
    # the release workflow built the file. Native stderr must not throw under "Stop".
    $CanAttest = $false
    if (Get-Command gh -ErrorAction SilentlyContinue) {
        $CanAttest = & {
            $ErrorActionPreference = "Continue"
            gh attestation --help *> $null
            if ($LASTEXITCODE -ne 0) { return $false }
            gh auth status --hostname github.com *> $null
            $LASTEXITCODE -eq 0
        }
    }
    if ($env:FCG_SKIP_ATTESTATION -eq "1") {
        Write-Warning "Skipping the build attestation check (FCG_SKIP_ATTESTATION=1)."
    } elseif ($CanAttest) {
        & {
            $ErrorActionPreference = "Continue"
            gh attestation verify $ArchivePath --repo $Repo --signer-workflow "$Repo/.github/workflows/release.yml" | Out-Null
        }
        if ($LASTEXITCODE -ne 0) {
            throw "Build attestation check failed for $Asset. For a release published without attestations, set FCG_SKIP_ATTESTATION=1."
        }
        Write-Host "Verified the build attestation."
    } elseif ($env:FCG_REQUIRE_ATTESTATION -eq "1") {
        throw "FCG_REQUIRE_ATTESTATION=1 needs a signed-in GitHub CLI (gh auth login)."
    } else {
        Write-Warning "Checksum verified only. Sign in to the GitHub CLI (gh) to also verify who built it."
    }

    Expand-Archive -Path $ArchivePath -DestinationPath $TmpDir -Force
    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null

    $DestExe = Join-Path $InstallDir "fcg.exe"
    Copy-Item -Path (Join-Path $TmpDir "fcg.exe") -Destination $DestExe -Force

    # Read and write the registry value unexpanded: [Environment] would replace every %VAR% in
    # the user's PATH with its current value.
    $EnvKey = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey("Environment", $true)
    try {
        $UserPath = $EnvKey.GetValue("Path", "", [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        $Kind = if ($UserPath) { $EnvKey.GetValueKind("Path") } else { [Microsoft.Win32.RegistryValueKind]::ExpandString }
        $NormInstallDir = $InstallDir.Trim().TrimEnd('\')
        $Present = $UserPath -split ';' | Where-Object {
            [Environment]::ExpandEnvironmentVariables($_).Trim().TrimEnd('\') -ieq $NormInstallDir
        }
        if (-not $Present) {
            $NewPath = if ($UserPath) { "$($UserPath.TrimEnd(';'));$InstallDir" } else { $InstallDir }
            $EnvKey.SetValue("Path", $NewPath, $Kind)
            # Writing any variable through [Environment] tells running programs to reload.
            [Environment]::SetEnvironmentVariable("FCG_PATH_REFRESH", "1", "User")
            [Environment]::SetEnvironmentVariable("FCG_PATH_REFRESH", $null, "User")
            Write-Host "Added $InstallDir to your user PATH (restart your terminal to pick it up)."
        }
    } finally {
        $EnvKey.Close()
    }

    Write-Host "Installed fcg to $DestExe"
}
finally {
    Remove-Item -Path $TmpDir -Recurse -Force -ErrorAction SilentlyContinue
}
