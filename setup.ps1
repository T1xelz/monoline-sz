# Sets up every project in this repository. Finished steps are skipped on the next run.
#   .\setup.ps1              check tools, offer to install missing ones with winget, build
#   .\setup.ps1 -Yes         install missing tools without asking
#   .\setup.ps1 -NoInstall   never install, only report what is missing
#   .\setup.ps1 -SkipNative  skip the jvm-native CMake build (the slowest step)
# The game is not needed; build its classes afterwards with `python -m szdeob build`.
param([switch]$Yes, [switch]$NoInstall, [switch]$SkipNative)

$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$repair = Join-Path $root 'class-repairing'
$thirdParty = Join-Path $repair 'third_party'
$logs = Join-Path $root 'out\setup-logs'
$mavenVersion = '3.9.9'
$narumiCommit = 'aec685c'
if ($env:CI) {
    $NoInstall = $true  # never prompt on a build server
}
New-Item -ItemType Directory -Force $logs | Out-Null
Remove-Item (Join-Path $logs '*.log') -ErrorAction SilentlyContinue  # logs describe the latest run only

function Write-Status([string]$mark, [ConsoleColor]$color, [string]$text) {
    Write-Host ('  {0,-4} ' -f $mark) -ForegroundColor $color -NoNewline
    Write-Host $text
}

function Update-Path {
    $machine = [Environment]::GetEnvironmentVariable('Path', 'Machine')
    $user = [Environment]::GetEnvironmentVariable('Path', 'User')
    $env:Path = "$machine;$user;$env:USERPROFILE\.cargo\bin"
}

# Runs a native command with its output in a log file; on failure shows the end of the log.
function Invoke-Logged([string]$name, [string]$exe, [string[]]$arguments) {
    $log = Join-Path $logs "$name.log"
    $saved = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'  # stderr lines must not abort Windows PowerShell 5.1
    try {
        & $exe @arguments *>> $log
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $saved
    }
    if ($code -ne 0) {
        Get-Content $log -Tail 25 | ForEach-Object { Write-Host "       $_" -ForegroundColor DarkGray }
        throw "$exe failed with exit code $code; full log: $log"
    }
}

# --- tools -----------------------------------------------------------------

function Get-PythonVersion {
    if (-not (Get-Command python -ErrorAction SilentlyContinue)) {
        return $null
    }
    $text = & python -c "import sys; print('%d.%d.%d' % sys.version_info[:3])" 2>$null
    if ($LASTEXITCODE -ne 0 -or -not $text) {
        return $null  # the Microsoft Store alias prints nothing useful
    }
    if ([version]$text -lt [version]'3.12') {
        return $null
    }
    return $text
}

function Get-Jdk17 {
    if ($env:SZDEOB_JDK -and (Test-Path (Join-Path $env:SZDEOB_JDK 'bin\javac.exe'))) {
        return $env:SZDEOB_JDK
    }
    $found = Get-ChildItem 'C:\Program Files\Eclipse Adoptium' -Directory -Filter 'jdk-17*' -ErrorAction SilentlyContinue |
        Sort-Object { [version](($_.Name -replace '^jdk-', '' -replace '[^0-9.].*$', '') -replace '^(\d+)$', '$1.0') } |
        Select-Object -Last 1
    if ($found) {
        return $found.FullName
    }
    return $null
}

function Get-CommandVersion([string]$command, [string]$pattern) {
    if (-not (Get-Command $command -ErrorAction SilentlyContinue)) {
        return $null
    }
    $text = (& $command --version 2>$null | Out-String)
    if ($text -match $pattern) {
        return $Matches[1]
    }
    return 'found'
}

function Get-VisualStudio {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (-not (Test-Path $vswhere)) {
        return $null
    }
    $path = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property displayName
    if ($path) {
        return ($path | Select-Object -First 1)
    }
    return $null
}

$tools = @(
    [pscustomobject]@{ Name = 'Python 3.12+'; Required = $true; Winget = 'Python.Python.3.12'; Probe = { Get-PythonVersion } },
    [pscustomobject]@{ Name = 'Git'; Required = $true; Winget = 'Git.Git'; Probe = { Get-CommandVersion 'git' 'version (\S+)' } },
    [pscustomobject]@{ Name = 'JDK 17'; Required = $true; Winget = 'EclipseAdoptium.Temurin.17.JDK'; Probe = { Get-Jdk17 } },
    [pscustomobject]@{ Name = 'Rust (fast decoder)'; Required = $false; Winget = 'Rustlang.Rustup'; Probe = { Get-CommandVersion 'cargo' 'cargo (\S+)' } },
    [pscustomobject]@{ Name = 'CMake (jvm-native)'; Required = $false; Winget = 'Kitware.CMake'; Probe = { Get-CommandVersion 'cmake' 'version (\S+)' } },
    [pscustomobject]@{ Name = 'Visual Studio C++ (jvm-native, Rust)'; Required = $false; Winget = $null; Probe = { Get-VisualStudio } }
)

