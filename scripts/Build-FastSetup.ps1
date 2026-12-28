param(
    [Parameter(Mandatory)][string]$BinDir,
    [Parameter(Mandatory)][ValidateSet('x64', 'arm64')][string]$Architecture,
    [Parameter(Mandatory)][string]$OutputDir,
    [Parameter(Mandatory)][string]$Version,
    [string]$CompilerPath
)
$ErrorActionPreference = 'Stop'

# Local builds use an existing compiler. Only disposable CI runners install tools.
if (!$CompilerPath) {
    if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
        $CompilerPath = (Get-Command ISCC.exe -ErrorAction Stop).Source
    } else {
        $tools = Join-Path $env:RUNNER_TEMP 'dittors-inno-7.1.1'
        $CompilerPath = Join-Path $tools 'ISCC.exe'
        if (!(Test-Path -LiteralPath $CompilerPath)) {
            $uri = 'https://github.com/jrsoftware/issrc/releases/download/is-7_1_1/innosetup-7.1.1-x64.exe'
            $hash = '8a5a6711c3766a6e5fb74f280ba0e3551e719ce94538d901fdbd1f8f9920b3f0'
            $setup = "$tools.exe"
            Invoke-WebRequest -Uri $uri -OutFile $setup
            if ((Get-FileHash -LiteralPath $setup -Algorithm SHA256).Hash -ne $hash) {
                throw 'Inno Setup installer SHA-256 mismatch.'
            }
            $options = '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- /CURRENTUSER /DIR="{0}"' -f $tools
            $p = Start-Process $setup -Wait -PassThru -ArgumentList $options
            if ($p.ExitCode -ne 0) { throw "Inno Setup installation failed ($($p.ExitCode))." }
        }
    }
}
python "$PSScriptRoot/package.py" --tag "v$Version" --bin-dir $BinDir --dist $OutputDir --iscc $CompilerPath --setup-arch $Architecture
if ($LASTEXITCODE -ne 0) { throw "Failed to package $Architecture quick setup." }
