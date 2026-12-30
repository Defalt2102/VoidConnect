# Installs everything VoidConnect needs, then tests and builds it.
# Run it as your normal user. Windows asks for administrator rights only if Git or the C++ tools are missing.
#   powershell -ExecutionPolicy Bypass -File build.ps1 [-SkipTests] [-Folder PATH]
param(
    [string]$Folder = (Join-Path $HOME 'VoidConnect'),
    [string]$Out = (Join-Path ([Environment]::GetFolderPath('Desktop')) 'VoidConnect Setup'),
    [switch]$SkipTests
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
$repo = 'https://github.com/Defalt2102/VoidConnect.git'
$toolchain = 'stable-x86_64-pc-windows-msvc'
$temp = Join-Path ([IO.Path]::GetTempPath()) 'VoidConnect-build'

function Step($text) { Write-Host "`n== $text" -ForegroundColor Magenta }
function Have($name) { [bool](Get-Command $name -ErrorAction SilentlyContinue) }
# Programs report failure by number, which PowerShell would ignore.
function Run([string]$what, [scriptblock]$do) {
    $global:LASTEXITCODE = 0
    & $do
    if ($LASTEXITCODE -ne 0) { throw "$what failed (code $LASTEXITCODE). The reason is in the lines above." }
}
function Update-Path {
    $cargo = if ($env:CARGO_HOME) { Join-Path $env:CARGO_HOME 'bin' } else { Join-Path $HOME '.cargo\bin' }
    $env:Path = (@($cargo, [Environment]::GetEnvironmentVariable('Path', 'Machine'), [Environment]::GetEnvironmentVariable('Path', 'User'), $env:Path) | Where-Object { $_ }) -join ';'
}
function Get-Setup([string]$url, [string]$name, [switch]$Signed) {
    $file = Join-Path $temp $name
    Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $file
    if ($Signed -and (Get-AuthenticodeSignature $file).Status -ne 'Valid') { throw "$name has no valid signature, so it was not started." }
    $file
}
function Install-Elevated([string]$what, [string]$file, [string]$arguments) {
    Write-Host "Installing $what. Please allow the Windows question if one appears."
    $p = Start-Process -FilePath $file -ArgumentList $arguments -Verb RunAs -Wait -PassThru
    # 3010 means it worked and Windows wants a restart some time.
    if ($p.ExitCode -notin 0, 3010) { throw "Installing $what failed (code $($p.ExitCode))." }
}
$vsFolder = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer'
function Find-VS([string]$product, [string[]]$more = @()) {
    $vswhere = Join-Path $vsFolder 'vswhere.exe'
    if (Test-Path $vswhere) { & $vswhere -latest -products $product @more -property installationPath | Select-Object -First 1 }
}
function Test-Cpp {
    $sdk = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\Lib\*\um\x64\kernel32.lib'
    [bool](Find-VS '*' @('-requires', 'Microsoft.VisualStudio.Component.VC.Tools.x86.x64')) -and (Test-Path $sdk)
}

function Install-Git {
    Step 'Git'
    if (-not (Have git)) {
        $release = Invoke-RestMethod -UseBasicParsing 'https://api.github.com/repos/git-for-windows/git/releases/latest'
        $asset = $release.assets | Where-Object { $_.name -match '^Git-[\d.]+-64-bit\.exe$' } | Select-Object -First 1
        if (-not $asset) { throw 'The Git download was not found. Install it from https://git-scm.com and start this script again.' }
        Install-Elevated 'Git' (Get-Setup $asset.browser_download_url 'git.exe' -Signed) '/VERYSILENT /NORESTART /SP- /SUPPRESSMSGBOXES'
        Update-Path
        if (-not (Have git)) { throw 'Git was installed but is not found. Open a new window and start this script again.' }
    }
    Run 'Git' { git --version }
}
function Install-Cpp {
    Step 'Microsoft C++ Build Tools'
    if (-not (Test-Cpp)) {
        Write-Host 'This downloads several GB and can take a while.'
        $parts = '--quiet --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended'
        $there = Find-VS 'Microsoft.VisualStudio.Product.BuildTools'
        if ($there) { Install-Elevated 'the missing C++ parts' (Join-Path $vsFolder 'setup.exe') "modify --installPath `"$there`" $parts" }
        else { Install-Elevated 'the C++ Build Tools' (Get-Setup 'https://aka.ms/vs/17/release/vs_BuildTools.exe' 'vs_BuildTools.exe' -Signed) "$parts --wait --nocache" }
        if (-not (Test-Cpp)) { throw 'The C++ Build Tools are not complete. Restart Windows and start this script again.' }
    }
    Write-Host 'Ready.'
}
function Install-Rust {
    Step 'Rust'
    if (-not (Have rustup)) {
        $setup = Get-Setup 'https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-msvc/rustup-init.exe' 'rustup-init.exe'
        Run 'Installing Rust' { & $setup -y --profile minimal --default-toolchain $toolchain }
        Update-Path
    }
    Run 'Rust' { rustup toolchain install $toolchain --profile minimal --no-self-update }
    # Only for this script, the default stays as it is.
    $env:RUSTUP_TOOLCHAIN = $toolchain
    Run 'Rust' { cargo --version }
}
function Install-Tauri {
    Step 'Tauri, which makes the client installer'
    if (-not (cargo install --list | Select-String '^tauri-cli v2\.')) { Run 'Installing Tauri' { cargo install tauri-cli --version '^2' --locked } }
    Write-Host 'Ready.'
}
function Get-Source {
    Step "Source code in $Folder"
    if (Test-Path (Join-Path $Folder '.git')) { Run 'Updating the source' { git -C $Folder pull --ff-only } }
    elseif ((Test-Path $Folder) -and (Get-ChildItem $Folder -Force | Select-Object -First 1)) { throw "$Folder already has other files in it. Choose another place with -Folder PATH." }
    else {
        Write-Host 'If a GitHub window opens, sign in there. The repository is private.'
        Run 'Downloading the source' { git clone $repo $Folder }
    }
}
function Build {
    Push-Location $Folder
    try {
        if (-not $SkipTests) { Step 'Tests'; Run 'The tests' { cargo test --workspace --locked } }
        Step 'Receiver'
        Run 'Building the receiver' { cargo build --release --locked -p vc-receiver }
        Step 'Client'
        $made = Join-Path $Folder 'target\release\bundle\nsis'
        # So that an older installer is never taken for the new one.
        if (Test-Path $made) { Get-ChildItem $made -Filter '*-setup.exe' | Remove-Item }
        Push-Location client
        try { Run 'Building the client' { cargo tauri build -- --locked } } finally { Pop-Location }
        $setup = Get-ChildItem $made -Filter '*-setup.exe' | Select-Object -First 1
        if (-not $setup) { throw "No client installer was made in $made." }
        New-Item -ItemType Directory -Force $Out | Out-Null
        Copy-Item (Join-Path $Folder 'target\release\VoidConnect-Receiver.exe') $Out -Force
        Copy-Item $setup.FullName (Join-Path $Out 'VoidConnect-Setup.exe') -Force
    } finally { Pop-Location }
}

try {
    if (-not [Environment]::Is64BitProcess -or $env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { throw 'This needs 64-bit PowerShell on an Intel or AMD computer.' }
    # Cargo puts its files below the target folder, so a different one from outside would hide them.
    Remove-Item Env:CARGO_TARGET_DIR, Env:CARGO_BUILD_TARGET -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force $temp | Out-Null
    $began = Get-Date
    Update-Path
    Install-Git
    Install-Cpp
    Install-Rust
    Get-Source
    Install-Tauri
    Build
    Remove-Item $temp -Recurse -Force -ErrorAction SilentlyContinue
    Step ('Done in {0:n0} minutes' -f ((Get-Date) - $began).TotalMinutes)
    Write-Host "Your files are in: $Out"
    Write-Host '  VoidConnect-Receiver.exe   for each server'
    Write-Host '  VoidConnect-Setup.exe      for the laptop'
    Start-Process explorer.exe "`"$Out`""
} catch {
    Write-Host "`nStopped: $($_.Exception.Message)" -ForegroundColor Red
    Write-Host 'You can start the script again. It skips what is already done.'
    exit 1
}
