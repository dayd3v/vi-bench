# Builds a vi-bench package: one folder (and zip) that runs on a PC with nothing installed.
#
#   dist\vi-bench\
#     vi-bench.exe            the launcher (GUI)
#     results\                empty
#     data\                   the engine (bench.py and friends), the scene script, AGENTS.md, LICENSE.txt
#       vibench-shot.exe      screenshot helper (the engine calls it)
#       modules\              the build modules
#       save\                 the save every run plays on
#       python\               the parts the engine uses of the official embeddable Python (python.org)
#       presentmon\           PresentMon (MIT), from its official release
#       plugin\               the in-game agent (vibench_agent.dll)
#       third_party\          CREDITS.txt and every licence
#       user\                 not in the zip: vi-bench's settings, made on the user's PC
#
# Not shipped: VISE, fonts (Prepare copies the PC's own), anything
# from the game or a runner.
#
# Needs Rust 1.88 or newer. Everything else is downloaded once into ..\tools and checked against the SHA-256 below.
#
#   powershell -ExecutionPolicy Bypass -File package.ps1 [-Out FOLDER]      (dist if left out)

param([string]$Out = (Join-Path $PSScriptRoot "dist"))

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"   # drawing the progress makes Windows PowerShell's downloads many times slower
$repo = $PSScriptRoot
$tools = Join-Path (Split-Path $repo -Parent) "tools"
$pyVer = "3.11.9"
$pyZip = Join-Path $tools "python-$pyVer-embed-amd64.zip"
$dist = Join-Path $Out "vi-bench"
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

# Small programs. Only here: this takes a minute, and developing would wait for it at every change.
$small = @{ LTO = "fat"; CODEGEN_UNITS = "1"; OPT_LEVEL = "s"; STRIP = "symbols" }
foreach ($k in $small.Keys) { Set-Item "env:CARGO_PROFILE_RELEASE_$k" $small[$k] }

Write-Host "building the launcher and the agent plugin"
cargo build --release --locked --manifest-path (Join-Path $repo "launcher\Cargo.toml")
if ($LASTEXITCODE) { throw "launcher build failed" }
$env:CARGO_ENCODED_RUSTFLAGS += "$([char]0x1f)-Ctarget-feature=+crt-static"   # these flags replace those in agent-plugin\.cargo
$oldCxx = $env:CXXFLAGS
$env:CXXFLAGS = "/d1trimfile:$cargoHome\"   # the same for Luau, which is C++ and isn't built again for this alone
cargo clean --release --quiet -p mlua-sys --manifest-path (Join-Path $repo "agent-plugin\Cargo.toml")
cargo build --release --locked --manifest-path (Join-Path $repo "agent-plugin\Cargo.toml")
if ($LASTEXITCODE) { throw "plugin build failed" }
$env:CXXFLAGS = $oldCxx
$env:CARGO_ENCODED_RUSTFLAGS = $oldFlags
foreach ($k in $small.Keys) { Remove-Item "env:CARGO_PROFILE_RELEASE_$k" }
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
$engine = Join-Path $dist "data"
New-Item -ItemType Directory -Force (Join-Path $engine "presentmon"), (Join-Path $engine "plugin"), (Join-Path $dist "results") | Out-Null

Copy-Item (Join-Path $repo "launcher\target\release\vi-bench.exe") $dist
Copy-Item (Join-Path $repo "launcher\target\release\vibench-shot.exe") $engine
foreach ($f in "bench.py", "admin.py", "audio.py", "capture_m0.py", "analyze_m0.py", "builds.py", "modules.py", "launch.py", "launchers.py", "nvheap.py", "procmem.py", "vibench_m0.luau", "default_spots.json") {
    Copy-Item (Join-Path $repo "m0\$f") $engine
}
Copy-Item -Recurse (Join-Path $repo "m0\modules") $engine
Copy-Item -Recurse (Join-Path $repo "m0\save") $engine   # the save every run plays on
Copy-Item (Join-Path $repo "agent-plugin\target\release\vibench_agent.dll") (Join-Path $engine "plugin")
Copy-Item $pm (Join-Path $engine "presentmon")
$full = Join-Path $Out "python-full"   # the whole Python, only while packing
if (Test-Path $full) { Remove-Item -Recurse -Force $full }
Expand-Archive $pyZip -DestinationPath $full
Expand-Archive (Join-Path $full "python311.zip") -DestinationPath (Join-Path $full "lib")
$python = Join-Path $full "python.exe"
& $python -B (Join-Path $repo "python_parts.py") $full (Join-Path $engine "python") $engine
if ($LASTEXITCODE) { throw "Python couldn't be packed" }
Copy-Item (Join-Path $repo "AGENTS.md") $engine
Copy-Item (Join-Path $repo "LICENSE") (Join-Path $engine "LICENSE.txt")
Copy-Item -Recurse (Join-Path $repo "third_party") (Join-Path $engine "third_party")
& $python -B (Join-Path $repo "rust_licenses.py") (Join-Path $engine "third_party\Rust-LICENSES.txt") (Join-Path $repo "launcher\Cargo.toml") (Join-Path $repo "agent-plugin\Cargo.toml")
if ($LASTEXITCODE) { throw "the licences of the Rust libraries are incomplete" }
Remove-Item -Recurse -Force $full

# The files' times would say when and in which time zone this was built: all get the same one.
Get-ChildItem $dist -Recurse -Force | ForEach-Object { $_.LastWriteTime = [datetime]"2026-01-01" }
$zip = Join-Path $Out "vi-bench-$version.zip"
if (Test-Path $zip) { Remove-Item $zip }
& (Join-Path $env:SystemRoot "System32\tar.exe") -a -c -f $zip -C (Split-Path $dist -Parent) (Split-Path $dist -Leaf)
if ($LASTEXITCODE) { throw "zip failed" }
Write-Host "done: $zip"

