param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'SkillHub'),
    [string]$ReleaseDirectory = ''
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

$InstallDir = [IO.Path]::GetFullPath($InstallDir)
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
$lock = [IO.File]::Open((Join-Path $InstallDir '.skill-hub-install.lock'), 'OpenOrCreate', 'Write', 'None')
$id = [Guid]::NewGuid().ToString('N')
$name = 'skill-hub.exe'
$target = Join-Path $InstallDir $name
$incoming = Join-Path $InstallDir "skill-hub.new-$id.exe"
$backup = Join-Path $InstallDir "skill-hub.old-$id.exe"
try {
    if ($ReleaseDirectory) {
        Copy-Item -LiteralPath (Join-Path $ReleaseDirectory $name) -Destination $incoming
    } else {
        $download = "https://github.com/kucharskill/SkillHub/releases/latest/download/${name}?request=$id"
        Invoke-WebRequest -UseBasicParsing -Uri $download -Headers @{ 'Cache-Control' = 'no-cache'; Pragma = 'no-cache' } -OutFile $incoming
    }

    Get-ChildItem -LiteralPath $InstallDir -Filter 'skill-hub.old-*.exe' -File |
        Where-Object Name -Match '^skill-hub\.old-[a-f0-9]{32}\.exe$' |
        Remove-Item -ErrorAction SilentlyContinue
    if ([IO.File]::Exists($target)) { [IO.File]::Move($target, $backup) }
    try { [IO.File]::Move($incoming, $target) }
    catch {
        if ([IO.File]::Exists($backup) -and -not [IO.File]::Exists($target)) {
            [IO.File]::Move($backup, $target)
        }
        throw
    }
    Remove-Item -LiteralPath $backup -ErrorAction SilentlyContinue
    Write-Output "Installed: $target"
} finally {
    Remove-Item -LiteralPath $incoming -ErrorAction SilentlyContinue
    $lock.Dispose()
}