Write-Host ''
Write-Host 'monoline-sz setup' -ForegroundColor Cyan
Write-Host ''
Write-Host 'Tools'
$haveWinget = [bool](Get-Command winget -ErrorAction SilentlyContinue)
foreach ($tool in $tools) {
    $version = & $tool.Probe
    if (-not $version -and $tool.Winget -and $haveWinget -and -not $NoInstall) {
        $answer = 'y'
        if (-not $Yes) {
            $answer = Read-Host "  $($tool.Name) is missing. Install with winget ($($tool.Winget))? [Y/n]"
        }
        if ($answer -eq '' -or $answer -match '^[yYдД]') {
            Write-Status '....' DarkGray "installing $($tool.Winget)"
            & winget install --id $tool.Winget -e --silent --accept-package-agreements --accept-source-agreements | Out-Null
            Update-Path
            if ($tool.Winget -eq 'Rustlang.Rustup' -and (Get-Command rustup -ErrorAction SilentlyContinue)) {
                & rustup default stable *> $null
            }
            $version = & $tool.Probe
        }
    }
    $tool | Add-Member -NotePropertyName Version -NotePropertyValue $version
    if ($version) {
        Write-Status 'ok' Green "$($tool.Name)  $version"
    } elseif ($tool.Required) {
        Write-Status 'MISS' Red "$($tool.Name)  required"
    } else {
        Write-Status 'skip' Yellow "$($tool.Name)  optional, not found"
    }
}
$missing = @($tools | Where-Object { $_.Required -and -not $_.Version })
if ($missing.Count) {
    Write-Host ''
    Write-Host "Install the missing tools and run again: $(($missing | ForEach-Object Name) -join ', ')" -ForegroundColor Red
    if (-not $haveWinget) {
        Write-Host 'winget is not available; install them by hand.'
    }
    exit 1
}
if (-not $tools[5].Version) {
    Write-Host '       C++ tools: https://visualstudio.microsoft.com/visual-cpp-build-tools/ (workload "Desktop development with C++")' -ForegroundColor DarkGray
}
$jdk = $tools[2].Version
$env:SZDEOB_JDK = $jdk
$env:JAVA_HOME = $jdk

# --- steps -----------------------------------------------------------------

$steps = [System.Collections.Generic.List[object]]::new()
function Add-Step([string]$name, [scriptblock]$done, [scriptblock]$run, [bool]$optional = $false, [string]$skip = '') {
    $steps.Add([pscustomobject]@{ Name = $name; Done = $done; Run = $run; Optional = $optional; Skip = $skip })
}

function New-Venv([string]$folder, [string]$name) {
    $python = Join-Path $folder '.venv\Scripts\python.exe'
    if (-not (Test-Path $python)) {
        Invoke-Logged $name 'python' @('-m', 'venv', (Join-Path $folder '.venv'))
    }
    Invoke-Logged $name $python @('-m', 'pip', 'install', '--disable-pip-version-check', '-r', (Join-Path $folder 'requirements.txt'))
}

$maven = Join-Path $thirdParty "apache-maven-$mavenVersion"
$narumi = Join-Path $thirdParty 'Deobfuscator'
$native = Join-Path $root 'jvm-native'

