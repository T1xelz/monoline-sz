# One entry point for the whole repository. Run `.\sz.cmd help`.
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$repair = Join-Path $root 'class-repairing'
$tools = Join-Path $root 'jvm-tools'
$remapper = Join-Path $root 'remapper'
$native = Join-Path $root 'jvm-native'
$repairPython = Join-Path $repair '.venv\Scripts\python.exe'
$toolsPython = Join-Path $tools '.venv\Scripts\python.exe'
$runtimeOut = Join-Path $repair 'out-runtime'

function Show-Help {
    Write-Host @'
sz - STALZONE client tools

  First time
    sz setup                  install what is missing and build everything

  Classes of the game -> jar
    sz build                  static: decode the installed client      -> class-repairing\out\final.jar
    sz build-runtime          runtime: dump the running game, clean it -> class-repairing\out-runtime\final.jar
    sz encode <input> --out <jar>   ordinary .class, folder or JAR -> STALZONE E629 archive
    sz map                    find game classes in final.jar           -> remapper\out\global\mappings.*
    sz native                 build the in-process C++ library         -> jvm-native\build\Release

  The running game (read only)
    sz class <name>           modifiers, superclasses, interfaces, fields, methods
    sz classes [filter]       loaded classes
    sz fields | methods | static | obj ...
    sz class-dump <out.jar|dir> <name|pattern>... | --all
    sz <any jvm-tools command> -h   all of them: sz -h

  Live method changes (bounded)
    sz patch --class <name> --from <edited.class>          verify and show a plan
    sz patch --class <name> --from <edited.class> --apply  apply with automatic backup
    sz restore <backup.json>                              restore in the same process session

  Window
    sz gui                    status, builds, class browser, patch preview and restore

  Checks
    sz status                 what is installed, built and running
    sz test                   every test that runs without the game

Long reference: README.md and the README of each folder.
'@
}

function Assert-Setup([string]$python) {
    if (-not (Test-Path $python)) {
        throw "not set up yet: run .\sz.cmd setup"
    }
}

function Invoke-Native([string]$exe, [string[]]$arguments, [string]$where = $root) {
    Push-Location $where
    $saved = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'  # stderr lines must not abort Windows PowerShell 5.1
    try {
        & $exe @arguments
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $saved
        Pop-Location
    }
    if ($code -ne 0) {
        exit $code
    }
}

function Find-Jdk([int]$major) {
    $candidates = @(Get-ChildItem "$env:USERPROFILE\.gradle\jdks" -Directory -Filter "*-$major-*" -ErrorAction SilentlyContinue) +
        @(Get-ChildItem 'C:\Program Files\Eclipse Adoptium' -Directory -Filter "jdk-$major*" -ErrorAction SilentlyContinue)
    foreach ($candidate in $candidates) {
        if (Test-Path (Join-Path $candidate.FullName 'bin\java.exe')) {
            return $candidate.FullName
        }
    }
    return $null
}

function Use-Jdk17 {
    # A JAVA_HOME left behind by a JDK update breaks Gradle; fall back to an installed JDK 17.
    foreach ($candidate in @($env:SZDEOB_JDK, $env:JAVA_HOME)) {
        if ($candidate -and (Test-Path (Join-Path $candidate 'bin\java.exe'))) {
            $env:JAVA_HOME = $candidate
            return
        }
    }
    $jdk = Find-Jdk 17
    if (-not $jdk) {
        throw 'JDK 17 not found: run .\sz.cmd setup'
    }
    $env:JAVA_HOME = $jdk
}

function Get-FileInfo([string]$path) {
    if (Test-Path $path) {
        $item = Get-Item $path
        return $true, ('{0:yyyy-MM-dd HH:mm}  {1:n0} KB' -f $item.LastWriteTime, ($item.Length / 1KB))
    }
    return $false, 'not built'
}

