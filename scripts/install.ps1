# Minimal native installer. Compatible with Windows PowerShell 5.1.
[CmdletBinding(PositionalBinding=$false)]
param(
    [string]$Prefix,
    [string]$Binary,
    [string]$Uninstaller,
    [switch]$NoWeb,
    [switch]$NoPath,
    [Alias('h')][switch]$Help
)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
Set-StrictMode -Version Latest
if ($Help) {
    Write-Output 'Usage: powershell -File scripts/install.ps1 [-Prefix DIR] [-Binary FILE -Uninstaller FILE] [-NoWeb] [-NoPath]'
    Write-Output 'Install rsi into DIR\bin with an independent uninstaller in DIR\libexec\rsi.'
    Write-Output 'Use this script for the first installation; existing destinations are refused before building.'
    Write-Output 'Without -Binary, build the core and Web interface from this checkout (Node.js 22.18+ required for Web).'
    Write-Output 'Pass -NoWeb to skip building and installing the Web interface (CLI/TUI core only).'
    exit 0
}
foreach ($name in @('Prefix', 'Binary', 'Uninstaller')) {
    if ($PSBoundParameters.ContainsKey($name) -and [string]::IsNullOrEmpty($PSBoundParameters[$name])) {
        [Console]::Error.WriteLine("$name must not be empty.")
        exit 2
    }
}
$root = Split-Path -Parent $PSScriptRoot
function Write-InstallProgress([string]$Message) {
    [Console]::Error.WriteLine("[rsi] $Message")
}
function Get-InstallAttributes([string]$Path) {
    try { return [IO.File]::GetAttributes($Path) }
    catch [IO.FileNotFoundException] { return $null }
    catch [IO.DirectoryNotFoundException] { return $null }
}
function Assert-InstallDestination {
    $attributes = Get-InstallAttributes $destination
    if ($null -eq $attributes) { return }
    $alternative = 'Choose another empty prefix with -Prefix DIR.'
    if ($attributes -band ([IO.FileAttributes]::Directory -bor [IO.FileAttributes]::ReparsePoint)) {
        throw "Installation destination is occupied by a directory or link: $destination`n$alternative"
    }
    $quoted = $destination.Replace("'", "''")
    throw "rsi is already installed at $destination`nUpgrade this installation (PowerShell):`n  & '$quoted' core upgrade --local 'ABSOLUTE_CORE_PACKAGE'`nReplace ABSOLUTE_CORE_PACKAGE with a core package directory containing package.json, not rsi.exe.`nPackage preparation: $root\docs\user\source-install.md`n$alternative"
}
function Get-DefaultInstallPrefix {
    $profileHome = [Environment]::GetFolderPath([Environment+SpecialFolder]::UserProfile)
    if ([string]::IsNullOrWhiteSpace($profileHome)) {
        throw 'User profile directory (FOLDERID_Profile) is unavailable. Pass -Prefix DIR explicitly.'
    }
    return Join-Path $profileHome '.local'
}
function Format-ProcessArgument([string]$Value) {
    if ($Value.Length -gt 0 -and $Value -notmatch '[\s"]') { return $Value }
    $escaped = [regex]::Replace($Value, '(\\*)"', '$1$1\"')
    $escaped = [regex]::Replace($escaped, '(\\+)$', '$1$1')
    return '"' + $escaped + '"'
}
function Invoke-BuildStep([string]$FileName, [string[]]$ArgumentList, [hashtable]$Environment, [string]$WorkingDirectory, [string]$HeartbeatLabel, [string]$FailureMessage) {
    $start = New-Object Diagnostics.ProcessStartInfo
    $start.FileName = $FileName
    $start.Arguments = ($ArgumentList | ForEach-Object { Format-ProcessArgument $_ }) -join ' '
    $start.WorkingDirectory = $WorkingDirectory
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $false
    $start.EnvironmentVariables.Clear()
    foreach ($entry in $Environment.GetEnumerator()) {
        $start.EnvironmentVariables[$entry.Key] = [string]$entry.Value
    }
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $process = [Diagnostics.Process]::Start($start)
    try {
        while (!$process.WaitForExit(15000)) {
            Write-InstallProgress ('Still {0} ({1}s elapsed)...' -f $HeartbeatLabel, [math]::Floor($timer.Elapsed.TotalSeconds))
        }
        if ($process.ExitCode -ne 0) { throw $FailureMessage }
        return [math]::Floor($timer.Elapsed.TotalSeconds)
    } finally {
        $timer.Stop()
        if (!$process.HasExited) {
            & "$env:SystemRoot\System32\taskkill.exe" /PID $process.Id /T /F | Out-Null
            $process.WaitForExit()
        }
        $process.Dispose()
    }
}
trap {
    Write-InstallProgress $_.Exception.Message
    exit 1
}
if (!$PSBoundParameters.ContainsKey('Prefix')) {
    $Prefix = Get-DefaultInstallPrefix
}
$prefixPath = [IO.Path]::GetFullPath($Prefix)
$binPath = Join-Path $prefixPath 'bin'
$destination = Join-Path $binPath 'rsi.exe'
$controlPath = Join-Path $prefixPath 'libexec\rsi'
$recordPath = Join-Path $controlPath 'install.json'
if ([IO.File]::Exists($recordPath) -and (Get-Item -LiteralPath $recordPath).Length -le 65536) {
    $recordText = [IO.File]::ReadAllText($recordPath)
    if ($recordText -match '"phase"\s*:\s*"(uninstalling|installing)"') {
        throw "Incomplete installation maintenance at $recordPath. Finish uninstall before reinstalling."
    }
}
Assert-InstallDestination
foreach ($name in @('rsi-uninstall.exe', 'uninstall.ps1', 'install.json')) {
    $path = Join-Path $controlPath $name
    if ($null -ne (Get-InstallAttributes $path)) { throw "Installation residue at $path. Finish uninstall before reinstalling, or choose another -Prefix DIR." }
}
if ($Binary -and !$Uninstaller) { throw '-Binary requires -Uninstaller FILE.' }
if (!$Binary -and $Uninstaller) { throw '-Uninstaller requires -Binary FILE.' }
foreach ($base in @($binPath, $controlPath)) {
for ($parent = $base; $parent; $parent = [IO.Path]::GetDirectoryName($parent)) {
    $attributes = Get-InstallAttributes $parent
    if ($null -ne $attributes -and ($attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Installation path traverses a link/junction at $parent. Pass its resolved directory with -Prefix DIR."
    }
    if ($null -ne $attributes -and ![IO.Directory]::Exists($parent)) {
        throw "Installation parent is not an accessible directory: $parent`nChoose another empty prefix with -Prefix DIR."
    }
}
}
$nodeCommand = $null
if (!$Binary -and !$NoWeb) {
    $nodeCommand = Get-Command node -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($null -eq $nodeCommand) {
        throw "Web build requires Node.js 22.18+ and npm, but node was not found on PATH.`nInstall Node.js 22.18+ and retry, or pass -NoWeb (--no-web in Git Bash) to install the CLI/TUI core only."
    }
    $nodeVersion = ''
    $ErrorActionPreference = 'Continue'
    try {
        $nodeVersion = [string](& $nodeCommand.Source -v 2>$null | Select-Object -First 1)
    } finally {
        $ErrorActionPreference = 'Stop'
    }
    $nodeVersion = $nodeVersion.Trim()
    if ($nodeVersion -notmatch '^v(\d+)\.(\d+)\.' -or ([int]$Matches[1] -lt 22) -or ([int]$Matches[1] -eq 22 -and [int]$Matches[2] -lt 18)) {
        $foundVersion = if ($nodeVersion) { $nodeVersion } else { 'unknown' }
        throw "Web build requires Node.js 22.18+ (found $foundVersion).`nUpgrade Node.js to 22.18+ and retry, or pass -NoWeb (--no-web in Git Bash) to install the CLI/TUI core only."
    }
    $npmCommand = Get-Command npm.cmd, npm -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($null -eq $npmCommand) {
        throw "Web build requires npm, which was not found on PATH.`nInstall Node.js 22.18+ with npm and retry, or pass -NoWeb (--no-web in Git Bash) to install the CLI/TUI core only."
    }
}
$webStageParent = $null
$webStage = $null
try {
Write-InstallProgress "Preparing installation in $binPath..."
if (!$Binary) {
    Push-Location -LiteralPath $root
    try {
        Write-InstallProgress 'Preparing release build...'
        # MSYS can supply case aliases that .NET Framework's environment dictionary rejects.
        $inherited = [Environment]::GetEnvironmentVariables()
        $aliases = @{}
        foreach ($name in $inherited.Keys) {
            if (!$aliases.ContainsKey($name)) { $aliases[$name] = @() }
            $aliases[$name] += $name
        }
        foreach ($names in $aliases.Values) {
            if ($names.Count -lt 2) { continue }
            $value = [Environment]::GetEnvironmentVariable($names[0])
            foreach ($name in $names) { [Environment]::SetEnvironmentVariable($name, $null) }
            [Environment]::SetEnvironmentVariable($names[0], $value)
        }
        $buildEnv = @{}
        $buildEnv['CARGO_HOME'] = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
        $buildEnv['RUSTUP_HOME'] = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE '.rustup' }
        $npmUserConfig = if ($env:NPM_CONFIG_USERCONFIG) { $env:NPM_CONFIG_USERCONFIG } else { Join-Path $env:USERPROFILE '.npmrc' }
        $buildEnv['NPM_CONFIG_USERCONFIG'] = $npmUserConfig
        if ($env:NPM_CONFIG_CACHE) {
            $buildEnv['NPM_CONFIG_CACHE'] = $env:NPM_CONFIG_CACHE
        } elseif (!(Test-Path -LiteralPath $npmUserConfig -PathType Leaf) -or !(Select-String -LiteralPath $npmUserConfig -Pattern '^\s*cache\s*=' -Quiet -ErrorAction SilentlyContinue)) {
            $buildEnv['NPM_CONFIG_CACHE'] = if ($env:LOCALAPPDATA) { Join-Path $env:LOCALAPPDATA 'npm-cache' } else { Join-Path $env:USERPROFILE 'AppData\Local\npm-cache' }
        }
        $target = if (!$env:CARGO_TARGET_DIR) { Join-Path $root 'target' }
            else { [IO.Path]::GetFullPath([IO.Path]::Combine($root, $env:CARGO_TARGET_DIR)) }
        foreach ($declaration in Get-Content -LiteralPath (Join-Path $root 'apps\devtools\build-environment.txt')) {
            if ($declaration -cnotmatch '^([A-Za-z_][A-Za-z0-9_()]*)(=([a-z0-9_-]+(/[a-z0-9_-]+)*))?$') { throw 'Invalid build environment declaration.' }
            $key = $Matches[1]
            if ($Matches.ContainsKey(3)) {
                $value = Join-Path $target ('rsi-build\' + $Matches[3])
                New-Item -ItemType Directory -Force -Path $value | Out-Null
                $buildEnv[$key] = $value
            } else {
                $value = [Environment]::GetEnvironmentVariable($key)
                if ($null -ne $value) { $buildEnv[$key] = $value }
            }
        }
        $buildEnv['CI'] = 'true'
        $cargo = (Get-Command cargo -CommandType Application | Select-Object -First 1).Source
        if (!$NoWeb) {
            $webStageParent = Join-Path $target ('rsi-build\web-stage-' + [Guid]::NewGuid().ToString('N'))
            New-Item -ItemType Directory -Force -Path $webStageParent | Out-Null
            $webStage = Join-Path $webStageParent 'web'
            Write-InstallProgress 'Building Web interface...'
            $webElapsed = Invoke-BuildStep $nodeCommand.Source @((Join-Path $root 'apps\devtools\build.mjs'), 'web', $webStage, '--install-deps', '--quiet') $buildEnv $root 'building Web interface' "Web build failed; nothing was installed.`nSet NPM_CONFIG_REGISTRY or HTTPS_PROXY if npm cannot reach the registry, or re-run with -NoWeb (--no-web in Git Bash) to install the CLI/TUI core only."
            Write-InstallProgress ('Web build completed in {0}s.' -f $webElapsed)
        } else {
            Write-InstallProgress 'Skipping Web build (--no-web).'
        }
        Write-InstallProgress 'Building rsi (release); the first build may take several minutes...'
        $coreElapsed = Invoke-BuildStep $cargo @('build', '--locked', '--release', '-p', 'rsi-cli', '-p', 'rsi-uninstall') $buildEnv $root 'building rsi' 'Core build failed; nothing was installed.'
        Write-InstallProgress ('Build completed in {0}s.' -f $coreElapsed)
        $Binary = Join-Path $target 'release\rsi.exe'
        $Uninstaller = Join-Path $target 'release\rsi-uninstall.exe'
    } finally { Pop-Location }
} else {
    Write-InstallProgress "Using existing binary: $Binary"
}
$arguments = @('install', '--interface-version', '1', '--prefix', $prefixPath, '--binary', [IO.Path]::GetFullPath($Binary), '--uninstaller', [IO.Path]::GetFullPath($Uninstaller), '--launcher', (Join-Path $PSScriptRoot 'uninstall.ps1'))
if ($NoPath) { $arguments += '--no-path'; Write-InstallProgress 'Skipping PATH update (--no-path).' }
& ([IO.Path]::GetFullPath($Uninstaller)) @arguments
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
if ($webStage) {
    Write-InstallProgress 'Installing Web interface...'
    & $destination plugin install --local $webStage | Out-Null
    if ($LASTEXITCODE -ne 0) {
        $pluginExit = $LASTEXITCODE
        Write-InstallProgress "Core rsi was installed at $destination, but installing the Web package failed."
        $quoted = $destination.Replace("'", "''")
        [Console]::Error.WriteLine("Retry installing Web later from this checkout:`n  node apps/devtools/build.mjs web `"`$PWD/.local/packages/web`" --install-deps --replace`n  & '$quoted' plugin install --local `"`$PWD/.local/packages/web`"")
        exit $pluginExit
    }
    Write-InstallProgress 'Web interface installed.'
    Write-Output 'Restart your terminal application and run rsi web (Web UI) or rsi (TUI).'
} else {
    Write-Output 'Restart your terminal application and run rsi. Install optional packages with rsi plugin install.'
}
} finally {
    if ($webStageParent -and [IO.Directory]::Exists($webStageParent)) {
        Remove-Item -LiteralPath $webStageParent -Recurse -Force -ErrorAction SilentlyContinue
    }
}