Add-Step 'class-repairing: Python environment' { $false } { New-Venv $repair 'venv-class-repairing' }
Add-Step 'jvm-tools: Python environment' { $false } { New-Venv (Join-Path $root 'jvm-tools') 'venv-jvm-tools' }
Add-Step "Maven $mavenVersion" { Test-Path (Join-Path $maven 'bin\mvn.cmd') } {
    New-Item -ItemType Directory -Force $thirdParty | Out-Null
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    $url = "https://archive.apache.org/dist/maven/maven-3/$mavenVersion/binaries/apache-maven-$mavenVersion-bin.zip"
    $zip = Join-Path $thirdParty "apache-maven-$mavenVersion-bin.zip"
    Invoke-WebRequest -Uri $url -OutFile $zip -UseBasicParsing
    Invoke-WebRequest -Uri "$url.sha512" -OutFile "$zip.sha512" -UseBasicParsing
    $expected = ((Get-Content "$zip.sha512" -Raw).Trim() -split '\s+')[0]
    Remove-Item "$zip.sha512"
    $actual = (Get-FileHash $zip -Algorithm SHA512).Hash
    if ($actual -ne $expected.ToUpperInvariant()) {
        Remove-Item $zip
        throw "Maven archive SHA-512 mismatch: $actual"
    }
    Expand-Archive $zip -DestinationPath $thirdParty
    Remove-Item $zip
}
Add-Step "narumi $narumiCommit" { Test-Path (Join-Path $narumi 'deobfuscator-impl\target\classes') } {
    if (-not (Test-Path (Join-Path $narumi '.git'))) {
        Invoke-Logged 'narumi' 'git' @('clone', '-q', '-c', 'core.longpaths=true', 'https://github.com/Diobf/Deobfuscator', $narumi)
    }
    Invoke-Logged 'narumi' 'git' @('-C', $narumi, '-c', 'core.longpaths=true', 'checkout', '-q', '-f', $narumiCommit)
    Push-Location $narumi
    try {
        Invoke-Logged 'narumi' (Join-Path $maven 'bin\mvn.cmd') @('-B', '-DskipTests', 'install')
    } finally {
        Pop-Location
    }
}
$rustSkip = ''
if (-not $tools[3].Version) {
    $rustSkip = 'no cargo: the slower Python decoder is used'
}
Add-Step 'class-repairing: Rust decoder' { $false } {
    Invoke-Logged 'rust' 'cargo' @('build', '--release', '--manifest-path', (Join-Path $repair 'native\archive_cipher\Cargo.toml'))
} $true $rustSkip
Add-Step 'remapper: Gradle build' { $false } {
    Push-Location (Join-Path $root 'remapper')
    try {
        # No Gradle or Kotlin daemon: a daemon left running keeps the caller's output open.
        Invoke-Logged 'remapper' '.\gradlew.bat' @('--console=plain', '--no-daemon', '-Pkotlin.compiler.execution.strategy=in-process', 'installDist')
    } finally {
        Pop-Location
    }
}
Add-Step 'gui: Rust build' { $false } {
    Invoke-Logged 'gui' 'cargo' @('build', '--release', '--manifest-path', (Join-Path $root 'gui\Cargo.toml'))
} $true ($(if ($rustSkip) { 'no cargo' } else { '' }))
$nativeSkip = ''
if ($SkipNative) {
    $nativeSkip = '-SkipNative'
} elseif (-not $tools[4].Version -or -not $tools[5].Version) {
    $nativeSkip = 'needs CMake and Visual Studio C++'
}
Add-Step 'jvm-native: CMake build' { $false } {
    Invoke-Logged 'jvm-native' 'cmake' @('-S', $native, '-B', (Join-Path $native 'build'), '-A', 'x64')
    Invoke-Logged 'jvm-native' 'cmake' @('--build', (Join-Path $native 'build'), '--config', 'Release')
} $true $nativeSkip

Write-Host ''
Write-Host "Steps (logs in $logs)"
$failed = @()
$index = 0
foreach ($step in $steps) {
    $index++
    $label = "[$index/$($steps.Count)] $($step.Name)"
    if ($step.Skip) {
        Write-Status 'skip' Yellow "$label  ($($step.Skip))"
        continue
    }
    if (& $step.Done) {
        Write-Status 'done' DarkGray "$label  (already set up)"
        continue
    }
    $live = -not [Console]::IsOutputRedirected  # the "...." line is rewritten in place only on a console
    if ($live) {
        Write-Host "  .... $label" -NoNewline
    }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    try {
        & $step.Run
        if ($live) {
            Write-Host "`r" -NoNewline
        }
        Write-Status 'ok' Green ('{0}  {1:n1} s' -f $label, $clock.Elapsed.TotalSeconds)
    } catch {
        if ($live) {
            Write-Host "`r" -NoNewline
        }
        if ($step.Optional) {
            Write-Status 'warn' Yellow "$label  $($_.Exception.Message)"
            $failed += $step.Name
        } else {
            Write-Status 'FAIL' Red "$label  $($_.Exception.Message)"
            exit 1
        }
    }
}

Write-Host ''
if ($failed.Count) {
    Write-Host "Done, but optional steps failed: $($failed -join ', ')" -ForegroundColor Yellow
} else {
    Write-Host 'Done.' -ForegroundColor Green
}
Write-Host 'Next, with the client installed:  cd class-repairing; .\.venv\Scripts\python.exe -m szdeob build'
if ($env:CI -and $failed.Count) {
    exit 1  # CI must notice a broken optional step
}