function Get-Status {
    $rows = [System.Collections.Generic.List[object]]::new()
    function Add-Row([string]$group, [string]$label, [bool]$ok, [string]$detail) {
        $rows.Add([pscustomobject]@{ group = $group; label = $label; ok = $ok; detail = $detail })
    }
    Add-Row 'Setup' 'Python environments' ((Test-Path $repairPython) -and (Test-Path $toolsPython)) 'class-repairing\.venv, jvm-tools\.venv'
    Add-Row 'Setup' 'narumi' (Test-Path (Join-Path $repair 'third_party\Deobfuscator\deobfuscator-impl\target\classes')) 'class-repairing\third_party'
    Add-Row 'Setup' 'Rust decoder' (Test-Path (Join-Path $repair 'native\archive_cipher\target\release\archive_cipher.dll')) 'optional, ~60x faster cipher'
    Add-Row 'Setup' 'remapper' (Test-Path (Join-Path $remapper 'build\install\remapper\bin\remapper.bat')) 'remapper\build\install'
    if (Test-Path $repairPython) {
        Push-Location $repair
        try {
            $client = [string](& $repairPython -c "from szdeob import config; print(config.ARCHIVE)")
        } finally {
            Pop-Location
        }
        Add-Row 'Game' 'client classes.jar' ($client -and (Test-Path $client)) "$client  (SZDEOB_GAME sets the folder)"
    }
    $game = Get-Process stalzonew -ErrorAction SilentlyContinue | Select-Object -First 1
    $detail = if ($game) { "pid $($game.Id)" } else { 'not running (needed for build-runtime and live commands)' }
    Add-Row 'Game' 'game running' ([bool]$game) $detail
    $ok, $detail = Get-FileInfo (Join-Path $repair 'out\final.jar')
    Add-Row 'Outputs' 'static final.jar' $ok $detail
    $ok, $detail = Get-FileInfo (Join-Path $runtimeOut 'final.jar')
    Add-Row 'Outputs' 'runtime final.jar' $ok $detail
    $ok, $detail = Get-FileInfo (Join-Path $remapper 'out\global\mappings.json')
    Add-Row 'Outputs' 'mappings' $ok $detail
    $library = Get-ChildItem (Join-Path $native 'build\Release') -Filter 'sz_jvm_bridge.lib' -ErrorAction SilentlyContinue | Select-Object -First 1
    $detail = if ($library) { '{0:yyyy-MM-dd HH:mm}' -f $library.LastWriteTime } else { 'not built' }
    Add-Row 'Outputs' 'jvm-native library' ([bool]$library) $detail
    return $rows
}

function Show-Status([string[]]$options) {
    $rows = Get-Status
    if ($options -contains '--json') {
        ConvertTo-Json -InputObject @($rows) -Compress
        return
    }
    $group = ''
    foreach ($row in $rows) {
        if ($row.group -ne $group) {
            if ($group) {
                Write-Host ''
            }
            $group = $row.group
            Write-Host $group
        }
        $mark = if ($row.ok) { 'ok' } else { '--' }
        $color = if ($row.ok) { 'Green' } else { 'Yellow' }
        Write-Host ('  {0,-3} ' -f $mark) -ForegroundColor $color -NoNewline
        Write-Host ('{0,-24} {1}' -f $row.label, $row.detail)
    }
}

function Invoke-BuildRuntime([string[]]$extra) {
    Assert-Setup $toolsPython
    Assert-Setup $repairPython
    New-Item -ItemType Directory -Force $runtimeOut | Out-Null
    $dump = Join-Path $runtimeOut 'runtime-dump.jar'
    Write-Host "1/2 dumping every loaded class from the running game -> $dump" -ForegroundColor Cyan
    Push-Location $tools
    try {
        & $toolsPython sz.py class-dump $dump --all
        if ($LASTEXITCODE -ne 0 -and -not (Test-Path $dump)) {
            exit $LASTEXITCODE  # some classes may fail; the jar holds the rest
        }
    } finally {
        Pop-Location
    }
    Write-Host '2/2 strings, flow cleanup and checks (class-repairing stages)' -ForegroundColor Cyan
    $env:SZDEOB_RUNTIME_JAR = $dump
    $env:SZDEOB_OUT = $runtimeOut
    Invoke-Native $repairPython (@('-m', 'szdeob', 'build') + $extra) $repair
}

