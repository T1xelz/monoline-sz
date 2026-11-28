# Sets up every project in this repository; steps that are already done are skipped.
#   .\setup.ps1             everything the found tools allow
#   .\setup.ps1 -SkipNative skip the jvm-native CMake build (the slowest step)
# Needs Python 3.12+, Git and JDK 17. Rust (cargo) and CMake with Visual Studio are optional.
# The game itself is not needed; build its classes afterwards with `python -m szdeob build`.
param([switch]$SkipNative)

$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$repair = Join-Path $root 'class-repairing'
$thirdParty = Join-Path $repair 'third_party'
$mavenVersion = '3.9.9'
$narumiCommit = 'aec685c'

function Write-Step($text) {
    Write-Host "== $text" -ForegroundColor Cyan
}

function Invoke-Checked {
    param([string]$Exe, [string[]]$Arguments)
    & $Exe @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$Exe $($Arguments -join ' ') failed with exit code $LASTEXITCODE"
    }
}

function Find-Jdk17 {
    if ($env:SZDEOB_JDK) {
        return $env:SZDEOB_JDK
    }
    $adoptium = Get-ChildItem 'C:\Program Files\Eclipse Adoptium' -Directory -Filter 'jdk-17*' -ErrorAction SilentlyContinue |
        Sort-Object { [version](($_.Name -replace '^jdk-', '' -replace '[^0-9.].*$', '') -replace '^(\d+)$', '$1.0') } |
        Select-Object -Last 1
    if ($adoptium) {
        return $adoptium.FullName
    }
    throw 'JDK 17 not found. Install it (winget install EclipseAdoptium.Temurin.17.JDK) or set SZDEOB_JDK.'
}

function New-Venv($folder) {
    $python = Join-Path $folder '.venv\Scripts\python.exe'
    if (-not (Test-Path $python)) {
        Invoke-Checked 'python' @('-m', 'venv', (Join-Path $folder '.venv'))
    }
    Invoke-Checked $python @('-m', 'pip', 'install', '--quiet', '--disable-pip-version-check', '-r', (Join-Path $folder 'requirements.txt'))
}

Write-Step 'Checking tools'
$pythonVersion = [version](& python -c "import sys; print('%d.%d' % sys.version_info[:2])")
if ($pythonVersion -lt [version]'3.12') {
    throw "Python 3.12+ is required, found $pythonVersion"
}
$jdk = Find-Jdk17
$env:SZDEOB_JDK = $jdk
Write-Host "Python $pythonVersion, JDK $jdk"

Write-Step 'class-repairing and jvm-tools: Python environments'
New-Venv $repair
New-Venv (Join-Path $root 'jvm-tools')

$maven = Join-Path $thirdParty "apache-maven-$mavenVersion"
if (-not (Test-Path (Join-Path $maven 'bin\mvn.cmd'))) {
    Write-Step "Maven $mavenVersion"
    New-Item -ItemType Directory -Force $thirdParty | Out-Null
    $url = "https://archive.apache.org/dist/maven/maven-3/$mavenVersion/binaries/apache-maven-$mavenVersion-bin.zip"
    $zip = Join-Path $thirdParty "apache-maven-$mavenVersion-bin.zip"
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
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

$narumi = Join-Path $thirdParty 'Deobfuscator'
if (-not (Test-Path (Join-Path $narumi 'deobfuscator-impl\target\classes'))) {
    Write-Step "narumi $narumiCommit"
    if (-not (Test-Path (Join-Path $narumi '.git'))) {
        Invoke-Checked 'git' @('clone', '-q', '-c', 'core.longpaths=true', 'https://github.com/Diobf/Deobfuscator', $narumi)
    }
    Invoke-Checked 'git' @('-C', $narumi, '-c', 'core.longpaths=true', 'checkout', '-q', '-f', $narumiCommit)
    $env:JAVA_HOME = $jdk
    Push-Location $narumi
    try {
        Invoke-Checked (Join-Path $maven 'bin\mvn.cmd') @('-B', '-q', '-DskipTests', 'install')
    } finally {
        Pop-Location
    }
}

if (Get-Command cargo -ErrorAction SilentlyContinue) {
    Write-Step 'class-repairing: Rust decoder'
    Invoke-Checked 'cargo' @('build', '--release', '--quiet', '--manifest-path', (Join-Path $repair 'native\archive_cipher\Cargo.toml'))
} else {
    Write-Host 'cargo not found: the slower Python decoder will be used' -ForegroundColor Yellow
}

Write-Step 'remapper: Gradle build (downloads JDK 23 for the toolchain when needed)'
$env:JAVA_HOME = $jdk
Push-Location (Join-Path $root 'remapper')
try {
    Invoke-Checked '.\gradlew.bat' @('--quiet', 'installDist')
} finally {
    Pop-Location
}

if ($SkipNative) {
    Write-Host 'jvm-native skipped (-SkipNative)'
} elseif (Get-Command cmake -ErrorAction SilentlyContinue) {
    Write-Step 'jvm-native: CMake build'
    $native = Join-Path $root 'jvm-native'
    Invoke-Checked 'cmake' @('-S', $native, '-B', (Join-Path $native 'build'), '-A', 'x64')
    Invoke-Checked 'cmake' @('--build', (Join-Path $native 'build'), '--config', 'Release')
} else {
    Write-Host 'cmake not found: jvm-native skipped' -ForegroundColor Yellow
}

Write-Step 'Done'
Write-Host 'Next, with the game installed: cd class-repairing; .\.venv\Scripts\python.exe -m szdeob build'
