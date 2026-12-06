# Compile transcribe.cpp (sources de la crate transcribe-cpp-sys) avec le backend
# Vulkan et l'installe dans .cache/transcribe-<version>, pointé par TRANSCRIBE_DIR
# dans .cargo/config.toml.
#
# Pourquoi : le build.rs de transcribe-cpp-sys compile à travers une jonction
# %LOCALAPPDATA%\tcs, et CMake 4.4 peut échouer à travers cette jonction.
# Les options reprennent celles du build.rs pour
# Windows x86_64 avec les features dynamic-backends + vulkan.
#
# Usage : powershell -ExecutionPolicy Bypass -File scripts\build-transcribe.ps1
[CmdletBinding()]
param(
    [string]$Version = '0.5.0',
    [switch]$Force
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'env.ps1')

$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$src = Get-ChildItem -Directory (Join-Path $cargoHome 'registry\src') |
    ForEach-Object { Join-Path $_.FullName "transcribe-cpp-sys-$Version" } |
    Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $src) {
    Write-Host "Sources de transcribe-cpp-sys $Version absentes : lancement de 'cargo fetch'."
    Push-Location (Join-Path $root 'src-tauri'); cargo fetch; Pop-Location
    $src = Get-ChildItem -Directory (Join-Path $cargoHome 'registry\src') |
        ForEach-Object { Join-Path $_.FullName "transcribe-cpp-sys-$Version" } |
        Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $src) { throw "Sources de transcribe-cpp-sys $Version introuvables." }

$prefix = Join-Path $root ".cache\transcribe-$Version"
$build = Join-Path $root '.cache\tcb'
if ((Test-Path (Join-Path $prefix 'lib\transcribe-link.json')) -and -not $Force) {
    Write-Host "transcribe.cpp $Version déjà installé dans $prefix (utilise -Force pour recompiler)."
    exit 0
}
if (-not $env:VULKAN_SDK) { throw 'VULKAN_SDK non défini : installe le Vulkan SDK puis rouvre le terminal.' }

$flags = '/O2 /Ob2 /DNDEBUG -nologo -MD -Brepro -W0'
cmake -S $src -B $build -G 'Visual Studio 17 2022' -A x64 -T host=x64 `
    -DTRANSCRIBE_INSTALL=ON -DTRANSCRIBE_BUILD_TESTS=OFF -DTRANSCRIBE_BUILD_EXAMPLES=OFF `
    -DTRANSCRIBE_BUILD_TOOLS=OFF -DTRANSCRIBE_BUILD_SHARED=ON -DTRANSCRIBE_GGML_BACKEND_DL=ON `
    -DGGML_CPU_ALL_VARIANTS=ON -DTRANSCRIBE_X86_CONSERVATIVE=ON -DTRANSCRIBE_VULKAN=ON `
    -DTRANSCRIBE_USE_OPENMP=OFF -DTRANSCRIBE_USE_SYSTEM_BLAS=OFF `
    "-DCMAKE_C_FLAGS_RELEASE=$flags" "-DCMAKE_CXX_FLAGS_RELEASE=$flags" `
    "-DCMAKE_INSTALL_PREFIX=$prefix"
if ($LASTEXITCODE -ne 0) { throw "Configuration CMake échouée ($LASTEXITCODE)." }
cmake --build $build --config Release --parallel
if ($LASTEXITCODE -ne 0) { throw "Compilation échouée ($LASTEXITCODE)." }
cmake --install $build --config Release
if ($LASTEXITCODE -ne 0) { throw "Installation échouée ($LASTEXITCODE)." }
Write-Host "transcribe.cpp $Version installé dans $prefix"
