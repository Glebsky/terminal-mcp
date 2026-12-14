# SPEC-020 FR-4: signs our own executables, SHA-256 with an RFC3161 timestamp. Provider-neutral:
# the first provider is a PFX in the secrets SIGN_PFX_BASE64 and SIGN_PFX_PASSWORD. Without them the
# step is skipped and prints UNSIGNED. With them, a signature that is not Valid fails the step.
# The PFX file is removed whatever happens. Secrets are never printed.
#   pwsh scripts/release/sign-windows.ps1 -Files a.exe,b.exe
param(
  [Parameter(Mandatory = $true)][string[]]$Files,
  [string]$Timestamp = 'http://timestamp.digicert.com'
)
$ErrorActionPreference = 'Stop'

foreach ($file in $Files) {
  if (-not (Test-Path -LiteralPath $file)) { Write-Output "::error::nothing to sign at $file"; exit 1 }
  if ((Split-Path -Leaf $file) -ieq 'node.exe') { Write-Output "::error::node.exe is not ours and is not signed"; exit 1 }
}

if ([string]::IsNullOrEmpty($env:SIGN_PFX_BASE64)) {
  Write-Output 'UNSIGNED: no signing provider is configured'
  if ($env:GITHUB_OUTPUT) { 'signed=false' | Out-File -FilePath $env:GITHUB_OUTPUT -Append -Encoding utf8 }
  exit 0
}

$kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
$signtool = Get-ChildItem -Path $kits -Filter signtool.exe -Recurse -ErrorAction SilentlyContinue |
  Where-Object { $_.FullName -match '\\x64\\' } | Sort-Object FullName -Descending | Select-Object -First 1
if (-not $signtool) { Write-Output '::error::signtool.exe is not found in the Windows SDK'; exit 1 }

$pfx = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString('N') + '.pfx')
try {
  [IO.File]::WriteAllBytes($pfx, [Convert]::FromBase64String($env:SIGN_PFX_BASE64))
  foreach ($file in $Files) {
    & $signtool.FullName sign /fd sha256 /td sha256 /tr $Timestamp /f $pfx /p $env:SIGN_PFX_PASSWORD $file *> $null
    if ($LASTEXITCODE -ne 0) { Write-Output "::error::signtool failed on $(Split-Path -Leaf $file)"; exit 1 }
    $signature = Get-AuthenticodeSignature -LiteralPath $file
    if ($signature.Status -ne 'Valid') { Write-Output "::error::$(Split-Path -Leaf $file): signature is $($signature.Status)"; exit 1 }
    if (-not $signature.TimeStamperCertificate) { Write-Output "::error::$(Split-Path -Leaf $file): no timestamp"; exit 1 }
    Write-Output "SIGNED: $(Split-Path -Leaf $file) by $($signature.SignerCertificate.Subject)"
  }
  if ($env:GITHUB_OUTPUT) { 'signed=true' | Out-File -FilePath $env:GITHUB_OUTPUT -Append -Encoding utf8 }
} finally {
  if (Test-Path -LiteralPath $pfx) { Remove-Item -LiteralPath $pfx -Force }
}
