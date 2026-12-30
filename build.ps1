# Installs what VoidConnect needs, builds the setups, and removes everything that was only needed for building.
# Run it as your normal user. Windows asks for administrator rights only if Git or the C++ tools are missing.
#   powershell -ExecutionPolicy Bypass -File build.ps1 [-Relay ADDRESS] [-Test] [-Keep]
# -Test also runs the tests. -Keep leaves the build files, which makes the next build much faster.
# The relay is the one computer with a public address that brings all others together. The setups already know its address.
param(
    [string]$Relay = 'voidconnect.nuggetguild.com',
    [string]$Out = (Join-Path ([Environment]::GetFolderPath('Desktop')) 'VoidConnect Setup'),
    [switch]$Test,
    [switch]$Keep
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
$repo = 'https://github.com/Defalt2102/VoidConnect.git'
$toolchain = 'stable-x86_64-pc-windows-msvc'
# The key of the relay stays in here, all else goes away in the end.
$base = Join-Path $env:LOCALAPPDATA 'VoidConnect-build'
$work = Join-Path $base 'work'
$temp = Join-Path $work 'temp'
$Folder = Join-Path $work 'source'
$tauri = @{ version = '2.13.1'; hash = 'B4ECDDD30C3150E0C9CA829A2B65D8C56E03ADFB94BB9BB2437CAFB2C0B32F3C' }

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
# Returns at once, so that other things can go on. Wait-Elevated does the waiting.
function Start-Elevated([string]$what, [string]$file, [string]$arguments) {
    Write-Host "Installing $what. Please allow the Windows question if one appears."
    $p = Start-Process -FilePath $file -ArgumentList $arguments -Verb RunAs -PassThru
    # Windows forgets the exit code unless someone holds on to the process.
    $null = $p.Handle
    @{ what = $what; process = $p }
}
function Wait-Elevated($job) {
    $job.process.WaitForExit()
    # 3010 means it worked and Windows wants a restart some time.
    if ($job.process.ExitCode -notin 0, 3010) { throw "Installing $($job.what) failed (code $($job.process.ExitCode))." }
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

# Address and key go into the setups, so nobody has to enter them. The key is made once: a new one would lock out what's installed.
function Get-Relay {
    Step 'Relay'
    $file = Join-Path $base 'relay.json'
    $known = if (Test-Path $file) { Get-Content $file -Raw | ConvertFrom-Json }
    $address = $Relay.Trim()
    if ($address -notmatch '^[A-Za-z0-9]([A-Za-z0-9.-]*[A-Za-z0-9])?(:\d+)?$') { throw "$address is not an address. Leave out http:// and everything after the name." }
    $key = if ($known) { $known.key } else {
        $letters = 'ABCDEFGHJKLMNPQRSTUVWXYZ23456789'
        $bytes = New-Object byte[] 16
        $random = [Security.Cryptography.RandomNumberGenerator]::Create()
        $random.GetBytes($bytes)
        ((0..3 | ForEach-Object { $i = $_ * 4; -join ($bytes[$i..($i + 3)] | ForEach-Object { $letters[$_ % 32] }) }) -join '-')
    }
    New-Item -ItemType Directory -Force (Split-Path $file) | Out-Null
    @{ address = $address; key = $key } | ConvertTo-Json | Set-Content $file -Encoding ASCII
    $env:VOIDCONNECT_RELAY = $address
    $env:VOIDCONNECT_RELAY_KEY = $key
    Write-Host $address
    # Only a hint, as the setups contain the name and it can start to exist later.
    try { $ip = [Net.Dns]::GetHostAddresses(($address -replace ':\d+$')) | Where-Object { $_.AddressFamily -eq 'InterNetwork' } | Select-Object -First 1 } catch { $ip = $null }
    if ($ip) { Write-Host "It points to $ip." } else { Write-Host "This name doesn't exist yet. Create it at your domain provider before you connect." -ForegroundColor Yellow }
}
function Install-Git {
    Step 'Git'
    if (-not (Have git)) {
        $release = Invoke-RestMethod -UseBasicParsing 'https://api.github.com/repos/git-for-windows/git/releases/latest'
        $asset = $release.assets | Where-Object { $_.name -match '^Git-[\d.]+-64-bit\.exe$' } | Select-Object -First 1
        if (-not $asset) { throw 'The Git download was not found. Install it from https://git-scm.com and start this script again.' }
        Wait-Elevated (Start-Elevated 'Git' (Get-Setup $asset.browser_download_url 'git.exe' -Signed) '/VERYSILENT /NORESTART /SP- /SUPPRESSMSGBOXES')
        Update-Path
        if (-not (Have git)) { throw 'Git was installed but is not found. Open a new window and start this script again.' }
    }
    Run 'Git' { git --version }
}
function Start-Cpp {
    Step 'Microsoft C++ Build Tools'
    if (Test-Cpp) { Write-Host 'Ready.'; return }
    Write-Host 'This downloads a few GB. The rest goes on meanwhile.'
    # Only the compiler and the Windows SDK, not the whole workload.
    $parts = '--quiet --norestart --add Microsoft.VisualStudio.Component.VC.Tools.x86.x64 --add Microsoft.VisualStudio.Component.Windows11SDK.22621'
    $there = Find-VS 'Microsoft.VisualStudio.Product.BuildTools'
    if ($there) { Start-Elevated 'the missing C++ parts' (Join-Path $vsFolder 'setup.exe') "modify --installPath `"$there`" $parts" }
    else { Start-Elevated 'the C++ Build Tools' (Get-Setup 'https://aka.ms/vs/17/release/vs_BuildTools.exe' 'vs_BuildTools.exe' -Signed) "$parts --wait --nocache" }
}
function Wait-Cpp($job) {
    if (-not $job) { return }
    Step 'Waiting for the C++ Build Tools'
    Wait-Elevated $job
    if (-not (Test-Cpp)) { throw 'The C++ Build Tools are not complete. Restart Windows and start this script again.' }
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
    # What Rust downloads for this build goes away with it.
    $env:CARGO_HOME = Join-Path $work 'cargo'
    Run 'Rust' { cargo --version }
}
function Get-Tauri {
    Step 'Tauri, which makes the client installer'
    $exe = Join-Path $work 'tauri\cargo-tauri.exe'
    if (-not (Test-Path $exe)) {
        $zip = Get-Setup "https://github.com/tauri-apps/tauri/releases/download/tauri-cli-v$($tauri.version)/cargo-tauri-x86_64-pc-windows-msvc.zip" 'tauri.zip'
        if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne $tauri.hash) { throw 'The Tauri download is not the expected file, so it was not used.' }
        Expand-Archive $zip (Split-Path $exe) -Force
    }
    $env:Path = "$(Split-Path $exe);$env:Path"
    Write-Host 'Ready.'
}
function Get-Source {
    Step 'Source code'
    if (Test-Path (Join-Path $Folder '.git')) {
        Run 'Updating the source' { git -C $Folder fetch --depth 1 origin main }
        Run 'Updating the source' { git -C $Folder reset --hard FETCH_HEAD }
    } else {
        if (Test-Path $Folder) { Remove-Item $Folder -Recurse -Force }
        Write-Host 'If a GitHub window opens, sign in there. The repository is private.'
        Run 'Downloading the source' { git clone --depth 1 --branch main $repo $Folder }
    }
    Run 'Downloading libraries' { cargo fetch --locked --target x86_64-pc-windows-msvc --manifest-path (Join-Path $Folder 'Cargo.toml') }
}
function Build {
    Push-Location $Folder
    try {
        if ($Test) { Step 'Tests'; Run 'The tests' { cargo test --workspace --locked } }
        Step 'Client and server'
        # Together, so that what both use is only built once and all processor cores stay busy.
        Run 'Building' { cargo build --release --locked -p vc-receiver -p vc-client --features tauri/custom-protocol }
        Step 'Client installer'
        $made = Join-Path $Folder 'target\release\bundle\nsis'
        # So that an older installer is never taken for the new one.
        if (Test-Path $made) { Get-ChildItem $made -Filter '*-setup.exe' | Remove-Item }
        Push-Location client
        try { Run 'Making the client installer' { cargo tauri bundle --bundles nsis } } finally { Pop-Location }
        $setup = Get-ChildItem $made -Filter '*-setup.exe' | Select-Object -First 1
        if (-not $setup) { throw "No client installer was made in $made." }
        New-Item -ItemType Directory -Force $Out | Out-Null
        # Names of earlier versions of this script.
        'VoidConnect-Receiver.exe', 'VoidConnect-Setup.exe' | ForEach-Object { Remove-Item (Join-Path $Out $_) -ErrorAction SilentlyContinue }
        $server = Join-Path $Folder 'target\release\VoidConnect-Receiver.exe'
        Copy-Item $setup.FullName (Join-Path $Out 'VoidConnect Client Setup.exe') -Force
        Copy-Item $server (Join-Path $Out 'VoidConnect Server Setup.exe') -Force
        # The same program. It looks at its name to know that it's the relay.
        Copy-Item $server (Join-Path $Out 'VoidConnect Relay Server Setup.exe') -Force
        # For a relay on Linux: one file with the key and the source, built over there.
        $pack = Join-Path $temp 'source.tar.gz'
        Run 'Packing the relay' { git archive --format=tar.gz -o $pack HEAD }
        $script = [IO.File]::ReadAllText((Join-Path $Folder 'relay/setup.sh')).Replace('@KEY@', $env:VOIDCONNECT_RELAY_KEY)
        $source = [Convert]::ToBase64String([IO.File]::ReadAllBytes($pack), 'InsertLineBreaks')
        [IO.File]::WriteAllText((Join-Path $Out 'VoidConnect Relay Linux Setup.sh'), ("$script`n__SOURCE__`n$source`n" -replace "`r", ''))
    } finally { Pop-Location }
}

function Remove-Quietly([string]$path) {
    # A virus scanner can hold on to new files for a moment.
    foreach ($i in 1..5) {
        if (-not (Test-Path $path)) { return }
        try { Remove-Item $path -Recurse -Force -ErrorAction Stop; return } catch { Start-Sleep 2 }
    }
    Write-Host "Some files in $path are still in use. You can delete that folder."
}
function Clear-Build {
    Step 'Cleaning up'
    if (-not $Keep) { Remove-Quietly $work }
    # Earlier versions of this script built here. Only the build files go, the source could have been changed.
    $old = Join-Path $HOME 'VoidConnect'
    if ((Test-Path (Join-Path $old '.git')) -and (Test-Path (Join-Path $old 'Cargo.toml')) -and "$(git -C $old remote get-url origin)" -like '*Defalt2102/VoidConnect*') { Remove-Quietly (Join-Path $old 'target') }
    Remove-Quietly (Join-Path ([IO.Path]::GetTempPath()) 'VoidConnect-build')
}

try {
    if (-not [Environment]::Is64BitProcess -or $env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { throw 'This needs 64-bit PowerShell on an Intel or AMD computer.' }
    # Cargo puts its files below the target folder, so a different one from outside would hide them.
    Remove-Item Env:CARGO_TARGET_DIR, Env:CARGO_BUILD_TARGET -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force $temp | Out-Null
    $began = Get-Date
    Update-Path
    Get-Relay
    Install-Git
    $cpp = Start-Cpp
    Install-Rust
    Get-Source
    Get-Tauri
    Wait-Cpp $cpp
    Build
    Clear-Build
    Step ('Done in {0:n0} minutes' -f ((Get-Date) - $began).TotalMinutes)
    Write-Host "Your files are in: $Out"
    Write-Host "First, one of these on $env:VOIDCONNECT_RELAY"
    Write-Host '  VoidConnect Relay Server Setup.exe   if it runs Windows'
    Write-Host '  VoidConnect Relay Linux Setup.sh     if it runs Linux: sudo bash "VoidConnect Relay Linux Setup.sh"'
    Write-Host 'Then'
    Write-Host '  VoidConnect Server Setup.exe         on every other server'
    Write-Host '  VoidConnect Client Setup.exe         on the computers you connect from'
    Write-Host 'The setups contain the key of your relay, so only give them to people you trust.'
    Start-Process explorer.exe "`"$Out`""
} catch {
    Write-Host "`nStopped: $($_.Exception.Message)" -ForegroundColor Red
    Write-Host 'You can start the script again. It skips what is already done, and cleans up once it has worked.'
    exit 1
}
