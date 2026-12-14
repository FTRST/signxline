# Signs one file for Windows.
#
#   powershell -File release/sign-windows.ps1 <file>
#
# Tauri's bundler calls this in a release, for the app, the installer, its plugins and the
# uninstaller (tauri.release.conf.json). Exit code 0 only if the file is signed and has a
# timestamp. After any other one the bundler stops.
#
# This file has plain ASCII only. Windows' own PowerShell would read anything else wrongly.

param([string] $File)

$ErrorActionPreference = "Stop"

function Stop-WithError([string] $Message) {
  [Console]::Error.WriteLine("sign-windows.ps1: $Message")
  exit 1
}

if ([string]::IsNullOrEmpty($File) -or $args.Count -ne 0) {
  Stop-WithError "usage: powershell -File release/sign-windows.ps1 <file>"
}
if (-not (Test-Path -LiteralPath $File -PathType Leaf)) {
  Stop-WithError "there is no such file: $File"
}

# The maintainer replaces the last line with the call of the provider's program, when one is
# chosen (spec section 9, question 3). It must:
# - sign with SHA-256, and ask for a timestamp. Without one, the signature ends with the
#   certificate.
# - read the secrets from the environment. The step "Sign and package the app" of
#   .github/workflows/desktop-release.yml gives them, and nothing else has them. If the
#   provider needs others, change their names there, in the step before that checks them, and
#   in release/workflows.test.mjs.
# - never print a secret, also not as part of a command.
# - look at $LASTEXITCODE and call Stop-WithError if it isn't 0. PowerShell goes on after a
#   program that failed.
Stop-WithError "no signing provider is configured"
