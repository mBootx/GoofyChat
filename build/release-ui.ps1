# Live UI update from this PC: the interface is built ONCE on the build machine, its
# manifest is signed HERE (the key never leaves this PC), then it is published and the
# installed apps switch to it (within hours, or at their next start). No APK,
# installer or Flatpak build, no GitHub release.
#
#   powershell -ExecutionPolicy Bypass -File build\release-ui.ps1            publish the interface
#   powershell -ExecutionPolicy Bypass -File build\release-ui.ps1 -Apps      also build APK + setup.exe + Flatpak
#                                                                             from the SAME interface (dist/ on the server)
#   powershell -ExecutionPolicy Bypass -File build\release-ui.ps1 -Keygen    one time: create the signing key
#                                                                             and write proto\ui-signing.pub
#
# Before publishing, raise APP_VERSION in app/src/changelog.rs (and add its entry):
# the interface's version is what the server's MIN_APP_VERSION checks.
# Server changes still need their own deploy first, and a change to the shell (Kotlin,
# src-tauri, tauri.conf.json) needs -Apps and a GitHub release.
param([switch]$Apps, [switch]$Keygen, [switch]$RebuildTool)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$sshKey = "$HOME\.ssh\chat_deploy"
$hostName = "mboot@goofyfiles.duckdns.org"
$remote = "~/goofychat"
$signingKey = "$HOME\.goofychat\ui-signing.key"
$tool = Join-Path $root "build\bin\goofy-ui.exe"

function Invoke-Remote([string]$command) {
    & ssh.exe -i $sshKey $hostName "cd $remote && $command"
    if ($LASTEXITCODE -ne 0) { throw "échec sur le serveur : $command" }
}

function Send-Sources {
    $archive = Join-Path $env:TEMP "goofychat-sources.tgz"
    Push-Location $root
    try {
        & tar.exe -czf $archive `
            --exclude=target --exclude=dist --exclude=gen --exclude=icons --exclude=.gradle --exclude=build/outputs `
            --exclude=build/bin --exclude=.env --exclude=*.apk --exclude=*.log `
            app proto crypto server deploy docs build tools README.md
        if ($LASTEXITCODE -ne 0) { throw "tar a échoué" }
    } finally { Pop-Location }
    & scp.exe -q -i $sshKey $archive "${hostName}:/tmp/goofychat-sources.tgz"
    if ($LASTEXITCODE -ne 0) { throw "scp a échoué" }
    Remove-Item $archive
    Invoke-Remote "tar -xzf /tmp/goofychat-sources.tgz && rm /tmp/goofychat-sources.tgz"
}

# The Windows signing tool, cross-built on the server (it embeds proto\ui-signing.pub).
function Get-Tool([switch]$Force) {
    if ((Test-Path $tool) -and -not $Force) { return }
    Write-Host "== outil de signature (goofy-ui.exe), compilé sur le serveur"
    Invoke-Remote "sh build/build-tools-windows.sh"
    New-Item -ItemType Directory -Force (Split-Path $tool) | Out-Null
    & scp.exe -q -i $sshKey "${hostName}:$remote/dist/tools/goofy-ui.exe" $tool
    if ($LASTEXITCODE -ne 0) { throw "téléchargement de goofy-ui.exe impossible" }
}

if ($Keygen) {
    if (Test-Path $signingKey) { throw "$signingKey existe déjà. Supprimez-le seulement si vous voulez vraiment changer de clé." }
    Send-Sources
    Get-Tool -Force
    $public = (& $tool keygen $signingKey | Select-Object -Last 1).Trim()
    if ($LASTEXITCODE -ne 0 -or $public.Length -ne 64) { throw "keygen a échoué" }
    [IO.File]::WriteAllText((Join-Path $root "proto\ui-signing.pub"), "$public`n", (New-Object Text.UTF8Encoding $false))
    Write-Host "Clé créée : $signingKey"
    Write-Host "Clé publique écrite dans proto\ui-signing.pub : $public"
    Write-Host "SAUVEGARDEZ $signingKey (par exemple dans Documents\GoofyChat-key-backup)."
    Write-Host "Les applications doivent être recompilées une fois (-Apps) pour connaître cette clé."
    # The tool embeds the public key: rebuild it with the new one.
    Send-Sources
    Get-Tool -Force
    exit 0
}

if (-not (Test-Path $signingKey)) { throw "Pas de clé de signature : lancez d'abord release-ui.ps1 -Keygen." }

Write-Host "== envoi des sources"
Send-Sources
Write-Host "== interface (trunk, une seule fois)"
Invoke-Remote "sh build/build-ui.sh"
Get-Tool -Force:$RebuildTool

Write-Host "== signature sur ce PC"
$work = Join-Path $env:TEMP "goofychat-ui-sign"
Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
New-Item -ItemType Directory $work | Out-Null
$manifest = Join-Path $work "ui-manifest.json"
& scp.exe -q -i $sshKey "${hostName}:$remote/dist/ui/ui-manifest.json" $manifest
if ($LASTEXITCODE -ne 0) { throw "manifeste introuvable" }
& $tool sign $signingKey $manifest
if ($LASTEXITCODE -ne 0) { throw "signature refusée (mauvaise clé ? relancez avec -RebuildTool)" }
& scp.exe -q -i $sshKey (Join-Path $work "ui-manifest.sig") "${hostName}:$remote/dist/ui/ui-manifest.sig"
if ($LASTEXITCODE -ne 0) { throw "envoi de la signature impossible" }
Remove-Item -Recurse -Force $work

Write-Host "== publication"
Invoke-Remote "sh build/publish-ui.sh"

if ($Apps) {
    Write-Host "== applications avec cette même interface (APK, Windows, Flatpak)"
    Invoke-Remote "PREBUILT_UI=1 sh build/build-apk.sh"
    Invoke-Remote "PREBUILT_UI=1 sh build/build-windows.sh"
    Invoke-Remote "PREBUILT_UI=1 sh build/build-flatpak.sh"
    Write-Host "Paquets prêts dans $remote/dist sur le serveur (GoofyChat.apk, GoofyChat-setup.exe, GoofyChat.flatpak)."
}
Write-Host "Terminé."
