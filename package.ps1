# Builds a vi-bench package: one folder (and zip) that runs on a PC with nothing installed.
#
#   dist\vi-bench\
#     vi-bench.exe            the launcher (GUI)
#     vibench-shot.exe        screenshot helper (the engine calls it)
#     README.txt, AGENTS.md   the short guide; the command line and how to add a build
#     engine\                 bench.py and friends, the scene script, the build modules
#       python\               the official embeddable Python (python.org)
#       presentmon\           PresentMon (MIT), from its official release
#       plugin\               the in-game agent (vibench_agent.dll)
#     third_party\            CREDITS.txt and every licence
#
# Not shipped: VISE (Prepare downloads it from its official release), fonts (Prepare copies the PC's own), anything
# from the game or a runner.
#
# Needs Rust 1.88 or newer. Everything else is downloaded once into ..\tools and checked against the SHA-256 below.
#
#   powershell -ExecutionPolicy Bypass -File package.ps1

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"   # drawing the progress makes Windows PowerShell's downloads many times slower
$repo = $PSScriptRoot
$tools = Join-Path (Split-Path $repo -Parent) "tools"
$pyVer = "3.11.9"
$pyZip = Join-Path $tools "python-$pyVer-embed-amd64.zip"
$dist = Join-Path $repo "dist\vi-bench"
$version = [regex]::Match((Get-Content (Join-Path $repo "launcher\Cargo.toml") -Raw), '(?m)^version = "(.+?)"').Groups[1].Value

# A file from its official place, once. It gets its name only after the check, so a broken download is never used again.
function Get-Pinned([string]$path, [string]$url, [string]$sha256) {
    if (-not (Test-Path $path)) {
        Write-Host "downloading $url"
        New-Item -ItemType Directory -Force (Split-Path $path -Parent) | Out-Null
        Invoke-WebRequest -UseBasicParsing $url -OutFile "$path.part"
        $got = (Get-FileHash "$path.part" -Algorithm SHA256).Hash
        if ($got -ne $sha256) { Remove-Item "$path.part"; throw "$url isn't the expected file (SHA-256 $got)" }
        Move-Item "$path.part" $path
    }
    $got = (Get-FileHash $path -Algorithm SHA256).Hash
    if ($got -ne $sha256) { throw "$path isn't the expected file (SHA-256 $got): delete it and run this again" }
}

# Programs carry the paths they were built from, with the Windows user name in them: shortened here, checked below.
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE ".rustup" }
$oldFlags = $env:CARGO_ENCODED_RUSTFLAGS
$env:CARGO_ENCODED_RUSTFLAGS = @("--remap-path-prefix=$repo=vi-bench", "--remap-path-prefix=$cargoHome=cargo",
    "--remap-path-prefix=$rustupHome=rustup", "-Clink-arg=/PDBALTPATH:%_PDB%") -join [char]0x1f

Write-Host "building the launcher and the agent plugin"
cargo build --release --locked --manifest-path (Join-Path $repo "launcher\Cargo.toml")
if ($LASTEXITCODE) { throw "launcher build failed" }
cargo build --release --locked --manifest-path (Join-Path $repo "agent-plugin\Cargo.toml")
if ($LASTEXITCODE) { throw "plugin build failed" }
$env:CARGO_ENCODED_RUSTFLAGS = $oldFlags
foreach ($f in "launcher\target\release\vi-bench.exe", "launcher\target\release\vibench-shot.exe", "agent-plugin\target\release\vibench_agent.dll") {
    $text = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes((Join-Path $repo $f)))
    foreach ($private in $env:USERPROFILE, $repo) {
        if ($text.IndexOf($private, [StringComparison]::OrdinalIgnoreCase) -ge 0) { throw "$f contains the path $private" }
    }
}

