# why: detached-signature-verified PowerShell installer pulling from https://get.helmroom.dev
param(
  [string]$Version = "latest",
  [string]$BinDir = "$env:LOCALAPPDATA\helmroom\bin",
  [switch]$NoRunDemo,
  [switch]$Uninstall,
  [switch]$PurgeData
)

$ErrorActionPreference = "Stop"

$Slug = "helmroom"
$BaseUrl = "https://get.helmroom.dev"
$SignerIdentity = "release@agentoss.org"
$SignNamespace = "agentoss-release"
$AllowedSigners = @'
release@agentoss.org namespaces="agentoss-release" ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBMrdSYLBZWaQgO4WOl00abt04bTMEe2we2Z8uOQH/rYv/XVSTiK42z2TlhLn3ZYpcekBecAFqTJuVkOJ5JvOvLU=
release@agentoss.org namespaces="agentoss-release" ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBPgbvJxlLB1rXyDaTJ2s2CBWQrOzMBv7tqCkdUP9Eo9whoEuFv6HIR+iTS2xruaj7oGCwD0fZz81Mxs/HSFnjiM=
'@
$WindowsBins = @("helmroom.exe", "helmroomd.exe")
$OptionalWindowsBins = @("helmroom-desktop.exe")

if ($Uninstall) {
  foreach ($b in ($WindowsBins + $OptionalWindowsBins)) {
    $target = Join-Path $BinDir $b
    if (Test-Path $target) {
      Remove-Item -Force $target
      Write-Host "Removed $target"
    }
  }
  $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
  if ($userPath) {
    $filtered = ($userPath -split ";" | Where-Object { $_ -and $_ -ne $BinDir }) -join ";"
    if ($filtered -ne $userPath) {
      [Environment]::SetEnvironmentVariable("Path", $filtered, "User")
      Write-Host "Removed $BinDir from user PATH"
    }
  }
  if ($PurgeData) {
    foreach ($dir in @((Join-Path $env:APPDATA $Slug), (Join-Path $env:LOCALAPPDATA $Slug), (Join-Path $env:APPDATA "org.agentoss.$Slug"))) {
      if (Test-Path $dir) {
        Remove-Item -Recurse -Force $dir
        Write-Host "Purged $dir"
      }
    }
  } else {
    Write-Host "Preserved local config/state directories (pass -PurgeData to remove them)."
  }
  exit 0
}

$sshKeygen = Get-Command ssh-keygen -ErrorAction SilentlyContinue
if (-not $sshKeygen) {
  throw "OpenSSH ssh-keygen is required to verify signed releases (built into Windows 10/11)."
}

# why: a script, a CI job or a redirected run gets the same plain lines as always, and nothing there waits for a key
function Test-PersonIsHere {
  if ($NoRunDemo -or $env:CI -or $env:NO_COLOR) { return $false }
  if (-not [Environment]::UserInteractive) { return $false }
  try {
    return -not ([Console]::IsInputRedirected -or [Console]::IsOutputRedirected)
  } catch {
    return $false
  }
}

# why: -Version can install a release from before the guided setup, which has none to offer
function Test-HasSetup([string]$Cli, [string]$Tag) {
  $before = $ErrorActionPreference
  try {
    # why: with "Stop", Windows PowerShell turns a line on stderr of a redirected program into an error of its own
    $ErrorActionPreference = "Continue"
    & $Cli setup --installed-version $Tag --help 2>&1 | Out-Null
    return ($LASTEXITCODE -eq 0)
  } catch {
    return $false
  } finally {
    $ErrorActionPreference = $before
  }
}

# why: an update replaces the files, but a Helmroom that runs on this computer stays the old version until it restarts
function Write-Restart([string]$Cli, [string]$Tag) {
  $before = $ErrorActionPreference
  $said = $null
  $code = -1
  try {
    $ErrorActionPreference = "Continue"
    $said = (& $Cli status --json 2>$null | Out-String) | ConvertFrom-Json
    $code = $LASTEXITCODE
  } catch {
    $said = $null
  } finally {
    $ErrorActionPreference = $before
  }
  if (-not $said) {
    Write-Host "`nIf Helmroom is running, restart it with:`n  $Slug restart"
  } elseif ($code -eq 0 -and $said.daemon_version -ne $Tag -and $said.url -match "//(127\.0\.0\.1|localhost|\[::1\])") {
    Write-Host "`nHelmroom still runs the old version. Restart it with:`n  $Slug restart"
  } else {
    Write-Host "`nOpen Helmroom:`n  $Slug open"
  }
}

$HadOne = Test-Path (Join-Path $BinDir "$Slug.exe")
# why: Windows PowerShell redraws its progress bar for every block of a download, which makes a download many times slower
$ProgressBefore = $ProgressPreference
$ProgressPreference = "SilentlyContinue"