function Invoke-Map([string[]]$extra) {
    $bin = Join-Path $remapper 'build\install\remapper\bin\remapper.bat'
    if (-not (Test-Path $bin)) {
        throw 'remapper is not built: run .\sz.cmd setup'
    }
    $jdk = Find-Jdk 23
    if (-not $jdk) {
        throw 'JDK 23 not found: run .\sz.cmd setup (Gradle downloads it) or install it'
    }
    $env:JAVA_HOME = $jdk
    if (-not ($extra -contains '--out')) {
        $extra = @('--out', 'out\global') + $extra
    }
    Invoke-Native $bin (@('map') + $extra) $remapper
}

function Invoke-Tests {
    Assert-Setup $repairPython
    Write-Host '== class-repairing' -ForegroundColor Cyan
    Invoke-Native $repairPython @('-m', 'unittest', 'discover', 'tests') $repair
    Write-Host '== jvm-tools' -ForegroundColor Cyan
    Invoke-Native $toolsPython @('-m', 'unittest', 'discover', 'tests') $tools
    Write-Host '== remapper' -ForegroundColor Cyan
    Use-Jdk17
    Invoke-Native (Join-Path $remapper 'gradlew.bat') @('--no-daemon', '-q', '-Pkotlin.compiler.execution.strategy=in-process', 'test') $remapper
    if (Test-Path (Join-Path $native 'build\CTestTestfile.cmake')) {
        Write-Host '== jvm-native' -ForegroundColor Cyan
        Invoke-Native 'ctest' @('--test-dir', (Join-Path $native 'build'), '-C', 'Release', '--output-on-failure')
    }
    if (Get-Command cargo -ErrorAction SilentlyContinue) {
        Write-Host '== gui' -ForegroundColor Cyan
        Invoke-Native 'cargo' @('test', '--locked', '--manifest-path', (Join-Path $root 'gui\Cargo.toml'))
    }
    Write-Host 'all tests passed' -ForegroundColor Green
}

$command = if ($args.Count) { [string]$args[0] } else { 'help' }
$rest = [string[]]@($args | Select-Object -Skip 1)
switch ($command) {
    { $_ -in 'help', '-h', '--help', '/?' } {
        Show-Help
        if ($command -ne 'help' -and (Test-Path $toolsPython)) {
            Write-Host ''
            Invoke-Native $toolsPython @('sz.py', '-h') $tools
        }
    }
    'setup' { Invoke-Native 'powershell' (@('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $root 'setup.ps1')) + $rest) }
    'status' { Show-Status $rest }
    'build' {
        Assert-Setup $repairPython
        Invoke-Native $repairPython (@('-m', 'szdeob', 'build') + $rest) $repair
    }
    'build-runtime' { Invoke-BuildRuntime $rest }
    'encode' {
        Assert-Setup $repairPython
        $entry = "import runpy, sys; sys.path.insert(0, sys.argv.pop(1)); runpy.run_module('szdeob', run_name='__main__')"
        Invoke-Native $repairPython (@('-c', $entry, $repair, 'encode') + $rest) (Get-Location).Path
    }
    'map' { Invoke-Map $rest }
    'native' {
        Invoke-Native 'cmake' @('-S', $native, '-B', (Join-Path $native 'build'), '-A', 'x64')
        Invoke-Native 'cmake' @('--build', (Join-Path $native 'build'), '--config', 'Release')
    }
    'test' { Invoke-Tests }
    'gui' {
        $exe = Join-Path $root 'gui\target\release\sz-gui.exe'
        if (-not (Test-Path $exe) -or $rest -contains '--rebuild') {
            Invoke-Native 'cargo' @('build', '--release', '--manifest-path', (Join-Path $root 'gui\Cargo.toml'))
        }
        Start-Process -FilePath $exe -WorkingDirectory $root
    }
    default {
        Assert-Setup $toolsPython
        # The caller's folder, so relative output paths land where the user is.
        Invoke-Native $toolsPython (@((Join-Path $tools 'sz.py')) + @($args)) (Get-Location).Path
    }
}