Get-Pinned $pyZip "https://www.python.org/ftp/python/$pyVer/python-$pyVer-embed-amd64.zip" "009d6bf7e3b2ddca3d784fa09f90fe54336d5b60f0e0f305c37f400bf83cfd3b"
$pmVer = "2.6.1"
$pm = Join-Path $tools "PresentMon\PresentMon-$pmVer-x64.exe"
Get-Pinned $pm "https://github.com/GameTechDev/PresentMon/releases/download/v$pmVer/PresentMon-$pmVer-x64.exe" "809c339627136cb618b1c702a330045614d90bed42a9a4c74f0d817d8142845a"

if (Test-Path $dist) { Remove-Item -Recurse -Force $dist }
$engine = Join-Path $dist "engine"
New-Item -ItemType Directory -Force (Join-Path $engine "python"), (Join-Path $engine "presentmon"), (Join-Path $engine "plugin") | Out-Null

Copy-Item (Join-Path $repo "launcher\target\release\vi-bench.exe"), (Join-Path $repo "launcher\target\release\vibench-shot.exe") $dist
foreach ($f in "bench.py", "audio.py", "capture_m0.py", "analyze_m0.py", "builds.py", "modules.py", "launch.py", "launchers.py", "nvheap.py", "procmem.py", "vibench_m0.luau", "default_spots.json") {
    Copy-Item (Join-Path $repo "m0\$f") $engine
}
Copy-Item -Recurse (Join-Path $repo "m0\modules") $engine
Copy-Item (Join-Path $repo "agent-plugin\target\release\vibench_agent.dll") (Join-Path $engine "plugin")
Copy-Item $pm (Join-Path $engine "presentmon")
Expand-Archive $pyZip -DestinationPath (Join-Path $engine "python")
# the engine's own folder on the path (the embeddable Python ignores the script's folder otherwise)
$pth = Get-ChildItem (Join-Path $engine "python") -Filter "python*._pth" | Select-Object -First 1
Add-Content $pth.FullName ".."
Copy-Item (Join-Path $repo "AGENTS.md") $dist
Copy-Item (Join-Path $repo "LICENSE") (Join-Path $dist "LICENSE.txt")
Copy-Item -Recurse (Join-Path $repo "third_party") (Join-Path $dist "third_party")
& (Join-Path $engine "python\python.exe") -B (Join-Path $repo "rust_licenses.py") (Join-Path $dist "third_party\Rust-LICENSES.txt") (Join-Path $repo "launcher\Cargo.toml") (Join-Path $repo "agent-plugin\Cargo.toml")
if ($LASTEXITCODE) { throw "the licences of the Rust libraries are incomplete" }

@"
vi-bench ${version}: a benchmarking tool for Xbox Series X/S translation layers

Start vi-bench.exe, click "Add builds" and pick the folder of a build. Click Prepare if the button shows up,
then tick the builds, choose a run and click Start. Leave the mouse and keyboard alone until the game has closed.

Results are saved in Documents\vi-bench\results. vi-bench plays on a copy of your saves.

Windows may show a warning because vi-bench.exe isn't signed.

The full guide, including how to undo Prepare: https://github.com/dayd3v/vi-bench

vi-bench is released under the MIT licence (LICENSE.txt). It is built on VISE by letilav0 and also uses PresentMon,
Python and egui. Their licences are in third_party\CREDITS.txt.
Not affiliated with Microsoft, any game publisher or the makers of the builds.
"@ | Set-Content (Join-Path $dist "README.txt") -Encoding utf8

# The files' times would say when and in which time zone this was built: all get the same one.
Get-ChildItem $dist -Recurse -Force | ForEach-Object { $_.LastWriteTime = [datetime]"2026-01-01" }
$zip = Join-Path $repo "dist\vi-bench-$version.zip"
if (Test-Path $zip) { Remove-Item $zip }
& (Join-Path $env:SystemRoot "System32\tar.exe") -a -c -f $zip -C (Split-Path $dist -Parent) (Split-Path $dist -Leaf)
if ($LASTEXITCODE) { throw "zip failed" }
Write-Host "done: $zip"