$WorkDir = Join-Path ([System.IO.Path]::GetTempPath()) ("$Slug-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $WorkDir | Out-Null

function Verify-SshSig([string]$DataFile, [string]$SigFile, [string]$SignersFile) {
  $psi = New-Object System.Diagnostics.ProcessStartInfo
  $psi.FileName = $sshKeygen.Source
  $psi.Arguments = "-Y verify -f `"$SignersFile`" -I $SignerIdentity -n $SignNamespace -s `"$SigFile`""
  $psi.RedirectStandardInput = $true
  $psi.RedirectStandardOutput = $true
  $psi.RedirectStandardError = $true
  $psi.UseShellExecute = $false
  $proc = [System.Diagnostics.Process]::Start($psi)
  $bytes = [System.IO.File]::ReadAllBytes($DataFile)
  $proc.StandardInput.BaseStream.Write($bytes, 0, $bytes.Length)
  $proc.StandardInput.Close()
  $stderr = $proc.StandardError.ReadToEnd()
  $proc.WaitForExit()
  if ($proc.ExitCode -ne 0) {
    throw "OpenSSH signature verification failed for ${DataFile}: $stderr"
  }
}

try {
  $SignersFile = Join-Path $WorkDir "allowed_signers"
  Set-Content -Path $SignersFile -Value $AllowedSigners -Encoding Ascii

  if ($Version -eq "latest") {
    $RelJson = Join-Path $WorkDir "releases.json"
    $RelSig = Join-Path $WorkDir "releases.json.sig"
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/releases.json" -OutFile $RelJson
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/releases.json.sig" -OutFile $RelSig
    Verify-SshSig $RelJson $RelSig $SignersFile
    $doc = Get-Content -Raw $RelJson | ConvertFrom-Json
    $Version = $doc.latest
    if (-not $Version) { throw "Signed releases.json missing latest version." }
  }
  if (-not $Version.StartsWith("v")) {
    $Version = "v$Version"
  }

  $Archive = "$Slug-x86_64-pc-windows-msvc.zip"
  $RelUrl = "$BaseUrl/$Version"
  $SumsFile = Join-Path $WorkDir "SHA256SUMS"
  $SumsSig = Join-Path $WorkDir "SHA256SUMS.sig"
  $ArchiveFile = Join-Path $WorkDir $Archive

  Write-Host "Downloading $Archive ($Version) from $BaseUrl..."
  Invoke-WebRequest -UseBasicParsing -Uri "$RelUrl/SHA256SUMS" -OutFile $SumsFile
  Invoke-WebRequest -UseBasicParsing -Uri "$RelUrl/SHA256SUMS.sig" -OutFile $SumsSig
  Invoke-WebRequest -UseBasicParsing -Uri "$RelUrl/$Archive" -OutFile $ArchiveFile

  Verify-SshSig $SumsFile $SumsSig $SignersFile

  $ExpectedSha = $null
  foreach ($line in Get-Content $SumsFile) {
    $parts = $line.Trim() -split "\s+"
    if ($parts.Length -ge 2 -and ($parts[1].TrimStart("*") -eq $Archive)) {
      $ExpectedSha = $parts[0].ToLowerInvariant()
      break
    }
  }
  if (-not $ExpectedSha) { throw "$Archive not listed in signed SHA256SUMS." }

  $ActualSha = (Get-FileHash -Path $ArchiveFile -Algorithm SHA256).Hash.ToLowerInvariant()
  if ($ActualSha -ne $ExpectedSha) {
    throw "SHA-256 mismatch for $Archive (expected $ExpectedSha, got $ActualSha)."
  }

  $UnpackDir = Join-Path $WorkDir "unpack"
  Expand-Archive -Path $ArchiveFile -DestinationPath $UnpackDir -Force
  New-Item -ItemType Directory -Force -Path $BinDir | Out-Null

  foreach ($b in $WindowsBins) {
    $src = Join-Path $UnpackDir $b
    if (-not (Test-Path $src)) { throw "Expected binary $b missing from $Archive." }
    Copy-Item -Force $src (Join-Path $BinDir $b)
  }

  foreach ($b in $OptionalWindowsBins) {
    $src = Join-Path $UnpackDir $b
    if (Test-Path $src) {
      Copy-Item -Force $src (Join-Path $BinDir $b)
    }
  }

  $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
  if (-not $userPath -or ($userPath -split ";" -notcontains $BinDir)) {
    $newPath = if ($userPath) { "$userPath;$BinDir" } else { $BinDir }
    [Environment]::SetEnvironmentVariable("Path", $newPath, "User")
    Write-Host "Added $BinDir to your user PATH (open a new terminal to use $Slug directly)."
  }
  # why: the commands named below should also work in the terminal that ran the installer
  if (($env:Path -split ";") -notcontains $BinDir) {
    $env:Path = "$env:Path;$BinDir"
  }

  Write-Host "Verified OpenSSH signature + SHA-256 and installed $Slug $Version into $BinDir"
  $Cli = Join-Path $BinDir "$Slug.exe"
  $Tag = $Version.TrimStart("v")
  if ($HadOne) {
    Write-Restart $Cli $Tag
  } elseif (-not (Test-HasSetup $Cli $Tag)) {
    Write-Host "`nOpen Helmroom:`n  $Slug open`nOr try a 5-second demo:`n  $Slug demo --once"
  } elseif (Test-PersonIsHere) {
    Write-Host ""
    & $Cli setup --installed-version $Tag
  } else {
    Write-Host "`nSet up Helmroom:`n  $Slug setup`nThen open it:`n  $Slug open"
  }
} finally {
  $ProgressPreference = $ProgressBefore
  Remove-Item -Recurse -Force $WorkDir -ErrorAction SilentlyContinue
}
